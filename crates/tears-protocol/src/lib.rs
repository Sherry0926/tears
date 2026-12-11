//! Minecraft Java protocol building blocks.
//!
//! This crate deliberately contains no server state. Keeping packet framing
//! separate makes it cheap to fuzz and lets the network runtime apply limits
//! before allocating world data.

use std::fmt;

pub mod compress;
pub mod wire;

/// Maximum number of bytes allowed by Minecraft's signed 32-bit `VarInt`.
pub const MAX_VAR_INT_BYTES: usize = 5;

/// An error while decoding a `VarInt` from untrusted packet data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VarIntError {
    /// The caller must supply more bytes.
    Incomplete,
    /// The encoding is larger than a signed 32-bit `VarInt`.
    TooLong,
}

impl fmt::Display for VarIntError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomplete => f.write_str("incomplete VarInt"),
            Self::TooLong => f.write_str("VarInt is longer than five bytes"),
        }
    }
}
impl std::error::Error for VarIntError {}

/// Encodes a signed 32-bit Minecraft `VarInt` into `output`.
pub fn encode_var_i32(value: i32, output: &mut Vec<u8>) {
    let mut value = u32::from_ne_bytes(value.to_ne_bytes());
    loop {
        let mut byte = (value & 0x7f).to_le_bytes()[0];
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        output.push(byte);
        if value == 0 {
            return;
        }
    }
}

/// Decodes one `VarInt`, returning its value and bytes consumed.
///
/// # Errors
///
/// Returns [`VarIntError::Incomplete`] when more bytes are needed, or
/// [`VarIntError::TooLong`] when the encoded value exceeds five bytes.
pub fn decode_var_i32(input: &[u8]) -> Result<(i32, usize), VarIntError> {
    let mut value = 0_u32;
    for (index, byte) in input.iter().copied().take(MAX_VAR_INT_BYTES).enumerate() {
        value |= u32::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Ok((i32::from_ne_bytes(value.to_ne_bytes()), index + 1));
        }
    }
    if input.len() >= MAX_VAR_INT_BYTES {
        Err(VarIntError::TooLong)
    } else {
        Err(VarIntError::Incomplete)
    }
}

/// Limits imposed before a packet is allocated or decompressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketLimits {
    /// Largest accepted packet payload in bytes.
    pub max_packet_bytes: usize,
}
impl Default for PacketLimits {
    fn default() -> Self {
        Self { max_packet_bytes: 2 * 1024 * 1024 }
    }
}

/// Reads a length-prefixed frame without copying its payload.
///
/// # Errors
///
/// Returns an error when the length prefix is invalid, the frame is incomplete,
/// or the declared payload exceeds the configured limit.
pub fn read_frame(input: &[u8], limits: PacketLimits) -> Result<(&[u8], usize), FrameError> {
    let (length, prefix_len) = decode_var_i32(input).map_err(FrameError::Length)?;
    let length = usize::try_from(length).map_err(|_| FrameError::NegativeLength)?;
    if length > limits.max_packet_bytes {
        return Err(FrameError::TooLarge { length, limit: limits.max_packet_bytes });
    }
    let end = prefix_len.checked_add(length).ok_or(FrameError::NegativeLength)?;
    let payload = input.get(prefix_len..end).ok_or(FrameError::Incomplete)?;
    Ok((payload, end))
}

/// An error while reading a packet frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// Invalid `VarInt` prefix.
    Length(VarIntError),
    /// Negative frame size.
    NegativeLength,
    /// Frame exceeds configured limit.
    TooLarge {
        /// Packet length supplied by the peer.
        length: usize,
        /// Maximum permitted packet length.
        limit: usize,
    },
    /// More bytes needed.
    Incomplete,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn var_int_round_trips_boundary_values() {
        for value in [0, 1, 127, 128, 255, 2_097_151, i32::MAX, -1, i32::MIN] {
            let mut encoded = Vec::new();
            encode_var_i32(value, &mut encoded);
            assert_eq!(decode_var_i32(&encoded), Ok((value, encoded.len())));
        }
    }
    #[test]
    fn frame_refuses_oversized_input_before_use() {
        let mut bytes = Vec::new();
        encode_var_i32(10, &mut bytes);
        bytes.extend_from_slice(&[0; 10]);
        assert_eq!(
            read_frame(&bytes, PacketLimits { max_packet_bytes: 9 }),
            Err(FrameError::TooLarge { length: 10, limit: 9 })
        );
    }
}
