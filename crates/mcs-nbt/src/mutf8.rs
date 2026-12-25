//! Java "modified UTF-8" (DataInput/DataOutput `readUTF`/`writeUTF`), which NBT strings use.
//!
//! Unlike standard UTF-8, U+0000 is encoded as the two bytes `C0 80`, and characters outside
//! the BMP are encoded as a UTF-16 surrogate pair of two three-byte sequences. Standard
//! four-byte UTF-8 sequences are also accepted when decoding, since some third-party tools
//! write them.

use crate::NbtError;

/// Appends the modified UTF-8 encoding of `s` to `out`.
pub fn encode(s: &str, out: &mut Vec<u8>) {
    let mut buf = [0u16; 2];
    for ch in s.chars() {
        for unit in ch.encode_utf16(&mut buf) {
            let u = *unit;
            match u {
                0x0001..=0x007f => out.push(u as u8),
                0x0000 | 0x0080..=0x07ff => {
                    out.push(0xc0 | ((u >> 6) as u8 & 0x1f));
                    out.push(0x80 | (u as u8 & 0x3f));
                }
                _ => {
                    out.push(0xe0 | ((u >> 12) as u8 & 0x0f));
                    out.push(0x80 | ((u >> 6) as u8 & 0x3f));
                    out.push(0x80 | (u as u8 & 0x3f));
                }
            }
        }
    }
}

/// Decodes modified UTF-8 into a `String`.
pub fn decode(bytes: &[u8]) -> Result<String, NbtError> {
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        match b0 {
            0x01..=0x7f => {
                units.push(u16::from(b0));
                i += 1;
            }
            0xc0..=0xdf => {
                let b1 = *bytes.get(i + 1).ok_or(NbtError::MalformedMutf8)?;
                if b1 & 0xc0 != 0x80 {
                    return Err(NbtError::MalformedMutf8);
                }
                units.push((u16::from(b0 & 0x1f) << 6) | u16::from(b1 & 0x3f));
                i += 2;
            }
            0xe0..=0xef => {
                let b1 = *bytes.get(i + 1).ok_or(NbtError::MalformedMutf8)?;
                let b2 = *bytes.get(i + 2).ok_or(NbtError::MalformedMutf8)?;
                if b1 & 0xc0 != 0x80 || b2 & 0xc0 != 0x80 {
                    return Err(NbtError::MalformedMutf8);
                }
                units.push(
                    (u16::from(b0 & 0x0f) << 12)
                        | (u16::from(b1 & 0x3f) << 6)
                        | u16::from(b2 & 0x3f),
                );
                i += 3;
            }
            0xf0..=0xf7 => {
                // Tolerated non-standard four-byte sequence.
                let rest = &bytes[i..];
                let s = std::str::from_utf8(&rest[..rest.len().min(4)]);
                let (ch, len) = match s {
                    Ok(text) => match text.chars().next() {
                        Some(c) if c as u32 >= 0x10000 => (c, c.len_utf8()),
                        _ => return Err(NbtError::MalformedMutf8),
                    },
                    Err(e) => {
                        if e.valid_up_to() > 0 {
                            let text = std::str::from_utf8(&rest[..e.valid_up_to()]).unwrap();
                            let c = text.chars().next().ok_or(NbtError::MalformedMutf8)?;
                            (c, c.len_utf8())
                        } else {
                            return Err(NbtError::MalformedMutf8);
                        }
                    }
                };
                let mut buf = [0u16; 2];
                units.extend_from_slice(ch.encode_utf16(&mut buf));
                i += len;
            }
            _ => return Err(NbtError::MalformedMutf8),
        }
    }
    let mut out = String::with_capacity(units.len());
    for r in char::decode_utf16(units) {
        out.push(r.map_err(|_| NbtError::MalformedMutf8)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for s in ["hello", "Grüße", "日本語", "😀 emoji", "nul\0byte", ""] {
            let mut b = Vec::new();
            encode(s, &mut b);
            assert_eq!(decode(&b).unwrap(), s);
        }
    }

    #[test]
    fn nul_is_two_bytes() {
        let mut b = Vec::new();
        encode("\0", &mut b);
        assert_eq!(b, [0xc0, 0x80]);
    }
}
