//! Login authentication: RSA key exchange helpers, offline UUIDs, the Minecraft server
//! hash and the Mojang `hasJoined` session check.

use md5::{Digest as Md5Digest, Md5};
use rand::RngCore;
use rsa::pkcs8::EncodePublicKey;
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};
use serde::Deserialize;
use sha1::Sha1;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("failed to generate the RSA key pair: {0}")]
    KeyGeneration(String),
    #[error("failed to encode the public key: {0}")]
    PublicKey(String),
    #[error("session server request failed: {0}")]
    Http(String),
    #[error("session server rejected the login (not joined)")]
    NotJoined,
    #[error("invalid session response: {0}")]
    InvalidResponse(String),
}

/// The server's RSA key pair used by the online-mode encryption handshake.
pub struct LoginKeys {
    private: RsaPrivateKey,
    public_der: Vec<u8>,
}

impl LoginKeys {
    /// Generates a fresh 1024-bit RSA key pair (the size the vanilla protocol uses).
    pub fn generate() -> Result<Self, AuthError> {
        let mut rng = rand::thread_rng();
        let private = RsaPrivateKey::new(&mut rng, 1024).map_err(|e| AuthError::KeyGeneration(e.to_string()))?;
        let public = RsaPublicKey::from(&private);
        let public_der = public
            .to_public_key_der()
            .map_err(|e| AuthError::PublicKey(e.to_string()))?
            .as_bytes()
            .to_vec();
        Ok(LoginKeys { private, public_der })
    }

    /// X.509 SubjectPublicKeyInfo DER of the public key (sent in Encryption Request).
    pub fn public_key_der(&self) -> &[u8] {
        &self.public_der
    }

    /// Decrypts PKCS#1 v1.5 ciphertext (client shared secret / verify token).
    pub fn decrypt(&self, ciphertext: &[u8]) -> Option<Vec<u8>> {
        self.private.decrypt(Pkcs1v15Encrypt, ciphertext).ok()
    }

    /// Modulus size in bits, used in logs and tests.
    pub fn key_bits(&self) -> usize {
        self.private.n().bits()
    }
}

/// Offline-mode UUID: `UUID.nameUUIDFromBytes("OfflinePlayer:" + name)` (MD5, version 3).
pub fn offline_uuid(name: &str) -> Uuid {
    let mut hasher = Md5::new();
    hasher.update(b"OfflinePlayer:");
    hasher.update(name.as_bytes());
    let mut bytes: [u8; 16] = hasher.finalize().into();
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Random bytes for the encryption verify token.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    rand::thread_rng().fill_bytes(&mut out);
    out
}

/// The Minecraft "server hash" used by `hasJoined`: SHA-1 over the server id, the shared
/// secret and the public key, rendered as a signed big-integer hex string.
pub fn server_hash(server_id: &str, shared_secret: &[u8], public_key_der: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(server_id.as_bytes());
    hasher.update(shared_secret);
    hasher.update(public_key_der);
    let digest: [u8; 20] = hasher.finalize().into();

    if digest[0] & 0x80 != 0 {
        // Two's complement negation for BigInteger's signed hex notation.
        let mut neg = [0u8; 20];
        let mut carry = 1u16;
        for i in (0..20).rev() {
            let value = u16::from(!digest[i]) + carry;
            neg[i] = value as u8;
            carry = value >> 8;
        }
        let encoded = hex::encode(neg);
        format!("-{}", strip_leading_zeros(&encoded))
    } else {
        let encoded = hex::encode(digest);
        strip_leading_zeros(&encoded).to_string()
    }
}

fn strip_leading_zeros(hex: &str) -> &str {
    let trimmed = hex.trim_start_matches('0');
    if trimmed.is_empty() {
        "0"
    } else {
        trimmed
    }
}

/// The profile returned by the session server.
#[derive(Debug, Clone)]
pub struct JoinedProfile {
    pub uuid: Uuid,
    pub name: String,
    pub properties: Vec<(String, String, Option<String>)>,
}

#[derive(Debug, Deserialize)]
struct SessionProperty {
    name: String,
    value: String,
    #[serde(default)]
    signature: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SessionResponse {
    id: String,
    name: String,
    #[serde(default)]
    properties: Vec<SessionProperty>,
}

/// Client for the Mojang session server.
#[derive(Debug, Clone)]
pub struct SessionClient {
    http: reqwest::Client,
    base_url: String,
}

impl SessionClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(8))
            .user_agent(concat!("mcsrust/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        SessionClient {
            http,
            base_url: "https://sessionserver.mojang.com".to_string(),
        }
    }

    /// Env override for tests (`MCS_SESSION_SERVER`), otherwise Mojang's session server.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Calls `GET /session/minecraft/hasJoined?username=..&serverId=..`.
    pub async fn has_joined(&self, username: &str, server_hash: &str) -> Result<JoinedProfile, AuthError> {
        let url = format!("{}/session/minecraft/hasJoined", self.base_url);
        let response = self
            .http
            .get(&url)
            .query(&[("username", username), ("serverId", server_hash)])
            .send()
            .await
            .map_err(|e| AuthError::Http(e.to_string()))?;
        if response.status() == reqwest::StatusCode::NO_CONTENT || response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(AuthError::NotJoined);
        }
        if !response.status().is_success() {
            return Err(AuthError::Http(format!("status {}", response.status())));
        }
        let body: SessionResponse = response
            .json()
            .await
            .map_err(|e| AuthError::InvalidResponse(e.to_string()))?;
        let id_bytes = hex::decode(&body.id).map_err(|e| AuthError::InvalidResponse(e.to_string()))?;
        let uuid = Uuid::from_slice(&id_bytes).map_err(|e| AuthError::InvalidResponse(e.to_string()))?;
        let properties = body
            .properties
            .into_iter()
            .map(|p| (p.name, p.value, p.signature))
            .collect();
        Ok(JoinedProfile {
            uuid,
            name: body.name,
            properties,
        })
    }
}

impl Default for SessionClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Validates a Minecraft user name (1-16 chars of `A-Z a-z 0-9 _`).
pub fn valid_username(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Formats a UUID in the dashed form used in status JSON and logs.
pub fn dashed_uuid(uuid: &Uuid) -> String {
    uuid.hyphenated().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_is_stable_and_version_3() {
        let a = offline_uuid("Steve");
        let b = offline_uuid("Steve");
        assert_eq!(a, b);
        assert_eq!(a.get_version_num(), 3);
        assert_ne!(a, offline_uuid("Alex"));
        // Known value: UUID.nameUUIDFromBytes("OfflinePlayer:Steve").
        assert_eq!(dashed_uuid(&a), "5627dd98-e6be-3c21-b8a8-e92344183641");
    }

    #[test]
    fn username_validation() {
        assert!(valid_username("Steve"));
        assert!(valid_username("a_b_C123"));
        assert!(!valid_username(""));
        assert!(!valid_username("this_name_is_too_long"));
        assert!(!valid_username("bad name"));
        assert!(!valid_username("bad-name"));
    }

    #[test]
    fn server_hash_matches_reference_vectors() {
        // `new BigInteger(sha1(serverId + secret + publicKey)).toString(16)` in Java.
        // The "Notch" vector is the classic protocol documentation example.
        assert_eq!(
            server_hash("Notch", &[], &[]),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        // Vectors whose SHA-1 digest has its high bit set: rendered as negative hex.
        assert_eq!(
            server_hash("test", &[], &[]),
            "-56b5701a334e6459e3b3f78c2c6e167867d0442d"
        );
        assert_eq!(
            server_hash("", b"secret", b"key"),
            "-677a0750fbd76eca20da61cb42dd2e801ba157e2"
        );
        assert_eq!(
            server_hash("Notch", b"secret", b"key"),
            "2c3f07428168dda020b61716ea4ebb2724cd3fe4"
        );
    }

    #[test]
    fn rsa_key_exchange_round_trip() {
        let keys = LoginKeys::generate().unwrap();
        assert_eq!(keys.key_bits(), 1024);
        // Encrypt with the public key the way a client would, decrypt on the server.
        use rsa::pkcs8::DecodePublicKey;
        let pubkey = rsa::RsaPublicKey::from_public_key_der(keys.public_key_der()).unwrap();
        let mut rng = rand::thread_rng();
        let secret = *b"0123456789abcdef";
        let ciphertext = pubkey.encrypt(&mut rng, Pkcs1v15Encrypt, &secret).unwrap();
        assert_eq!(keys.decrypt(&ciphertext).unwrap(), secret);
        // Garbage fails cleanly.
        assert!(keys.decrypt(&[0u8; 8]).is_none());
    }
}
