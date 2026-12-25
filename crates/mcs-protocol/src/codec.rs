//! Primitive Minecraft wire types shared by every packet.

use bytes::{BufMut, Bytes, BytesMut};
use uuid::Uuid;

/// Maximum number of UTF-8 bytes accepted in a single string field. Vanilla's cap is
/// 32767 characters (at most 4 bytes each); 1 MiB is a safe upper bound with allocation
/// bounded by the declared packet length.
pub const MAX_STRING_BYTES: usize = 1 << 20;

/// Errors raised while reading or writing wire values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    #[error("unexpected end of input")]
    Eof,
    #[error("VarInt is too long")]
    VarIntTooLong,
    #[error("VarLong is too long")]
    VarLongTooLong,
    #[error("negative length {0}")]
    NegativeLength(i32),
    #[error("length {0} exceeds the limit {1}")]
    LengthLimit(usize, usize),
    #[error("string is not valid UTF-8")]
    InvalidUtf8,
    #[error("value {0} is out of range for {1}")]
    OutOfRange(i64, &'static str),
    #[error("trailing bytes after packet body: {0}")]
    TrailingBytes(usize),
    #[error("unknown packet id 0x{0:02x}")]
    UnknownPacket(i32),
    #[error("invalid packet: {0}")]
    InvalidPacket(&'static str),
}

pub type Result<T> = std::result::Result<T, CodecError>;

/// A bounds-checked cursor over a packet body.
#[derive(Debug, Clone, Copy)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    /// Number of unread bytes.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// Current offset from the start of the buffer.
    pub fn position(&self) -> usize {
        self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(CodecError::Eof)?;
        let slice = self.buf.get(self.pos..end).ok_or(CodecError::Eof)?;
        self.pos = end;
        Ok(slice)
    }

    /// Returns the unread bytes without consuming them.
    pub fn peek_rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    /// Consumes and returns everything that is left.
    pub fn take_rest(&mut self) -> &'a [u8] {
        let rest = &self.buf[self.pos..];
        self.pos = self.buf.len();
        rest
    }

    pub fn read_u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn read_i8(&mut self) -> Result<i8> {
        Ok(self.read_u8()? as i8)
    }

    pub fn read_bool(&mut self) -> Result<bool> {
        Ok(self.read_u8()? != 0)
    }

    pub fn read_u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn read_i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn read_u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn read_i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn read_i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn read_f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn read_f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    /// Reads a VarInt (at most 5 bytes).
    pub fn read_varint(&mut self) -> Result<i32> {
        let mut result: u32 = 0;
        for i in 0..5 {
            let b = self.read_u8()?;
            result |= u32::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(result as i32);
            }
        }
        Err(CodecError::VarIntTooLong)
    }

    /// Reads a VarLong (at most 10 bytes).
    pub fn read_varlong(&mut self) -> Result<i64> {
        let mut result: u64 = 0;
        for i in 0..10 {
            let b = self.read_u8()?;
            result |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(result as i64);
            }
        }
        Err(CodecError::VarLongTooLong)
    }

    /// Reads a VarInt-prefixed UTF-8 string.
    pub fn read_string(&mut self) -> Result<String> {
        let len = self.read_varint()?;
        if len < 0 {
            return Err(CodecError::NegativeLength(len));
        }
        let len = len as usize;
        if len > MAX_STRING_BYTES {
            return Err(CodecError::LengthLimit(len, MAX_STRING_BYTES));
        }
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| CodecError::InvalidUtf8)
    }

    /// Reads a VarInt-prefixed byte array, rejecting lengths above `max`.
    pub fn read_byte_array(&mut self, max: usize) -> Result<&'a [u8]> {
        let len = self.read_varint()?;
        if len < 0 {
            return Err(CodecError::NegativeLength(len));
        }
        let len = len as usize;
        if len > max {
            return Err(CodecError::LengthLimit(len, max));
        }
        self.take(len)
    }

    /// Reads a fixed-size byte array.
    pub fn read_fixed(&mut self, n: usize) -> Result<&'a [u8]> {
        self.take(n)
    }

    /// Reads a 16-byte UUID.
    pub fn read_uuid(&mut self) -> Result<Uuid> {
        let bytes: [u8; 16] = self.take(16)?.try_into().unwrap();
        Ok(Uuid::from_bytes(bytes))
    }

    /// Reads a packed block position (1.14+ layout: x:26 | z:26 | y:12).
    pub fn read_pos(&mut self) -> Result<BlockPos> {
        Ok(BlockPos::unpack(self.read_i64()? as u64))
    }

    /// Reads a present flag followed by a value.
    pub fn read_option<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        if self.read_bool()? {
            Ok(Some(f(self)?))
        } else {
            Ok(None)
        }
    }
}

/// A growable packet-body writer.
#[derive(Debug, Default)]
pub struct Writer {
    buf: BytesMut,
}

impl Writer {
    pub fn new() -> Self {
        Writer {
            buf: BytesMut::with_capacity(64),
        }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Writer {
            buf: BytesMut::with_capacity(cap),
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_bytes(self) -> Bytes {
        self.buf.freeze()
    }

    pub fn write_u8(&mut self, v: u8) {
        self.buf.put_u8(v);
    }

    pub fn write_i8(&mut self, v: i8) {
        self.buf.put_u8(v as u8);
    }

    pub fn write_bool(&mut self, v: bool) {
        self.buf.put_u8(u8::from(v));
    }

    pub fn write_u16(&mut self, v: u16) {
        self.buf.put_u16(v);
    }

    pub fn write_i16(&mut self, v: i16) {
        self.buf.put_i16(v);
    }

    pub fn write_u32(&mut self, v: u32) {
        self.buf.put_u32(v);
    }

    pub fn write_i32(&mut self, v: i32) {
        self.buf.put_i32(v);
    }

    pub fn write_i64(&mut self, v: i64) {
        self.buf.put_i64(v);
    }

    pub fn write_f32(&mut self, v: f32) {
        self.buf.put_f32(v);
    }

    pub fn write_f64(&mut self, v: f64) {
        self.buf.put_f64(v);
    }

    /// Writes a VarInt.
    pub fn write_varint(&mut self, value: i32) {
        let mut v = value as u32;
        loop {
            if v & !0x7f == 0 {
                self.buf.put_u8(v as u8);
                break;
            }
            self.buf.put_u8((v & 0x7f) as u8 | 0x80);
            v >>= 7;
        }
    }

    /// Writes a VarLong.
    pub fn write_varlong(&mut self, value: i64) {
        let mut v = value as u64;
        loop {
            if v & !0x7f == 0 {
                self.buf.put_u8(v as u8);
                break;
            }
            self.buf.put_u8((v & 0x7f) as u8 | 0x80);
            v >>= 7;
        }
    }

    /// Writes a VarInt-prefixed UTF-8 string.
    pub fn write_string(&mut self, s: &str) {
        self.write_varint(s.len() as i32);
        self.buf.put_slice(s.as_bytes());
    }

    /// Writes a VarInt-prefixed byte array.
    pub fn write_byte_array(&mut self, data: &[u8]) {
        self.write_varint(data.len() as i32);
        self.buf.put_slice(data);
    }

    /// Writes a fixed-size byte array without a length prefix.
    pub fn write_fixed(&mut self, data: &[u8]) {
        self.buf.put_slice(data);
    }

    pub fn write_uuid(&mut self, uuid: &Uuid) {
        self.buf.put_slice(uuid.as_bytes());
    }

    /// Writes a packed block position (1.14+ layout: x:26 | z:26 | y:12).
    pub fn write_pos(&mut self, pos: BlockPos) {
        self.write_i64(pos.pack_unchecked() as i64);
    }

    /// Writes an optional value as a boolean flag followed by the value.
    pub fn write_option<T>(&mut self, value: Option<&T>, f: impl FnOnce(&mut Self, &T)) {
        match value {
            Some(v) => {
                self.write_bool(true);
                f(self, v);
            }
            None => self.write_bool(false),
        }
    }

    /// Writes a count-prefixed list.
    pub fn write_list<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Self, &T)) {
        self.write_varint(items.len() as i32);
        for item in items {
            f(self, item);
        }
    }
}

/// A block position. Wire packing uses the 1.14+ layout `x:26 | z:26 | y:12`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        BlockPos { x, y, z }
    }

    fn fits(v: i32, bits: u32) -> bool {
        let limit = 1i64 << (bits - 1);
        let v = i64::from(v);
        v >= -limit && v < limit
    }

    /// Whether the coordinates fit the 26/12/26 bit fields.
    pub fn is_packable(&self) -> bool {
        Self::fits(self.x, 26) && Self::fits(self.z, 26) && Self::fits(self.y, 12)
    }

    /// Packs into a 64-bit value; out-of-range values are masked (callers validate first).
    pub fn pack_unchecked(&self) -> u64 {
        ((self.x as u64 & 0x3ff_ffff) << 38) | ((self.z as u64 & 0x3ff_ffff) << 12) | (self.y as u64 & 0xfff)
    }

    /// Packs with range validation.
    pub fn pack(&self) -> Result<u64> {
        if !self.is_packable() {
            return Err(CodecError::OutOfRange(self.x as i64, "block position"));
        }
        Ok(self.pack_unchecked())
    }

    /// Unpacks the 1.14+ layout.
    pub fn unpack(v: u64) -> Self {
        let sign = |value: u64, bits: u32| -> i32 {
            let shift = 64 - bits;
            ((value << shift) as i64 >> shift) as i32
        };
        BlockPos {
            x: sign(v >> 38, 26),
            z: sign((v >> 12) & 0x3ff_ffff, 26),
            y: sign(v & 0xfff, 12),
        }
    }

    /// Chunk coordinates containing this block.
    pub fn chunk(&self) -> (i32, i32) {
        (self.x >> 4, self.z >> 4)
    }

    /// Local coordinates within the chunk (0..16).
    pub fn local(&self) -> (usize, usize) {
        ((self.x & 15) as usize, (self.z & 15) as usize)
    }

    /// Section index relative to the minimum build height (`y >> 4`).
    pub fn section_y(&self) -> i32 {
        self.y >> 4
    }

    pub fn offset(&self, dx: i32, dy: i32, dz: i32) -> BlockPos {
        BlockPos::new(self.x + dx, self.y + dy, self.z + dz)
    }
}

/// Number of bytes a VarInt occupies on the wire.
pub fn varint_len(value: i32) -> usize {
    let mut v = value as u32;
    let mut n = 1;
    while v & !0x7f != 0 {
        v >>= 7;
        n += 1;
    }
    n
}

/// Reads just a VarInt from a byte slice, returning `(value, bytes_consumed)`.
pub fn read_varint_prefix(buf: &[u8]) -> Option<(i32, usize)> {
    let mut result: u32 = 0;
    for (i, &b) in buf.iter().take(5).enumerate() {
        result |= u32::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Some((result as i32, i + 1));
        }
    }
    None
}

/// Writes a VarInt into an arbitrary byte buffer.
pub fn write_varint_to(out: &mut BytesMut, value: i32) {
    let mut v = value as u32;
    loop {
        if v & !0x7f == 0 {
            out.put_u8(v as u8);
            break;
        }
        out.put_u8((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_boundaries() {
        for v in [0, 1, 127, 128, 255, 25565, 2097151, 2147483647, -1, -2147483648] {
            let mut w = Writer::new();
            w.write_varint(v);
            let bytes = w.into_bytes();
            assert_eq!(bytes.len(), varint_len(v));
            let mut r = Reader::new(&bytes);
            assert_eq!(r.read_varint().unwrap(), v);
            assert!(r.is_empty());
        }
        assert_eq!(
            Reader::new(&[0x80, 0x80, 0x80, 0x80, 0x80]).read_varint(),
            Err(CodecError::VarIntTooLong)
        );
    }

    #[test]
    fn varlong_round_trip() {
        for v in [0i64, 1, -1, i64::MAX, i64::MIN, 0x1234_5678_9abc_def0] {
            let mut w = Writer::new();
            w.write_varlong(v);
            let bytes = w.into_bytes();
            let mut r = Reader::new(&bytes);
            assert_eq!(r.read_varlong().unwrap(), v);
        }
    }

    #[test]
    fn position_packing_matches_vanilla_layout() {
        // Known answer from the 1.14+ layout: (1, 2, 3) packs to 0x00000040_00003002.
        let pos = BlockPos::new(1, 2, 3);
        assert_eq!(pos.pack().unwrap(), 0x0000_0040_0000_3002);
        assert_eq!(BlockPos::unpack(pos.pack().unwrap()), pos);
        // (-1, -1, -1) is all ones.
        assert_eq!(BlockPos::new(-1, -1, -1).pack().unwrap(), u64::MAX);
        for p in [
            BlockPos::new(0, -64, 0),
            BlockPos::new(0, -60, 0),
            BlockPos::new(-1, 319, 17),
            BlockPos::new(123456, 77, -654321),
        ] {
            let packed = p.pack().unwrap();
            assert_eq!(BlockPos::unpack(packed), p);
            let mut w = Writer::new();
            w.write_pos(p);
            let bytes = w.into_bytes();
            assert_eq!(Reader::new(&bytes).read_pos().unwrap(), p);
        }
        assert_eq!(BlockPos::new(0, -60, 0).pack().unwrap(), 0xfc4);
    }

    #[test]
    fn strings_and_arrays() {
        let mut w = Writer::new();
        w.write_string("hello");
        w.write_byte_array(&[1, 2, 3]);
        w.write_option(Some(&42i32), |w, v| w.write_varint(*v));
        w.write_option::<i32>(None, |w, v| w.write_varint(*v));
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes);
        assert_eq!(r.read_string().unwrap(), "hello");
        assert_eq!(r.read_byte_array(10).unwrap(), &[1, 2, 3]);
        assert_eq!(r.read_option(|r| r.read_varint()).unwrap(), Some(42));
        assert_eq!(r.read_option(|r| r.read_varint()).unwrap(), None);
    }

    #[test]
    fn rejects_bad_strings() {
        let mut w = Writer::new();
        w.write_varint(3);
        w.write_fixed(&[0xff, 0xfe, 0xfd]);
        let bytes = w.into_bytes();
        assert_eq!(Reader::new(&bytes).read_string(), Err(CodecError::InvalidUtf8));
        let neg = [0xff, 0xff, 0xff, 0xff, 0x0f];
        assert!(matches!(
            Reader::new(&neg).read_string(),
            Err(CodecError::NegativeLength(_))
        ));
    }
}
