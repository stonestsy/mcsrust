//! Minecraft Java Edition 26.1.2 (protocol 775) wire protocol.
//!
//! The crate is transport-aware but game-agnostic: [`codec`] holds the primitive types
//! (VarInt, strings, packed positions), [`frame`] turns byte streams into packets
//! (length prefix, zlib compression, AES-128-CFB8 encryption), and [`packet`] defines the
//! packets a server needs for the handshake, status, login, configuration and play states.

pub mod codec;
pub mod crypto;
pub mod frame;
pub mod packet;

pub use codec::{BlockPos, CodecError, Reader, Writer};
pub use frame::{PacketReader, PacketWriter, RawPacket};
pub use packet::{Clientbound, Serverbound};

/// Protocol number of Minecraft Java Edition 26.1, 26.1.1 and 26.1.2.
pub const PROTOCOL_VERSION: i32 = 775;
/// Human readable version name reported in the status response.
pub const VERSION_NAME: &str = "26.1.2";

/// Errors raised by the framing layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Codec(#[from] CodecError),
    #[error("frame length {0} exceeds the maximum {1}")]
    FrameTooLong(usize, usize),
    #[error("declared uncompressed length {declared} does not match inflated length {actual}")]
    LengthMismatch { declared: usize, actual: usize },
    #[error("compression error: {0}")]
    Compression(String),
    #[error("stream ended in the middle of a packet")]
    UnexpectedEof,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience alias for fallible protocol operations.
pub type Result<T> = std::result::Result<T, Error>;
