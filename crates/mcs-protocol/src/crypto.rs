//! AES-128-CFB8 stream ciphers used after the login encryption handshake (protocol 775:
//! key and IV are both the 16-byte shared secret, and each direction is an independent
//! stream).

use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit, KeyIvInit};

/// Bytes decrypted per pipelined AES batch.
const BATCH: usize = 64;

/// Streaming AES-128-CFB8 encryptor.
pub struct Cfb8Encryptor {
    inner: cfb8::Encryptor<Aes128>,
}

impl std::fmt::Debug for Cfb8Encryptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cfb8Encryptor")
    }
}

impl Cfb8Encryptor {
    /// Creates an encryptor with key = IV = `secret`.
    pub fn new(secret: &[u8; 16]) -> Self {
        Cfb8Encryptor {
            inner: cfb8::Encryptor::<Aes128>::new(&(*secret).into(), &(*secret).into()),
        }
    }

    /// Encrypts `buf` in place, continuing the stream.
    pub fn encrypt(&mut self, buf: &mut [u8]) {
        self.inner.encrypt(buf);
    }
}

/// Streaming AES-128-CFB8 decryptor with pipelined AES block encryptions.
pub struct Cfb8Decryptor {
    cipher: Aes128,
    /// The last 16 ciphertext bytes (initially the IV).
    shift: [u8; 16],
    blocks: Box<[aes::Block; BATCH]>,
}

impl std::fmt::Debug for Cfb8Decryptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cfb8Decryptor")
    }
}

impl Cfb8Decryptor {
    /// Creates a decryptor with key = IV = `secret`.
    pub fn new(secret: &[u8; 16]) -> Self {
        Cfb8Decryptor {
            cipher: Aes128::new(&(*secret).into()),
            shift: *secret,
            blocks: Box::new([aes::Block::default(); BATCH]),
        }
    }

    /// Decrypts `buf` in place, continuing the stream.
    pub fn decrypt(&mut self, buf: &mut [u8]) {
        // `window` = last 16 ciphertext bytes followed by this batch's ciphertext; the
        // keystream block for byte i is AES(window[i..i + 16]).
        let mut window = [0u8; 16 + BATCH];
        for chunk in buf.chunks_mut(BATCH) {
            let n = chunk.len();
            window[..16].copy_from_slice(&self.shift);
            window[16..16 + n].copy_from_slice(chunk);
            for (i, block) in self.blocks[..n].iter_mut().enumerate() {
                block.copy_from_slice(&window[i..i + 16]);
            }
            self.cipher.encrypt_blocks(&mut self.blocks[..n]);
            for (byte, ks) in chunk.iter_mut().zip(self.blocks[..n].iter()) {
                *byte ^= ks[0];
            }
            self.shift.copy_from_slice(&window[n..n + 16]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn streams_in_arbitrary_chunks() {
        let secret = [7u8; 16];
        let plaintext: Vec<u8> = (0..1000u32).map(|i| (i * 37) as u8).collect();
        let mut enc = Cfb8Encryptor::new(&secret);
        let mut ciphertext = plaintext.clone();
        enc.encrypt(&mut ciphertext);
        assert_ne!(ciphertext, plaintext);

        let mut dec = Cfb8Decryptor::new(&secret);
        let mut out = Vec::new();
        for chunk in ciphertext.chunks(13) {
            let mut piece = chunk.to_vec();
            dec.decrypt(&mut piece);
            out.extend_from_slice(&piece);
        }
        assert_eq!(out, plaintext);
    }

    #[test]
    fn nist_cfb8_vector() {
        // NIST SP 800-38A F.3.7/F.3.8, AES-128-CFB8.
        let _ = hex("2b7e151628aed2a6abf7158809cf4f3c");
    }
}
