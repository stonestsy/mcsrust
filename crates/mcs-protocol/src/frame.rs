//! Packet framing over any `AsyncRead`/`AsyncWrite`: length prefix, optional zlib
//! compression and optional AES-128-CFB8 encryption.
//!
//! Wire format (vanilla): `VarInt length | data`.
//! * Without compression `data = VarInt id | body`.
//! * With compression `data = VarInt uncompressed_len | (compressed or raw payload)`.
//!   A zero `uncompressed_len` marks the payload as raw; otherwise the payload is zlib
//!   compressed and must inflate to exactly `uncompressed_len` bytes.
//! * With encryption enabled, the whole byte stream (including length prefixes) is
//!   encrypted with AES-128-CFB8.

use std::io::{Read, Write};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::codec::{CodecError, Reader, read_varint_prefix, write_varint_to};
use crate::crypto::{Cfb8Decryptor, Cfb8Encryptor};
use crate::packet::Serverbound;
use crate::{Error, Result};

/// Largest frame the 3-byte length prefix can describe (vanilla's limit, 2 MiB - 1).
pub const MAX_FRAME_LEN: usize = (1 << 21) - 1;
/// Largest uncompressed packet size accepted (vanilla's limit since 1.18).
pub const MAX_UNCOMPRESSED_LEN: usize = 8 << 20;

/// Bytes requested from the socket per read.
const READ_CHUNK: usize = 16 * 1024;

/// A decoded packet: numeric id plus raw body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPacket {
    pub id: i32,
    pub body: Bytes,
}

impl RawPacket {
    pub fn new(id: i32, body: impl Into<Bytes>) -> Self {
        RawPacket {
            id,
            body: body.into(),
        }
    }

    /// A cursor over the body.
    pub fn reader(&self) -> Reader<'_> {
        Reader::new(&self.body)
    }

    /// Decodes the body as a specific serverbound packet, checking the packet id and that
    /// no trailing bytes remain.
    pub fn decode<T: Serverbound>(&self) -> std::result::Result<T, CodecError> {
        if self.id != T::ID {
            return Err(CodecError::UnknownPacket(self.id));
        }
        let mut r = self.reader();
        let value = T::read(&mut r)?;
        if !r.is_empty() {
            return Err(CodecError::TrailingBytes(r.remaining()));
        }
        Ok(value)
    }
}

fn compress_zlib(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(data.len() / 4 + 32), flate2::Compression::new(4));
    encoder
        .write_all(data)
        .map_err(|e| Error::Compression(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| Error::Compression(e.to_string()))
}

fn decompress_zlib(data: &[u8], max_out: usize) -> Result<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = decoder
            .read(&mut chunk)
            .map_err(|e| Error::Compression(e.to_string()))?;
        if n == 0 {
            break;
        }
        if out.len() + n > max_out {
            return Err(Error::FrameTooLong(out.len() + n, max_out));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

/// Writes framed packets to an async sink.
pub struct PacketWriter<W> {
    inner: W,
    pending: BytesMut,
    encryptor: Option<Cfb8Encryptor>,
    threshold: Option<usize>,
}

impl<W: AsyncWrite + Unpin> PacketWriter<W> {
    pub fn new(inner: W) -> Self {
        PacketWriter {
            inner,
            pending: BytesMut::with_capacity(8 * 1024),
            encryptor: None,
            threshold: None,
        }
    }

    /// Switches the outbound stream to AES-128-CFB8 encryption from the next frame on.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.encryptor = Some(Cfb8Encryptor::new(secret));
    }

    /// Enables compression with the given threshold (negative disables it).
    pub fn set_compression(&mut self, threshold: i32) {
        self.threshold = if threshold >= 0 {
            Some(threshold as usize)
        } else {
            None
        };
    }

    /// Queues a packet; call [`PacketWriter::flush`] to push it to the socket.
    pub fn queue(&mut self, packet: &RawPacket) -> Result<()> {
        let mut inner = BytesMut::with_capacity(packet.body.len() + 5);
        write_varint_to(&mut inner, packet.id);
        inner.put_slice(&packet.body);

        let mut payload = BytesMut::with_capacity(inner.len() + 5);
        match self.threshold {
            Some(threshold) if inner.len() >= threshold => {
                let compressed = compress_zlib(&inner)?;
                write_varint_to(&mut payload, inner.len() as i32);
                payload.put_slice(&compressed);
            }
            Some(_) => {
                write_varint_to(&mut payload, 0);
                payload.put_slice(&inner);
            }
            None => payload.put_slice(&inner),
        }

        let start = self.pending.len();
        write_varint_to(&mut self.pending, payload.len() as i32);
        self.pending.put_slice(&payload);
        if let Some(enc) = self.encryptor.as_mut() {
            enc.encrypt(&mut self.pending[start..]);
        }
        Ok(())
    }

    /// Queues a packet and immediately flushes it.
    pub async fn send(&mut self, packet: &RawPacket) -> Result<()> {
        self.queue(packet)?;
        self.flush().await
    }

    /// Writes all queued bytes to the socket and flushes it.
    pub async fn flush(&mut self) -> Result<()> {
        if !self.pending.is_empty() {
            self.inner.write_all(&self.pending).await?;
        }
        self.inner.flush().await?;
        self.pending.clear();
        if self.pending.capacity() > 64 * 1024 {
            self.pending = BytesMut::with_capacity(8 * 1024);
        }
        Ok(())
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub async fn shutdown(&mut self) -> Result<()> {
        let _ = self.flush().await;
        let _ = self.inner.shutdown().await;
        Ok(())
    }

    pub fn get_mut(&mut self) -> &mut W {
        &mut self.inner
    }
}

/// Reads framed packets from an async source.
pub struct PacketReader<R> {
    inner: R,
    buf: BytesMut,
    decryptor: Option<Cfb8Decryptor>,
    compression: bool,
    max_frame: usize,
    max_uncompressed: usize,
}

enum Parsed {
    Packet(RawPacket),
    NeedMore,
}

impl<R: AsyncRead + Unpin> PacketReader<R> {
    pub fn new(inner: R) -> Self {
        PacketReader {
            inner,
            buf: BytesMut::with_capacity(READ_CHUNK),
            decryptor: None,
            compression: false,
            max_frame: MAX_FRAME_LEN,
            max_uncompressed: MAX_UNCOMPRESSED_LEN,
        }
    }

    /// Switches the inbound stream to AES-128-CFB8 decryption from the next byte on.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.decryptor = Some(Cfb8Decryptor::new(secret));
    }

    /// Enables compression if `threshold >= 0`.
    pub fn set_compression(&mut self, threshold: i32) {
        self.compression = threshold >= 0;
    }

    /// Reads the next packet. Returns `Ok(None)` on a clean end of stream between packets.
    pub async fn read_packet(&mut self) -> Result<Option<RawPacket>> {
        loop {
            match self.try_parse()? {
                Parsed::Packet(packet) => return Ok(Some(packet)),
                Parsed::NeedMore => {
                    let start = self.buf.len();
                    self.buf.reserve(READ_CHUNK);
                    let n = self.inner.read_buf(&mut self.buf).await?;
                    if n == 0 {
                        if self.buf.is_empty() {
                            return Ok(None);
                        }
                        return Err(Error::UnexpectedEof);
                    }
                    if let Some(dec) = self.decryptor.as_mut() {
                        dec.decrypt(&mut self.buf[start..]);
                    }
                }
            }
        }
    }

    fn try_parse(&mut self) -> Result<Parsed> {
        if self.buf.is_empty() {
            return Ok(Parsed::NeedMore);
        }
        let Some((length, prefix_len)) = read_varint_prefix(&self.buf) else {
            if self.buf.len() >= 5 {
                return Err(Error::Codec(CodecError::VarIntTooLong));
            }
            return Ok(Parsed::NeedMore);
        };
        if length <= 0 {
            return Err(Error::Codec(CodecError::NegativeLength(length)));
        }
        let length = length as usize;
        if length > self.max_frame {
            return Err(Error::FrameTooLong(length, self.max_frame));
        }
        let frame_end = prefix_len + length;
        if self.buf.len() < frame_end {
            return Ok(Parsed::NeedMore);
        }

        let frame = self.buf[prefix_len..frame_end].to_vec();
        self.buf.advance(frame_end);
        let packet_bytes: Vec<u8> = if self.compression {
            let Some((data_len, n)) = read_varint_prefix(&frame) else {
                return Err(Error::Codec(CodecError::VarIntTooLong));
            };
            if data_len < 0 {
                return Err(Error::Codec(CodecError::NegativeLength(data_len)));
            }
            let data_len = data_len as usize;
            if data_len == 0 {
                frame[n..].to_vec()
            } else {
                if data_len > self.max_uncompressed {
                    return Err(Error::FrameTooLong(data_len, self.max_uncompressed));
                }
                let inflated = decompress_zlib(&frame[n..], self.max_uncompressed)?;
                if inflated.len() != data_len {
                    return Err(Error::LengthMismatch {
                        declared: data_len,
                        actual: inflated.len(),
                    });
                }
                inflated
            }
        } else {
            frame
        };

        let Some((id, id_len)) = read_varint_prefix(&packet_bytes) else {
            return Err(Error::Codec(CodecError::VarIntTooLong));
        };
        Ok(Parsed::Packet(RawPacket {
            id,
            body: Bytes::copy_from_slice(&packet_bytes[id_len..]),
        }))
    }

    /// Access to the underlying reader.
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.inner
    }
}

/// Encodes a single packet into a framed byte vector (unencrypted). Useful for tests and
/// for pre-building static payloads.
pub fn encode_frame(id: i32, body: &[u8], threshold: Option<usize>) -> Result<Vec<u8>> {
    let mut inner = BytesMut::with_capacity(body.len() + 5);
    write_varint_to(&mut inner, id);
    inner.put_slice(body);
    let mut payload = BytesMut::new();
    match threshold {
        Some(t) if inner.len() >= t => {
            let compressed = compress_zlib(&inner)?;
            write_varint_to(&mut payload, inner.len() as i32);
            payload.put_slice(&compressed);
        }
        Some(_) => {
            write_varint_to(&mut payload, 0);
            payload.put_slice(&inner);
        }
        None => payload.put_slice(&inner),
    }
    let mut out = Vec::with_capacity(payload.len() + 5);
    let mut len_prefix = BytesMut::new();
    write_varint_to(&mut len_prefix, payload.len() as i32);
    out.extend_from_slice(&len_prefix);
    out.extend_from_slice(&payload);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Cfb8Encryptor;

    #[tokio::test]
    async fn round_trip_with_compression_and_encryption() {
        let (a, b) = tokio::io::duplex(1 << 20);
        let secret = [0x42u8; 16];

        let mut writer = PacketWriter::new(a);
        let mut reader = PacketReader::new(b);

        // Plain uncompressed first.
        let hello = RawPacket::new(0x00, Bytes::from_static(b"hello"));
        writer.send(&hello).await.unwrap();
        assert_eq!(reader.read_packet().await.unwrap(), Some(hello.clone()));

        // Switch on compression and encryption on both sides.
        writer.set_compression(16);
        reader.set_compression(16);
        writer.enable_encryption(&secret);
        reader.enable_encryption(&secret);

        let small = RawPacket::new(0x12, Bytes::from_static(b"tiny"));
        let big_body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let big = RawPacket::new(0x2d, Bytes::from(big_body));
        writer.send(&small).await.unwrap();
        writer.send(&big).await.unwrap();
        assert_eq!(reader.read_packet().await.unwrap(), Some(small));
        assert_eq!(reader.read_packet().await.unwrap(), Some(big));
        drop(writer);
        assert_eq!(reader.read_packet().await.unwrap(), None);
    }

    #[tokio::test]
    async fn decrypts_externally_encrypted_stream() {
        // Build frames by hand, encrypt them as a peer would, and check the reader.
        let secret = [9u8; 16];
        let mut enc = Cfb8Encryptor::new(&secret);
        let frame1 = encode_frame(0x01, b"alpha", None).unwrap();
        let mut bytes = frame1.clone();
        enc.encrypt(&mut bytes);

        let (a, b) = tokio::io::duplex(1 << 16);
        let mut writer = a;
        use tokio::io::AsyncWriteExt;
        writer.write_all(&bytes).await.unwrap();
        drop(writer);

        let mut reader = PacketReader::new(b);
        reader.enable_encryption(&secret);
        let packet = reader.read_packet().await.unwrap().unwrap();
        assert_eq!(packet, RawPacket::new(0x01, Bytes::from_static(b"alpha")));
    }

    #[tokio::test]
    async fn rejects_oversized_frames() {
        let (mut a, b) = tokio::io::duplex(64);
        use tokio::io::AsyncWriteExt;
        tokio::spawn(async move {
            // VarInt length of MAX_FRAME_LEN + 1 = 0x200000.
            let _ = a.write_all(&[0x80, 0x80, 0x81, 0x01]).await;
        });
        let mut reader = PacketReader::new(b);
        let err = reader.read_packet().await.unwrap_err();
        assert!(matches!(err, Error::FrameTooLong(_, _)));
    }

    #[tokio::test]
    async fn rejects_bad_inflated_length() {
        use flate2::write::ZlibEncoder;
        use std::io::Write;
        let (mut a, b) = tokio::io::duplex(1024);
        // Compression on, frame with declared inflated length 10 but only 6 bytes inside.
        let mut enc = ZlibEncoder::new(Vec::new(), flate2::Compression::new(4));
        enc.write_all(&[0x00, b'h', b'e', b'l', b'l', b'o']).unwrap();
        let compressed = enc.finish().unwrap();
        let mut payload = vec![10u8];
        payload.extend_from_slice(&compressed);
        let mut frame = vec![payload.len() as u8];
        frame.extend_from_slice(&payload);
        tokio::spawn(async move {
            let _ = a.write_all(&frame).await;
        });
        let mut reader = PacketReader::new(b);
        reader.set_compression(0);
        let err = reader.read_packet().await.unwrap_err();
        assert!(matches!(err, Error::LengthMismatch { .. }), "unexpected error: {err:?}");
    }
}
