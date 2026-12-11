//! Packet compression (`set_compression`): zlib with a size threshold.
//!
//! After compression is enabled every frame is `[frame length][data length][data]`.
//! A data length of 0 means the data is stored uncompressed; otherwise it is the
//! uncompressed size of the zlib stream that follows.

use std::fmt;
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use crate::VarIntError;
use crate::decode_var_i32;
use crate::encode_var_i32;

/// An error while opening a compressed packet from an untrusted peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompressError {
    /// The data length prefix was malformed.
    Length(VarIntError),
    /// The declared uncompressed size is negative, or above the limit.
    BadSize,
    /// A packet below the threshold was sent compressed.
    BelowThreshold,
    /// The zlib stream was corrupt or did not match its declared size.
    Corrupt,
}

impl fmt::Display for CompressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(e) => write!(f, "bad data length: {e}"),
            Self::BadSize => f.write_str("uncompressed size out of range"),
            Self::BelowThreshold => f.write_str("compressed packet below threshold"),
            Self::Corrupt => f.write_str("corrupt compressed packet"),
        }
    }
}
impl std::error::Error for CompressError {}

/// Returns the packet bytes (`id` + body) held in a compressed-format frame payload.
///
/// `max_uncompressed` bounds the output *before* inflating, and inflating itself is
/// capped, so a tiny hostile stream cannot expand into gigabytes.
///
/// # Errors
///
/// Returns [`CompressError`] for malformed, oversized or corrupt data.
pub fn open_payload(
    payload: &[u8],
    threshold: usize,
    max_uncompressed: usize,
) -> Result<Vec<u8>, CompressError> {
    let (declared, used) = decode_var_i32(payload).map_err(CompressError::Length)?;
    let rest = &payload[used..];
    if declared == 0 {
        return Ok(rest.to_vec());
    }
    let declared = usize::try_from(declared).map_err(|_| CompressError::BadSize)?;
    if declared > max_uncompressed {
        return Err(CompressError::BadSize);
    }
    if declared < threshold {
        return Err(CompressError::BelowThreshold);
    }
    let mut out = Vec::with_capacity(declared);
    let mut decoder = ZlibDecoder::new(rest).take(declared as u64 + 1);
    decoder.read_to_end(&mut out).map_err(|_| CompressError::Corrupt)?;
    if out.len() == declared { Ok(out) } else { Err(CompressError::Corrupt) }
}

/// Builds a complete frame for packet `id`/`body`.
///
/// With `threshold == None` this is the plain format. Otherwise packets of at least
/// `threshold` bytes are zlib-compressed and smaller ones are stored with data length 0.
///
/// # Panics
///
/// Panics if the packet is larger than `i32::MAX` bytes.
#[must_use]
pub fn build_frame(id: i32, body: &[u8], threshold: Option<usize>) -> Vec<u8> {
    let mut packet = Vec::with_capacity(body.len() + 5);
    encode_var_i32(id, &mut packet);
    packet.extend_from_slice(body);
    let mut inner = Vec::new();
    match threshold {
        None => inner = packet,
        Some(t) if packet.len() < t => {
            inner.push(0);
            inner.extend_from_slice(&packet);
        }
        Some(_) => {
            encode_var_i32(i32::try_from(packet.len()).expect("packet fits i32"), &mut inner);
            let mut z = ZlibEncoder::new(inner, Compression::fast());
            z.write_all(&packet).expect("writing to a Vec cannot fail");
            inner = z.finish().expect("finishing a Vec cannot fail");
        }
    }
    let mut out = Vec::with_capacity(inner.len() + 5);
    encode_var_i32(i32::try_from(inner.len()).expect("frame fits i32"), &mut out);
    out.extend_from_slice(&inner);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PacketLimits, read_frame};

    fn payload(frame: &[u8]) -> Vec<u8> {
        read_frame(frame, PacketLimits::default()).unwrap().0.to_vec()
    }

    #[test]
    fn small_packets_are_stored() {
        let f = build_frame(0x26, &[1, 2, 3], Some(256));
        assert_eq!(open_payload(&payload(&f), 256, 1 << 20).unwrap(), [0x26, 1, 2, 3]);
        assert_eq!(f, [5, 0, 0x26, 1, 2, 3]);
    }

    #[test]
    fn large_packets_round_trip_and_shrink() {
        let body = vec![7_u8; 50_000];
        let f = build_frame(0x2c, &body, Some(256));
        assert!(f.len() < 1000, "{}", f.len());
        let got = open_payload(&payload(&f), 256, 1 << 20).unwrap();
        assert_eq!(got[0], 0x2c);
        assert_eq!(&got[1..], &body[..]);
    }

    #[test]
    fn no_compression_is_the_plain_format() {
        assert_eq!(build_frame(0x26, &[1, 2], None), [3, 0x26, 1, 2]);
    }

    #[test]
    fn rejects_declared_size_above_limit_without_inflating() {
        let mut p = Vec::new();
        encode_var_i32(2_000_000_000, &mut p);
        p.extend_from_slice(&[0x78, 0x9c]);
        assert_eq!(open_payload(&p, 256, 1 << 20), Err(CompressError::BadSize));
    }

    #[test]
    fn rejects_zip_bomb_that_lies_about_its_size() {
        // Declares 300 bytes but the stream inflates to 1 MiB.
        let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
        z.write_all(&vec![0_u8; 1 << 20]).unwrap();
        let data = z.finish().unwrap();
        let mut p = Vec::new();
        encode_var_i32(300, &mut p);
        p.extend_from_slice(&data);
        assert_eq!(open_payload(&p, 256, 1 << 20), Err(CompressError::Corrupt));
    }

    #[test]
    fn rejects_compressed_below_threshold_and_garbage() {
        let mut p = Vec::new();
        encode_var_i32(10, &mut p);
        p.extend_from_slice(&[1, 2, 3]);
        assert_eq!(open_payload(&p, 256, 1 << 20), Err(CompressError::BelowThreshold));
        let mut g = Vec::new();
        encode_var_i32(300, &mut g);
        g.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(open_payload(&g, 256, 1 << 20), Err(CompressError::Corrupt));
    }
}
