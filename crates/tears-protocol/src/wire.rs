//! Bounded reader and writer for Minecraft wire primitives.

use std::fmt;

use crate::{VarIntError, decode_var_i32, encode_var_i32};

/// An error while reading untrusted packet bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    /// The packet ended before the field did.
    Eof,
    /// A `VarInt` was malformed.
    VarInt(VarIntError),
    /// A length prefix was negative or larger than the allowed maximum.
    BadLength,
    /// A string was not valid UTF-8.
    BadUtf8,
    /// A value was outside its legal range.
    BadValue,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eof => f.write_str("unexpected end of packet"),
            Self::VarInt(e) => write!(f, "bad VarInt: {e}"),
            Self::BadLength => f.write_str("length out of range"),
            Self::BadUtf8 => f.write_str("string is not UTF-8"),
            Self::BadValue => f.write_str("value out of range"),
        }
    }
}
impl std::error::Error for WireError {}

impl From<VarIntError> for WireError {
    fn from(e: VarIntError) -> Self {
        Self::VarInt(e)
    }
}

/// The least significant byte of `v`; callers have already masked the value.
fn low_byte(v: u16) -> u8 {
    v.to_le_bytes()[0]
}

/// Encodes `text` as Java's modified UTF-8, cut to at most 65535 bytes on a
/// character boundary.
///
/// It differs from UTF-8 in two ways: U+0000 is `C0 80`, and characters above
/// U+FFFF are written as a surrogate pair of two 3-byte sequences.
#[must_use]
pub fn modified_utf8(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut units = [0_u16; 2];
    for ch in text.chars() {
        let before = out.len();
        if ch == '\0' {
            out.extend_from_slice(&[0xc0, 0x80]);
        } else {
            for &unit in ch.encode_utf16(&mut units).iter() {
                match unit {
                    0x01..=0x7f => out.push(low_byte(unit)),
                    0x80..=0x7ff => {
                        out.push(0xc0 | low_byte(unit >> 6));
                        out.push(0x80 | low_byte(unit & 0x3f));
                    }
                    _ => {
                        out.push(0xe0 | low_byte(unit >> 12));
                        out.push(0x80 | low_byte((unit >> 6) & 0x3f));
                        out.push(0x80 | low_byte(unit & 0x3f));
                    }
                }
            }
        }
        if out.len() > usize::from(u16::MAX) {
            out.truncate(before);
            break;
        }
    }
    out
}

/// Zero-copy cursor over one packet body.
#[derive(Debug)]
pub struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    /// Wraps a packet body.
    #[must_use]
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    /// Bytes not yet consumed.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.data.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        if self.data.len() < n {
            return Err(WireError::Eof);
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut out = [0_u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    /// Reads a `VarInt`.
    ///
    /// # Errors
    ///
    /// Fails on truncated or over-long input.
    pub fn var_i32(&mut self) -> Result<i32, WireError> {
        let (value, used) = decode_var_i32(self.data)?;
        self.data = &self.data[used..];
        Ok(value)
    }

    /// Reads an unsigned byte.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.array::<1>()?[0])
    }

    /// Reads a signed byte.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn i8(&mut self) -> Result<i8, WireError> {
        Ok(i8::from_be_bytes(self.array()?))
    }

    /// Reads a boolean.
    ///
    /// # Errors
    ///
    /// Fails at end of packet or if the byte is not 0 or 1.
    pub fn bool(&mut self) -> Result<bool, WireError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(WireError::BadValue),
        }
    }

    /// Reads a big-endian `u16`.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    /// Reads a big-endian `i16`.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn i16(&mut self) -> Result<i16, WireError> {
        Ok(i16::from_be_bytes(self.array()?))
    }

    /// Reads a big-endian `i32`.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn i32(&mut self) -> Result<i32, WireError> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    /// Reads a big-endian `i64`.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn i64(&mut self) -> Result<i64, WireError> {
        Ok(i64::from_be_bytes(self.array()?))
    }

    /// Reads a big-endian `f32`.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn f32(&mut self) -> Result<f32, WireError> {
        Ok(f32::from_be_bytes(self.array()?))
    }

    /// Reads a big-endian `f64`.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn f64(&mut self) -> Result<f64, WireError> {
        Ok(f64::from_be_bytes(self.array()?))
    }

    /// Reads a 128-bit UUID.
    ///
    /// # Errors
    ///
    /// Fails at end of packet.
    pub fn uuid(&mut self) -> Result<[u8; 16], WireError> {
        self.array()
    }

    /// Reads a UTF-8 string of at most `max_chars` UTF-16 units (Minecraft's
    /// limit unit); the byte length is bounded to `4 * max_chars`.
    ///
    /// # Errors
    ///
    /// Fails on bad length, truncated data, or invalid UTF-8.
    pub fn string(&mut self, max_chars: usize) -> Result<&'a str, WireError> {
        let len = usize::try_from(self.var_i32()?).map_err(|_| WireError::BadLength)?;
        if len > max_chars.saturating_mul(4) {
            return Err(WireError::BadLength);
        }
        let s = std::str::from_utf8(self.take(len)?).map_err(|_| WireError::BadUtf8)?;
        if s.encode_utf16().count() > max_chars {
            return Err(WireError::BadLength);
        }
        Ok(s)
    }
}

/// Appends wire primitives to a byte buffer.
#[derive(Debug, Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    /// Creates an empty writer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Finishes and returns the bytes.
    #[must_use]
    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    /// Current length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Whether nothing has been written.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Writes a `VarInt`.
    pub fn var_i32(&mut self, v: i32) -> &mut Self {
        encode_var_i32(v, &mut self.buf);
        self
    }

    /// Writes a `VarInt` from a length.
    ///
    /// # Panics
    ///
    /// Panics if `v` does not fit in `i32`; callers only pass bounded lengths.
    pub fn var_len(&mut self, v: usize) -> &mut Self {
        self.var_i32(i32::try_from(v).expect("length fits i32"))
    }

    /// Writes raw bytes.
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(b);
        self
    }

    /// Writes one byte.
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    /// Writes a signed byte.
    pub fn i8(&mut self, v: i8) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a boolean.
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }

    /// Writes a big-endian `u16`.
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a big-endian `i16`.
    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a big-endian `u32`.
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a big-endian `i32`.
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a big-endian `i64`.
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a big-endian `f32`.
    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a big-endian `f64`.
    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// Writes a length-prefixed UTF-8 string.
    pub fn string(&mut self, s: &str) -> &mut Self {
        self.var_len(s.len()).bytes(s.as_bytes())
    }

    /// Writes a network-NBT text component `{text: "..."}` (1.20.2+ nameless root).
    ///
    /// NBT strings are *modified* UTF-8 with a `u16` length, so the text is
    /// re-encoded and truncated on a character boundary if it would not fit.
    pub fn text_component(&mut self, text: &str) -> &mut Self {
        let encoded = modified_utf8(text);
        let len = u16::try_from(encoded.len()).unwrap_or(u16::MAX); // already cut to fit
        // TAG_Compound, then TAG_String "text", then TAG_End.
        self.u8(10).u8(8).u16(4).bytes(b"text").u16(len).bytes(&encoded).u8(0)
    }

    /// Wraps the written body in a length-prefixed frame with packet `id`.
    #[must_use]
    pub fn frame(id: i32, body: &[u8]) -> Vec<u8> {
        let mut inner = Vec::with_capacity(body.len() + 5);
        encode_var_i32(id, &mut inner);
        inner.extend_from_slice(body);
        let mut out = Vec::with_capacity(inner.len() + 5);
        encode_var_i32(i32::try_from(inner.len()).unwrap_or(i32::MAX), &mut out);
        out.extend_from_slice(&inner);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_primitives() {
        let mut w = Writer::new();
        w.var_i32(-1).string("héllo").i64(-5).f64(1.5).bool(true).u16(25565);
        let bytes = w.into_inner();
        let mut r = Reader::new(&bytes);
        assert_eq!(r.var_i32().unwrap(), -1);
        assert_eq!(r.string(16).unwrap(), "héllo");
        assert_eq!(r.i64().unwrap(), -5);
        assert!((r.f64().unwrap() - 1.5).abs() < f64::EPSILON);
        assert!(r.bool().unwrap());
        assert_eq!(r.u16().unwrap(), 25565);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn rejects_oversized_string() {
        let mut w = Writer::new();
        w.string("abcdefghijklmnopqrstuvwxyz");
        let bytes = w.into_inner();
        assert_eq!(Reader::new(&bytes).string(16), Err(WireError::BadLength));
    }

    #[test]
    fn rejects_truncated_and_bad_bool() {
        assert_eq!(Reader::new(&[0, 0]).i32(), Err(WireError::Eof));
        assert_eq!(Reader::new(&[2]).bool(), Err(WireError::BadValue));
        let bytes = [3, 0xff, 0xff, 0xff];
        assert_eq!(Reader::new(&bytes).string(16), Err(WireError::BadUtf8));
        assert_eq!(Reader::new(&[0xff; 5]).var_i32(), Err(WireError::VarInt(VarIntError::TooLong)));
    }

    #[test]
    fn modified_utf8_matches_java() {
        assert_eq!(modified_utf8("a\0é"), [b'a', 0xc0, 0x80, 0xc3, 0xa9]);
        // U+1F600 is the surrogate pair D83D DE00, each written as 3 bytes.
        assert_eq!(modified_utf8("😀"), [0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]);
        // For BMP text without NUL it equals plain UTF-8.
        assert_eq!(modified_utf8("你好"), "你好".as_bytes());
    }

    #[test]
    fn modified_utf8_truncates_on_a_character_boundary() {
        let long = "你".repeat(30_000); // 90_000 bytes
        let out = modified_utf8(&long);
        assert!(u16::try_from(out.len()).is_ok());
        assert_eq!(out.len() % 3, 0);
    }

    #[test]
    fn frame_prefixes_length_and_id() {
        assert_eq!(Writer::frame(0x26, &[1, 2]), vec![3, 0x26, 1, 2]);
    }
}
