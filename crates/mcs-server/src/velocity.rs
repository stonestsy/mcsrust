//! Velocity modern forwarding: verifies and parses the HMAC-SHA256 signed player info
//! that a Velocity proxy returns for the `velocity:player_info` login plugin request.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Minimal HMAC-SHA256 (RFC 2104) built on `sha2::Sha256`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        key_block[..32].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut result = [0u8; 32];
    result.copy_from_slice(&out);
    result
}

/// Verified player profile forwarded by Velocity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VelocityProfile {
    pub uuid: Uuid,
    pub name: String,
    pub properties: Vec<(String, String, Option<String>)>,
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<i32> {
    let mut value = 0u32;
    let mut shift = 0;
    loop {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value as i32);
        }
        shift += 7;
        if shift >= 35 {
            return None;
        }
    }
}

fn read_string(buf: &[u8], pos: &mut usize) -> Option<String> {
    let len = read_varint(buf, pos)?;
    if len < 0 || len > 32767 {
        return None;
    }
    let end = pos.checked_add(len as usize)?;
    let bytes = buf.get(*pos..end)?;
    *pos = end;
    String::from_utf8(bytes.to_vec()).ok()
}

fn parse_properties(
    data: &[u8],
    mut pos: usize,
    count: usize,
) -> Option<(Vec<(String, String, Option<String>)>, usize)> {
    if count > 64 {
        return None;
    }
    let mut properties = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_string(data, &mut pos)?;
        let value = read_string(data, &mut pos)?;
        let has_signature = *data.get(pos)? != 0;
        pos += 1;
        let signature = if has_signature {
            Some(read_string(data, &mut pos)?)
        } else {
            None
        };
        properties.push((name, value, signature));
    }
    Some((properties, pos))
}

/// Parses the unsigned forwarding payload. Velocity writes the property count as a
/// VarInt in modern versions and as an int in early builds, so both layouts are accepted.
fn parse_payload(data: &[u8]) -> Option<VelocityProfile> {
    let mut pos = 0usize;
    let version = read_varint(data, &mut pos)?;
    if !(1..=4).contains(&version) {
        return None;
    }
    let _address = read_string(data, &mut pos)?;
    let uuid_bytes: [u8; 16] = data.get(pos..pos + 16)?.try_into().ok()?;
    pos += 16;
    let name = read_string(data, &mut pos)?;
    if name.is_empty() {
        return None;
    }
    let uuid = Uuid::from_u128(u128::from_be_bytes(uuid_bytes));
    // Try VarInt property count first, then a 32-bit int count. Version 1 payloads have
    // no trailing data, so the VarInt layout must consume the whole payload.
    let mut varint_pos = pos;
    let varint_profile = read_varint(data, &mut varint_pos).and_then(|count| {
        if count < 0 {
            return None;
        }
        let (properties, end) = parse_properties(data, varint_pos, count as usize)?;
        if version == 1 && end != data.len() {
            return None;
        }
        Some(VelocityProfile {
            uuid,
            name: name.clone(),
            properties,
        })
    });
    if let Some(profile) = varint_profile {
        return Some(profile);
    }
    let count = i32::from_be_bytes(data.get(pos..pos + 4)?.try_into().ok()?);
    if count < 0 {
        return None;
    }
    let (properties, _) = parse_properties(data, pos + 4, count as usize)?;
    Some(VelocityProfile {
        uuid,
        name,
        properties,
    })
}

/// Verifies the HMAC signature and parses a `velocity:player_info` response payload.
/// The payload is `signature (32 bytes) || data`.
pub fn verify_forwarding(secret: &str, payload: &[u8]) -> Option<VelocityProfile> {
    if payload.len() < 33 {
        return None;
    }
    let (signature, data) = payload.split_at(32);
    let expected = hmac_sha256(secret.as_bytes(), data);
    let mut diff = 0u8;
    for (a, b) in signature.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return None;
    }
    parse_payload(data)
}

/// Builds a signed forwarding payload (used by tests and tooling).
pub fn sign_payload(secret: &str, data: &[u8]) -> Vec<u8> {
    let mut out = hmac_sha256(secret.as_bytes(), data).to_vec();
    out.extend_from_slice(data);
    out
}

/// Encodes a forwarding payload body for version 1 (used by tests).
pub fn encode_payload_v1(address: &str, uuid: Uuid, name: &str, properties: &[(String, String, Option<String>)], int_count: bool) -> Vec<u8> {
    fn varint(out: &mut Vec<u8>, value: i32) {
        let mut v = value as u32;
        loop {
            if v & !0x7f == 0 {
                out.push(v as u8);
                return;
            }
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
    }
    fn string(out: &mut Vec<u8>, s: &str) {
        varint(out, s.len() as i32);
        out.extend_from_slice(s.as_bytes());
    }
    let mut out = Vec::new();
    varint(&mut out, 1);
    string(&mut out, address);
    out.extend_from_slice(&uuid.as_u128().to_be_bytes());
    string(&mut out, name);
    if int_count {
        out.extend_from_slice(&(properties.len() as i32).to_be_bytes());
    } else {
        varint(&mut out, properties.len() as i32);
    }
    for (name, value, signature) in properties {
        string(&mut out, name);
        string(&mut out, value);
        out.push(u8::from(signature.is_some()));
        if let Some(signature) = signature {
            string(&mut out, signature);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_vector() {
        // RFC 4231 test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn verifies_signed_forwarding_payloads() {
        let uuid = Uuid::from_u128(0x1234_5678_9abc_def0_1122_3344_5566_7788);
        let props = vec![(
            "textures".to_string(),
            "dGV4dHVyZXM=".to_string(),
            Some("c2ln".to_string()),
        )];
        for int_count in [false, true] {
            let body = encode_payload_v1("127.0.0.1", uuid, "Alex", &props, int_count);
            let payload = sign_payload("secret", &body);
            let profile = verify_forwarding("secret", &payload).unwrap();
            assert_eq!(profile.uuid, uuid);
            assert_eq!(profile.name, "Alex");
            assert_eq!(profile.properties, props);
            // Wrong secret and tampered payloads are rejected.
            assert!(verify_forwarding("other", &payload).is_none());
            let mut tampered = payload.clone();
            tampered[40] ^= 1;
            assert!(verify_forwarding("secret", &tampered).is_none());
        }
    }
}
