//! Bounded-memory admission check for untrusted XZ input.
//!
//! `lzma_rust2::XzReader` allocates each block's header-declared LZMA2 dictionary (up to
//! 4 GiB) before any output limit applies, and the crate offers no memory limit. This module
//! walks every stream and block header the decoder will read, in the same forward order, and
//! rejects the input before a reader is constructed when any dictionary exceeds the cap.

/// Largest accepted LZMA2 dictionary; `xz -9e` uses 64 MiB.
pub const MAX_XZ_DICTIONARY_BYTES: u64 = 64 * 1024 * 1024;

/// XZ stream header and footer length.
const STREAM_HEADER_BYTES: usize = 12;

/// XZ stream header magic.
const STREAM_MAGIC: [u8; 6] = [0xFD, b'7', b'z', b'X', b'Z', 0x00];

/// XZ stream footer magic.
const FOOTER_MAGIC: [u8; 2] = *b"YZ";

/// LZMA2 filter identifier.
const LZMA2_FILTER_ID: u64 = 0x21;

/// Check-field length by check id, from the XZ format specification.
const CHECK_SIZES: [usize; 16] = [0, 4, 4, 4, 8, 8, 8, 16, 16, 16, 32, 32, 32, 64, 64, 64];

/// What: Why untrusted XZ input was refused before decoding.
///
/// Inputs: Produced by [`checked_xz_reader`].
///
/// Output: Mapped by callers to an `Incomplete` (resource bound) or `Failed` (malformed) reason.
///
/// Details:
/// - Unparseable headers fail closed; the decoder is never given a chance to allocate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XzGuardError {
    /// A block declared an LZMA2 dictionary larger than [`MAX_XZ_DICTIONARY_BYTES`].
    DictionaryTooLarge {
        /// Declared dictionary bytes.
        declared: u64,
    },
    /// The stream or block structure could not be parsed.
    Malformed(String),
}

impl std::fmt::Display for XzGuardError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DictionaryTooLarge { declared } => write!(
                formatter,
                "XZ block declares a {declared}-byte LZMA2 dictionary, above the \
                 {MAX_XZ_DICTIONARY_BYTES}-byte memory limit"
            ),
            Self::Malformed(reason) => write!(formatter, "invalid XZ stream: {reason}"),
        }
    }
}

impl std::error::Error for XzGuardError {}

/// What: Construct an XZ reader only after every block's dictionary passed the memory cap.
///
/// Inputs:
/// - `bytes`: Complete untrusted XZ input, possibly several concatenated streams.
///
/// Output:
/// - A multi-stream `XzReader` over `bytes`.
///
/// Details:
/// - The walk follows LZMA2 chunk headers rather than declared block sizes or the index, so it
///   visits exactly the block headers the decoder reads, even when an index lies.
///
/// # Errors
/// - [`XzGuardError::DictionaryTooLarge`] for an oversized dictionary, otherwise
///   [`XzGuardError::Malformed`] when the structure cannot be walked.
pub fn checked_xz_reader(bytes: &[u8]) -> Result<lzma_rust2::XzReader<&[u8]>, XzGuardError> {
    check_streams(bytes)?;
    Ok(lzma_rust2::XzReader::new(bytes, true))
}

/// Build a malformed-structure error.
fn malformed(reason: &str) -> XzGuardError {
    XzGuardError::Malformed(reason.to_string())
}

/// Bounds-checked forward cursor over the input.
struct Cursor<'a> {
    /// Complete input.
    bytes: &'a [u8],
    /// Next unread offset.
    position: usize,
}

impl Cursor<'_> {
    /// Read one byte.
    fn byte(&mut self) -> Result<u8, XzGuardError> {
        let value = *self
            .bytes
            .get(self.position)
            .ok_or_else(|| malformed("truncated input"))?;
        self.position += 1;
        Ok(value)
    }

    /// Skip `count` bytes, refusing to run past the end.
    fn skip(&mut self, count: usize) -> Result<(), XzGuardError> {
        let next = self
            .position
            .checked_add(count)
            .filter(|next| *next <= self.bytes.len())
            .ok_or_else(|| malformed("truncated input"))?;
        self.position = next;
        Ok(())
    }

    /// Read one big-endian 16-bit value.
    fn u16_be(&mut self) -> Result<usize, XzGuardError> {
        let high = usize::from(self.byte()?);
        let low = usize::from(self.byte()?);
        Ok((high << 8) | low)
    }

    /// Read one XZ variable-length integer (at most nine bytes).
    fn vli(&mut self) -> Result<u64, XzGuardError> {
        let mut value = 0u64;
        for index in 0..9 {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7F) << (7 * index);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(malformed("variable-length integer is too long"))
    }

    /// Skip zero padding up to the next multiple of four from `start`.
    fn skip_padding(&mut self, start: usize) -> Result<(), XzGuardError> {
        while !(self.position - start).is_multiple_of(4) {
            if self.byte()? != 0 {
                return Err(malformed("non-zero padding"));
            }
        }
        Ok(())
    }
}

/// Walk every concatenated stream, including the zero stream padding between them.
fn check_streams(bytes: &[u8]) -> Result<(), XzGuardError> {
    let mut cursor = Cursor { bytes, position: 0 };
    loop {
        check_one_stream(&mut cursor)?;
        while cursor.bytes.len() - cursor.position >= 4
            && cursor.bytes[cursor.position..cursor.position + 4] == [0, 0, 0, 0]
        {
            cursor.position += 4;
        }
        if cursor.position == cursor.bytes.len() {
            return Ok(());
        }
    }
}

/// Walk one stream: header, blocks, index, and footer.
fn check_one_stream(cursor: &mut Cursor<'_>) -> Result<(), XzGuardError> {
    let header_start = cursor.position;
    cursor.skip(STREAM_HEADER_BYTES)?;
    let header = &cursor.bytes[header_start..cursor.position];
    if header[..6] != STREAM_MAGIC || header[6] != 0 || header[7] & 0xF0 != 0 {
        return Err(malformed("missing or unsupported stream header"));
    }
    let check_size = CHECK_SIZES[usize::from(header[7] & 0x0F)];
    loop {
        let block_start = cursor.position;
        let size_byte = cursor.byte()?;
        if size_byte == 0 {
            skip_index(cursor, block_start)?;
            break;
        }
        check_block_header(cursor, block_start, size_byte)?;
        skip_lzma2_chunks(cursor)?;
        cursor.skip_padding(block_start)?;
        cursor.skip(check_size)?;
    }
    let footer_start = cursor.position;
    cursor.skip(STREAM_HEADER_BYTES)?;
    if cursor.bytes[footer_start + 10..footer_start + 12] != FOOTER_MAGIC {
        return Err(malformed("missing stream footer"));
    }
    Ok(())
}

/// Parse one block header and enforce the dictionary cap on its LZMA2 filter.
fn check_block_header(
    cursor: &mut Cursor<'_>,
    block_start: usize,
    size_byte: u8,
) -> Result<(), XzGuardError> {
    let header_end = block_start + (usize::from(size_byte) + 1) * 4;
    if header_end > cursor.bytes.len() {
        return Err(malformed("truncated block header"));
    }
    let flags = cursor.byte()?;
    if flags & 0x3C != 0 {
        return Err(malformed("reserved block flags are set"));
    }
    if flags & 0x40 != 0 {
        cursor.vli()?;
    }
    if flags & 0x80 != 0 {
        cursor.vli()?;
    }
    let filters = usize::from(flags & 0x03) + 1;
    let mut last_is_lzma2 = false;
    for _ in 0..filters {
        let id = cursor.vli()?;
        let properties = usize::try_from(cursor.vli()?)
            .map_err(|_| malformed("filter properties are too large"))?;
        last_is_lzma2 = id == LZMA2_FILTER_ID;
        if last_is_lzma2 {
            if properties != 1 {
                return Err(malformed("LZMA2 filter properties must be one byte"));
            }
            check_dictionary(cursor.byte()?)?;
        } else {
            cursor.skip(properties)?;
        }
    }
    // The header's CRC32 occupies the last four bytes; padding must end before it.
    if !last_is_lzma2 || cursor.position > header_end - 4 {
        return Err(malformed(
            "unsupported filter chain or oversized block header",
        ));
    }
    cursor.position = header_end;
    Ok(())
}

/// Decode one LZMA2 dictionary-size property and enforce the cap.
fn check_dictionary(property: u8) -> Result<(), XzGuardError> {
    let declared = match property {
        0..=39 => u64::from(2 | (property & 1)) << (property / 2 + 11),
        40 => u64::from(u32::MAX),
        _ => return Err(malformed("invalid LZMA2 dictionary size")),
    };
    if declared > MAX_XZ_DICTIONARY_BYTES {
        return Err(XzGuardError::DictionaryTooLarge { declared });
    }
    Ok(())
}

/// Skip one block's LZMA2 chunk sequence up to and including its end marker.
fn skip_lzma2_chunks(cursor: &mut Cursor<'_>) -> Result<(), XzGuardError> {
    loop {
        let control = cursor.byte()?;
        match control {
            0x00 => return Ok(()),
            0x01 | 0x02 => {
                let size = cursor.u16_be()? + 1;
                cursor.skip(size)?;
            }
            0x80..=0xFF => {
                cursor.skip(2)?;
                let packed = cursor.u16_be()? + 1;
                if control >= 0xC0 {
                    cursor.skip(1)?;
                }
                cursor.skip(packed)?;
            }
            _ => return Err(malformed("invalid LZMA2 chunk control byte")),
        }
    }
}

/// Skip one stream index after its zero indicator byte.
fn skip_index(cursor: &mut Cursor<'_>, index_start: usize) -> Result<(), XzGuardError> {
    let records = cursor.vli()?;
    for _ in 0..records {
        cursor.vli()?;
        cursor.vli()?;
    }
    cursor.skip_padding(index_start)?;
    cursor.skip(4)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{MAX_XZ_DICTIONARY_BYTES, XzGuardError, checked_xz_reader};
    use std::io::{Read as _, Write as _};

    /// Compress bytes with the test-only encoder.
    pub fn xz(bytes: &[u8]) -> Vec<u8> {
        let mut encoder =
            lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::default()).expect("enc");
        encoder.write_all(bytes).expect("input");
        encoder.finish().expect("output")
    }

    /// Plain CRC-32 (IEEE) used to keep a patched block header valid for the real decoder.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// Rewrite the first block's LZMA2 dictionary property and recompute its header CRC.
    pub fn with_dictionary_property(mut data: Vec<u8>, property: u8) -> Vec<u8> {
        let header_start = 12;
        let header_len = (usize::from(data[header_start]) + 1) * 4;
        let header = &mut data[header_start..header_start + header_len];
        let lzma2 = header
            .windows(2)
            .position(|pair| pair == [0x21, 0x01])
            .expect("LZMA2 filter flags");
        header[lzma2 + 2] = property;
        let crc = crc32(&header[..header_len - 4]).to_le_bytes();
        header[header_len - 4..].copy_from_slice(&crc);
        data
    }

    /// What: A normal XZ input, including two concatenated streams, is admitted and decodes.
    ///
    /// Inputs:
    /// - Default-preset encoder output, alone and concatenated with stream padding.
    ///
    /// Output:
    /// - The original bytes.
    #[test]
    fn normal_xz_streams_are_admitted() {
        let mut data = xz(b"hello ");
        data.extend_from_slice(&[0, 0, 0, 0]);
        data.extend_from_slice(&xz(b"world"));
        let mut decoded = Vec::new();
        checked_xz_reader(&data)
            .expect("admitted")
            .read_to_end(&mut decoded)
            .expect("decodes");
        assert_eq!(decoded, b"hello world");
    }

    /// What: A header-declared 4 GiB dictionary is refused before a reader exists.
    ///
    /// Inputs:
    /// - Valid XZ whose block header was patched to the maximum dictionary property.
    ///
    /// Output:
    /// - `DictionaryTooLarge`; a 64 MiB dictionary stays admitted.
    #[test]
    fn oversized_dictionary_is_refused() {
        let huge = with_dictionary_property(xz(b"payload"), 40);
        assert_eq!(
            checked_xz_reader(&huge).err(),
            Some(XzGuardError::DictionaryTooLarge {
                declared: u64::from(u32::MAX)
            })
        );
        let at_cap = with_dictionary_property(xz(b"payload"), 28);
        assert!(checked_xz_reader(&at_cap).is_ok());
        assert_eq!(MAX_XZ_DICTIONARY_BYTES, 64 * 1024 * 1024);
    }

    /// What: Structurally broken input fails closed.
    ///
    /// Inputs:
    /// - Empty input, a truncated stream, and trailing garbage after a valid stream.
    ///
    /// Output:
    /// - `Malformed` for each.
    #[test]
    fn malformed_input_fails_closed() {
        let valid = xz(b"payload");
        let mut trailing = valid.clone();
        trailing.extend_from_slice(b"junk");
        for input in [Vec::new(), valid[..valid.len() - 3].to_vec(), trailing] {
            assert!(matches!(
                checked_xz_reader(&input),
                Err(XzGuardError::Malformed(_))
            ));
        }
    }
}
