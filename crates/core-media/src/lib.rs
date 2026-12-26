//! Bounded MP4 metadata parsing and streaming CENC AES-CTR access.
//! All data sources and sinks are caller-provided; media is never persisted here.
#![forbid(unsafe_code)]

pub(crate) mod hevc;
pub mod mp4_cenc;
pub mod mp4_cenc_stream;
use aes::Aes128;
use aes::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};
use std::fmt::{self, Display, Formatter};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;

pub const AES_BLOCK_BYTES: usize = 16;
pub const DEFAULT_MAX_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_CENC_CHUNK_BYTES: usize = 1024 * 1024;
pub const DEFAULT_MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_MAX_BOX_COUNT: usize = 16 * 1024;
pub const DEFAULT_MAX_NESTING_DEPTH: usize = 16;

#[derive(Debug)]
pub enum MediaError {
    InvalidInput(&'static str),
    InvalidBox(&'static str),
    LimitExceeded(&'static str),
    OutOfBounds,
    CounterOverflow,
    Io(io::Error),
}
impl Display for MediaError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(s) => write!(f, "invalid media input: {s}"),
            Self::InvalidBox(s) => write!(f, "invalid MP4 box: {s}"),
            Self::LimitExceeded(s) => write!(f, "media resource limit exceeded: {s}"),
            Self::OutOfBounds => f.write_str("media byte range is out of bounds"),
            Self::CounterOverflow => f.write_str("AES-CTR counter overflow"),
            Self::Io(e) => write!(f, "media I/O error: {e}"),
        }
    }
}
impl std::error::Error for MediaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}
impl From<io::Error> for MediaError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MediaLimits {
    pub max_source_bytes: usize,
    pub max_box_count: usize,
    pub max_nesting_depth: usize,
}
impl Default for MediaLimits {
    fn default() -> Self {
        Self {
            max_source_bytes: DEFAULT_MAX_SOURCE_BYTES,
            max_box_count: DEFAULT_MAX_BOX_COUNT,
            max_nesting_depth: DEFAULT_MAX_NESTING_DEPTH,
        }
    }
}
/// Parsed box metadata; payload bytes remain in the input buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoxInfo {
    pub kind: [u8; 4],
    pub offset: usize,
    pub size: usize,
    pub header_size: usize,
    pub payload_range: Range<usize>,
    pub children: Vec<BoxInfo>,
}

/// Parses bounded MP4 box headers and recognized container boxes.
pub fn parse_box_tree(data: &[u8], limits: &MediaLimits) -> Result<Vec<BoxInfo>, MediaError> {
    if data.len() > limits.max_source_bytes {
        return Err(MediaError::LimitExceeded(
            "metadata exceeds max_source_bytes",
        ));
    }
    let mut count = 0usize;
    parse_level(data, 0, data.len(), 0, &mut count, limits)
}
fn parse_level(
    data: &[u8],
    start: usize,
    end: usize,
    depth: usize,
    count: &mut usize,
    limits: &MediaLimits,
) -> Result<Vec<BoxInfo>, MediaError> {
    if depth > limits.max_nesting_depth {
        return Err(MediaError::LimitExceeded("MP4 nesting depth"));
    }
    if start > end || end > data.len() {
        return Err(MediaError::InvalidBox("container outside input"));
    }
    let mut result = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let remaining = end - cursor;
        if remaining < 8 {
            return Err(MediaError::InvalidBox("short trailing box header"));
        }
        if *count >= limits.max_box_count {
            return Err(MediaError::LimitExceeded("MP4 box count"));
        }
        let size32 = u32::from_be_bytes(
            data[cursor..cursor + 4]
                .try_into()
                .map_err(|_| MediaError::InvalidBox("missing size"))?,
        );
        let kind = [
            data[cursor + 4],
            data[cursor + 5],
            data[cursor + 6],
            data[cursor + 7],
        ];
        let (size, mut header) = if size32 == 1 {
            if remaining < 16 {
                return Err(MediaError::InvalidBox("truncated extended-size header"));
            }
            let n = u64::from_be_bytes(
                data[cursor + 8..cursor + 16]
                    .try_into()
                    .map_err(|_| MediaError::InvalidBox("missing extended size"))?,
            );
            (
                usize::try_from(n)
                    .map_err(|_| MediaError::InvalidBox("extended size does not fit platform"))?,
                16usize,
            )
        } else if size32 == 0 {
            (remaining, 8usize)
        } else {
            (size32 as usize, 8usize)
        };
        if kind == *b"uuid" {
            header = header
                .checked_add(16)
                .ok_or(MediaError::InvalidBox("UUID header overflow"))?;
        }
        if size < header {
            return Err(MediaError::InvalidBox("box size smaller than header"));
        }
        if size > remaining {
            return Err(MediaError::InvalidBox("box exceeds parent bounds"));
        }
        let box_end = cursor
            .checked_add(size)
            .ok_or(MediaError::InvalidBox("box end overflow"))?;
        let payload_start = cursor
            .checked_add(header)
            .ok_or(MediaError::InvalidBox("payload offset overflow"))?;
        *count = (*count)
            .checked_add(1)
            .ok_or(MediaError::LimitExceeded("box count overflow"))?;
        let mut child_start = payload_start;
        if kind == *b"meta" {
            child_start = child_start
                .checked_add(4)
                .ok_or(MediaError::InvalidBox("meta header overflow"))?;
            if child_start > box_end {
                return Err(MediaError::InvalidBox("truncated meta full-box header"));
            }
        }
        let children = if is_container(kind) {
            let child_depth = depth
                .checked_add(1)
                .ok_or(MediaError::LimitExceeded("nesting depth overflow"))?;
            parse_level(data, child_start, box_end, child_depth, count, limits)?
        } else {
            Vec::new()
        };
        result.push(BoxInfo {
            kind,
            offset: cursor,
            size,
            header_size: header,
            payload_range: payload_start..box_end,
            children,
        });
        cursor = box_end;
    }
    Ok(result)
}
fn is_container(k: [u8; 4]) -> bool {
    k == *b"moov"
        || k == *b"trak"
        || k == *b"mdia"
        || k == *b"minf"
        || k == *b"stbl"
        || k == *b"edts"
        || k == *b"dinf"
        || k == *b"mvex"
        || k == *b"moof"
        || k == *b"traf"
        || k == *b"mfra"
        || k == *b"udta"
        || k == *b"ilst"
        || k == *b"meta"
        || k == *b"sinf"
        || k == *b"schi"
        || k == *b"tref"
}

/// AES-128 CTR transform. An 8-byte CENC IV is extended with a zeroed low 64-bit counter.
pub struct CencCipher {
    cipher: Aes128,
    initial_counter: [u8; AES_BLOCK_BYTES],
}
impl CencCipher {
    pub fn new(key: &[u8; AES_BLOCK_BYTES], iv: &[u8]) -> Result<Self, MediaError> {
        let initial_counter = normalize_iv(iv)?;
        let cipher = Aes128::new_from_slice(key)
            .map_err(|_| MediaError::InvalidInput("AES-128 key must be 16 bytes"))?;
        Ok(Self {
            cipher,
            initial_counter,
        })
    }
    /// Validates that an offset/length pair cannot exhaust the 128-bit CTR counter.
    /// Subsample decryptors call this for the whole encrypted byte stream before
    /// modifying any clear/encrypted region in the caller-owned sample buffer.
    pub fn validate_range(&self, offset: u64, len: u64) -> Result<(), MediaError> {
        validate_counter_range(self.initial_counter, offset, len)
    }

    /// Validates an IV range without expanding an AES-128 key schedule.
    pub fn validate_iv_range(iv: &[u8], offset: u64, len: u64) -> Result<(), MediaError> {
        let initial_counter = normalize_iv(iv)?;
        validate_counter_range(initial_counter, offset, len)
    }

    /// XORs the CTR keystream beginning at any sample-relative byte offset.
    pub fn apply_at(&self, offset: u64, bytes: &mut [u8]) -> Result<(), MediaError> {
        apply_ctr_blocks(&self.cipher, self.initial_counter, offset, bytes)
    }

    /// Applies AES-CTR with a caller-owned, pre-expanded AES-128 key schedule.
    /// The full counter range is validated before any byte is changed.
    pub fn apply_with_aes128(
        cipher: &Aes128,
        iv: &[u8],
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), MediaError> {
        let initial_counter = normalize_iv(iv)?;
        apply_ctr_blocks(cipher, initial_counter, offset, bytes)
    }

    /// Applies ISO/IEC 23001-7 `cenc` whole-sample AES-CTR semantics at a sample-relative offset.
    /// Pattern-encrypted schemes such as `cens` are deliberately not treated as `cenc`.
    pub fn apply_at_iso23001_7(&self, offset: u64, bytes: &mut [u8]) -> Result<(), MediaError> {
        self.apply_at(offset, bytes)
    }
}
fn validate_counter_range(
    initial_counter: [u8; AES_BLOCK_BYTES],
    offset: u64,
    len: u64,
) -> Result<(), MediaError> {
    if len == 0 {
        return Ok(());
    }
    let end = offset.checked_add(len).ok_or(MediaError::CounterOverflow)?;
    let last_offset = end.checked_sub(1).ok_or(MediaError::CounterOverflow)?;
    let initial = u128::from_be_bytes(initial_counter);
    initial
        .checked_add(u128::from(last_offset / AES_BLOCK_BYTES as u64))
        .ok_or(MediaError::CounterOverflow)?;
    initial
        .checked_add(u128::from(offset / AES_BLOCK_BYTES as u64))
        .ok_or(MediaError::CounterOverflow)?;
    Ok(())
}

fn apply_ctr_blocks(
    cipher: &Aes128,
    initial_counter: [u8; AES_BLOCK_BYTES],
    offset: u64,
    bytes: &mut [u8],
) -> Result<(), MediaError> {
    const BATCH_BLOCKS: usize = 8;
    const BATCH_BYTES: usize = AES_BLOCK_BYTES * BATCH_BLOCKS;

    if bytes.is_empty() {
        return Ok(());
    }
    let len = u64::try_from(bytes.len()).map_err(|_| MediaError::CounterOverflow)?;
    validate_counter_range(initial_counter, offset, len)?;

    let initial = u128::from_be_bytes(initial_counter);
    let mut counter = initial
        .checked_add(u128::from(offset / AES_BLOCK_BYTES as u64))
        .ok_or(MediaError::CounterOverflow)?;
    let mut stream_index = usize::try_from(offset % AES_BLOCK_BYTES as u64)
        .map_err(|_| MediaError::InvalidInput("invalid block offset"))?;
    let mut done = 0usize;

    if stream_index != 0 {
        let mut stream = GenericArray::clone_from_slice(&counter.to_be_bytes());
        cipher.encrypt_block(&mut stream);
        let n = (AES_BLOCK_BYTES - stream_index).min(bytes.len());
        for (dst, key_byte) in bytes[..n]
            .iter_mut()
            .zip(&stream[stream_index..stream_index + n])
        {
            *dst ^= *key_byte;
        }
        done = n;
        stream_index = 0;
        if done < bytes.len() {
            counter = counter.checked_add(1).ok_or(MediaError::CounterOverflow)?;
        }
    }

    while bytes.len() - done >= BATCH_BYTES {
        let mut blocks = [GenericArray::default(); BATCH_BLOCKS];
        for (index, block) in blocks.iter_mut().enumerate() {
            let block_counter = counter
                .checked_add(index as u128)
                .ok_or(MediaError::CounterOverflow)?;
            *block = GenericArray::from(block_counter.to_be_bytes());
        }
        cipher.encrypt_blocks(&mut blocks);
        for (index, block) in blocks.iter().enumerate() {
            let start = done + index * AES_BLOCK_BYTES;
            for (dst, key_byte) in bytes[start..start + AES_BLOCK_BYTES]
                .iter_mut()
                .zip(block.iter())
            {
                *dst ^= *key_byte;
            }
        }
        done += BATCH_BYTES;
        if done < bytes.len() {
            counter = counter
                .checked_add(BATCH_BLOCKS as u128)
                .ok_or(MediaError::CounterOverflow)?;
        }
    }

    while done < bytes.len() {
        let mut stream = GenericArray::clone_from_slice(&counter.to_be_bytes());
        cipher.encrypt_block(&mut stream);
        let n = (AES_BLOCK_BYTES - stream_index).min(bytes.len() - done);
        for (dst, key_byte) in bytes[done..done + n].iter_mut().zip(&stream[..n]) {
            *dst ^= *key_byte;
        }
        done += n;
        if done < bytes.len() {
            counter = counter.checked_add(1).ok_or(MediaError::CounterOverflow)?;
        }
    }
    Ok(())
}

fn normalize_iv(iv: &[u8]) -> Result<[u8; AES_BLOCK_BYTES], MediaError> {
    let mut value = [0u8; AES_BLOCK_BYTES];
    match iv.len() {
        8 => value[..8].copy_from_slice(iv),
        AES_BLOCK_BYTES => value.copy_from_slice(iv),
        _ => return Err(MediaError::InvalidInput("CENC IV must be 8 or 16 bytes")),
    }
    Ok(value)
}
fn validate_chunk(chunk: usize) -> Result<(), MediaError> {
    if chunk == 0 || chunk > MAX_CENC_CHUNK_BYTES {
        return Err(MediaError::InvalidInput(
            "chunk size outside 1..=MAX_CENC_CHUNK_BYTES",
        ));
    }
    Ok(())
}
fn validate_source<R: Seek>(source: &mut R, offset: u64, len: u64) -> Result<(), MediaError> {
    let end = offset.checked_add(len).ok_or(MediaError::OutOfBounds)?;
    if end > source.seek(SeekFrom::End(0))? {
        return Err(MediaError::OutOfBounds);
    }
    Ok(())
}

/// Parameters for one bounded, sample-relative AES-CTR range operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecryptRequest {
    /// Offset of the encrypted sample within the caller-owned source.
    pub source_offset: u64,
    /// Total encrypted sample length in bytes.
    pub sample_len: u64,
    /// Half-open byte range relative to the sample.
    pub range: Range<u64>,
    /// Maximum temporary working buffer in bytes.
    pub chunk_size: usize,
}

/// Decrypts an arbitrary sample-relative range in bounded chunks. No media file is created.
pub fn decrypt_range<R: Read + Seek, W: Write>(
    source: &mut R,
    sink: &mut W,
    key: &[u8; AES_BLOCK_BYTES],
    iv: &[u8],
    request: DecryptRequest,
) -> Result<u64, MediaError> {
    let DecryptRequest {
        source_offset,
        sample_len,
        range,
        chunk_size,
    } = request;
    validate_chunk(chunk_size)?;
    if range.start > range.end || range.end > sample_len {
        return Err(MediaError::OutOfBounds);
    }
    validate_source(source, source_offset, sample_len)?;
    let cipher = CencCipher::new(key, iv)?;
    let len = range.end - range.start;
    if len == 0 {
        return Ok(0);
    }
    source.seek(SeekFrom::Start(
        source_offset
            .checked_add(range.start)
            .ok_or(MediaError::OutOfBounds)?,
    ))?;
    let mut buffer = vec![0u8; len.min(chunk_size as u64) as usize];
    let mut done = 0u64;
    while done < len {
        let n = (len - done).min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..n])?;
        cipher.apply_at_iso23001_7(
            range
                .start
                .checked_add(done)
                .ok_or(MediaError::OutOfBounds)?,
            &mut buffer[..n],
        )?;
        sink.write_all(&buffer[..n])?;
        done = done.checked_add(n as u64).ok_or(MediaError::OutOfBounds)?;
    }
    Ok(done)
}

/// Seekable encrypted-sample view. Seeks use sample-relative offsets.
pub struct CencReader<R> {
    source: R,
    cipher: CencCipher,
    source_offset: u64,
    sample_len: u64,
    position: u64,
    source_position: Option<u64>,
    chunk_size: usize,
}
impl<R: Read + Seek> CencReader<R> {
    pub fn new(
        mut source: R,
        key: &[u8; AES_BLOCK_BYTES],
        iv: &[u8],
        source_offset: u64,
        sample_len: u64,
        chunk_size: usize,
    ) -> Result<Self, MediaError> {
        validate_chunk(chunk_size)?;
        validate_source(&mut source, source_offset, sample_len)?;
        source.seek(SeekFrom::Start(source_offset))?;
        Ok(Self {
            source,
            cipher: CencCipher::new(key, iv)?,
            source_offset,
            sample_len,
            position: 0,
            source_position: Some(source_offset),
            chunk_size,
        })
    }
    pub fn len(&self) -> u64 {
        self.sample_len
    }
    pub fn is_empty(&self) -> bool {
        self.sample_len == 0
    }
    pub fn position(&self) -> u64 {
        self.position
    }
}
impl<R: Read + Seek> Read for CencReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.position >= self.sample_len {
            return Ok(0);
        }
        let remaining = self.sample_len - self.position;
        let count = out
            .len()
            .min(remaining.min(self.chunk_size as u64) as usize);
        let at = self
            .source_offset
            .checked_add(self.position)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source offset overflow"))?;
        if self.source_position != Some(at) {
            self.source_position = None;
            self.source.seek(SeekFrom::Start(at))?;
        }
        self.source_position = None;
        let n = self.source.read(&mut out[..count])?;
        if n == 0 {
            return Ok(0);
        }
        self.cipher
            .apply_at_iso23001_7(self.position, &mut out[..n])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        self.source_position = at.checked_add(n as u64);
        self.position = self
            .position
            .checked_add(n as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sample offset overflow"))?;
        Ok(n)
    }
}
impl<R: Read + Seek> Seek for CencReader<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let next = match from {
            SeekFrom::Start(n) => i128::from(n),
            SeekFrom::Current(n) => i128::from(self.position) + i128::from(n),
            SeekFrom::End(n) => i128::from(self.sample_len) + i128::from(n),
        };
        if next < 0 || next > i128::from(self.sample_len) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek outside encrypted sample",
            ));
        }
        self.position = next as u64;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AES_BLOCK_BYTES, Aes128, CencCipher, CencReader, DecryptRequest, MediaError, MediaLimits,
        decrypt_range, parse_box_tree,
    };
    use aes::cipher::KeyInit;
    use std::error::Error;
    use std::io::{self, Cursor, Read, Seek, SeekFrom};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    const KEY: [u8; 16] = [
        0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xa9, 0xba, 0xcb, 0xdc, 0xed, 0xfe,
        0x0f,
    ];
    const IV: [u8; 16] = [
        0x0f, 0x0e, 0x0d, 0x0c, 0x0b, 0x0a, 0x09, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01,
        0x00,
    ];
    const PLAINTEXT: &[u8] = b"BXG synthetic M5 media payload; no real title, account, or content. Random seek and Byte Range must stay byte-exact across AES-CTR blocks! End.";
    #[test]
    fn ctr_batched_transform_roundtrips_unaligned_multi_block_ranges()
    -> Result<(), Box<dyn std::error::Error>> {
        let cipher = CencCipher::new(&KEY, &IV)?;
        let original = (0..517)
            .map(|index| (index * 37 % 256) as u8)
            .collect::<Vec<_>>();
        let mut transformed = original.clone();

        cipher.apply_at(3, &mut transformed[3..])?;
        assert_ne!(transformed, original);
        cipher.apply_at(3, &mut transformed[3..])?;
        assert_eq!(transformed, original);

        let preexpanded = Aes128::new_from_slice(&KEY)
            .map_err(|_| std::io::Error::other("valid AES-128 key was rejected"))?;
        let mut direct = original[3..].to_vec();
        CencCipher::apply_with_aes128(&preexpanded, &IV, 3, &mut direct)?;
        let mut via_cipher = original[3..].to_vec();
        cipher.apply_at(3, &mut via_cipher)?;
        assert_eq!(direct, via_cipher);
        Ok(())
    }

    #[test]
    fn ctr_counter_overflow_is_rejected_before_buffer_mutation()
    -> Result<(), Box<dyn std::error::Error>> {
        let cipher = CencCipher::new(&KEY, &[0xff; AES_BLOCK_BYTES])?;
        let mut bytes = [0x5a; AES_BLOCK_BYTES + 1];
        let original = bytes;
        assert!(matches!(
            cipher.apply_at(0, &mut bytes),
            Err(MediaError::CounterOverflow)
        ));
        assert_eq!(bytes, original);
        Ok(())
    }

    const CIPHER_HEX: &str = "9b2863ac22f5952cc852b8af1b307a1c583af7de70f45658b08a9a2bec655f5321739bfd6999291e4dbea7095ad430350d96f02543ae71154e172e0b830abae121413d295e9a9fc07886a6279d14770e258c950592016f56f0a7f3ec1de651aa5a486f0e19be75c300fcd77554acd24fa8f1ed07efb74a9b6a4d14c41565ea81bde136d727c7396899181ff9ad7757";
    const BOX_HEX: &str = "000000106674797069736f6d00000000000000306d6f6f760000000c6d766864000000000000001c7472616b000000146d6469610000000c68646c7200000000";
    fn unhex(s: &str) -> Result<Vec<u8>, Box<dyn Error>> {
        if s.len() % 2 != 0 {
            return Err("odd hex length".into());
        }
        s.as_bytes()
            .chunks_exact(2)
            .map(|p| {
                let h = (p[0] as char)
                    .to_digit(16)
                    .ok_or_else(|| std::io::Error::other("bad hex"))?;
                let l = (p[1] as char)
                    .to_digit(16)
                    .ok_or_else(|| std::io::Error::other("bad hex"))?;
                Ok(((h << 4) | l) as u8)
            })
            .collect()
    }
    fn source(cipher: &[u8]) -> Vec<u8> {
        let mut v = vec![
            0x03, 0x0a, 0x11, 0x18, 0x1f, 0x26, 0x2d, 0x34, 0x3b, 0x42, 0x49,
        ];
        v.extend_from_slice(cipher);
        v.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 0xca, 0xfe, 0xba, 0xbe]);
        v
    }
    #[test]
    fn independent_ciphertext_matches_non_aligned_ranges() -> Result<(), Box<dyn Error>> {
        let c = unhex(CIPHER_HEX)?;
        assert_eq!(c.len(), PLAINTEXT.len());
        let src = source(&c);
        for (a, b) in [
            (0u64, 1u64),
            (1, 15),
            (15, 17),
            (16, 48),
            (31, PLAINTEXT.len() as u64),
            (7, 51),
        ] {
            let mut r = Cursor::new(src.clone());
            let mut out = Vec::new();
            let count = decrypt_range(
                &mut r,
                &mut out,
                &KEY,
                &IV,
                DecryptRequest {
                    source_offset: 11,
                    sample_len: PLAINTEXT.len() as u64,
                    range: a..b,
                    chunk_size: 17,
                },
            )?;
            assert_eq!(count, b - a);
            assert_eq!(out, PLAINTEXT[a as usize..b as usize]);
        }
        Ok(())
    }
    #[test]
    fn seekable_reader_supports_random_access() -> Result<(), Box<dyn Error>> {
        let c = unhex(CIPHER_HEX)?;
        let mut r = CencReader::new(
            Cursor::new(source(&c)),
            &KEY,
            &IV,
            11,
            PLAINTEXT.len() as u64,
            19,
        )?;
        let mut all = Vec::new();
        r.read_to_end(&mut all)?;
        assert_eq!(all, PLAINTEXT);
        for a in [0u64, 15, 16, 64, 119] {
            r.seek(SeekFrom::Start(a))?;
            let b = (a + 13).min(PLAINTEXT.len() as u64);
            let mut v = vec![0; (b - a) as usize];
            r.read_exact(&mut v)?;
            assert_eq!(v, PLAINTEXT[a as usize..b as usize]);
        }
        assert!(r.seek(SeekFrom::End(1)).is_err());
        Ok(())
    }

    struct CountingCursor {
        inner: Cursor<Vec<u8>>,
        seeks: Arc<AtomicUsize>,
    }

    impl Read for CountingCursor {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            self.inner.read(output)
        }
    }

    impl Seek for CountingCursor {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            self.seeks.fetch_add(1, Ordering::SeqCst);
            self.inner.seek(from)
        }
    }

    #[test]
    fn sequential_cenc_reader_reads_do_not_seek_each_chunk() -> Result<(), Box<dyn Error>> {
        let ciphertext = unhex(CIPHER_HEX)?;
        let seeks = Arc::new(AtomicUsize::new(0));
        let source = CountingCursor {
            inner: Cursor::new(source(&ciphertext)),
            seeks: Arc::clone(&seeks),
        };
        let mut reader = CencReader::new(source, &KEY, &IV, 11, PLAINTEXT.len() as u64, 19)?;
        assert_eq!(seeks.load(Ordering::SeqCst), 2);
        let mut plaintext = Vec::new();
        reader.read_to_end(&mut plaintext)?;
        assert_eq!(plaintext, PLAINTEXT);
        assert_eq!(seeks.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[test]
    fn parses_nested_boxes_and_rejects_invalid_sizes() -> Result<(), Box<dyn Error>> {
        let bytes = unhex(BOX_HEX)?;
        let b = parse_box_tree(&bytes, &MediaLimits::default())?;
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].kind, *b"ftyp");
        assert_eq!(b[1].kind, *b"moov");
        assert_eq!(b[1].children[0].kind, *b"mvhd");
        let t = &b[1].children[1];
        assert_eq!(t.kind, *b"trak");
        assert_eq!(t.children[0].kind, *b"mdia");
        assert_eq!(t.children[0].children[0].kind, *b"hdlr");
        assert_eq!(t.children[0].children[0].offset, 52);
        assert!(matches!(
            parse_box_tree(&unhex("000000046d646961")?, &MediaLimits::default()),
            Err(MediaError::InvalidBox(_))
        ));
        assert!(matches!(
            parse_box_tree(
                &unhex("000000016d6469610000000000000007")?,
                &MediaLimits::default()
            ),
            Err(MediaError::InvalidBox(_))
        ));
        let shallow = MediaLimits {
            max_nesting_depth: 1,
            ..MediaLimits::default()
        };
        assert!(matches!(
            parse_box_tree(&bytes, &shallow),
            Err(MediaError::LimitExceeded(_))
        ));
        let empty = MediaLimits {
            max_box_count: 0,
            ..MediaLimits::default()
        };
        assert!(matches!(
            parse_box_tree(&bytes, &empty),
            Err(MediaError::LimitExceeded(_))
        ));
        Ok(())
    }
    #[test]
    fn range_iv_and_chunk_bounds_are_enforced() -> Result<(), Box<dyn Error>> {
        let c = unhex(CIPHER_HEX)?;
        let mut r = Cursor::new(source(&c));
        let mut out = Vec::new();
        assert!(matches!(
            decrypt_range(
                &mut r,
                &mut out,
                &KEY,
                &IV,
                DecryptRequest {
                    source_offset: 11,
                    sample_len: PLAINTEXT.len() as u64,
                    range: 0..(PLAINTEXT.len() as u64 + 1),
                    chunk_size: 16,
                }
            ),
            Err(MediaError::OutOfBounds)
        ));
        assert!(matches!(
            CencCipher::new(&KEY, &[0u8; 7]),
            Err(MediaError::InvalidInput(_))
        ));
        assert!(matches!(
            decrypt_range(
                &mut r,
                &mut out,
                &KEY,
                &IV,
                DecryptRequest {
                    source_offset: 11,
                    sample_len: PLAINTEXT.len() as u64,
                    range: 0..16,
                    chunk_size: 0,
                }
            ),
            Err(MediaError::InvalidInput(_))
        ));
        assert!(matches!(
            decrypt_range(
                &mut r,
                &mut out,
                &KEY,
                &IV,
                DecryptRequest {
                    source_offset: 11,
                    sample_len: PLAINTEXT.len() as u64,
                    range: 0..16,
                    chunk_size: super::MAX_CENC_CHUNK_BYTES + 1,
                }
            ),
            Err(MediaError::InvalidInput(_))
        ));
        assert!(matches!(
            CencReader::new(Cursor::new(vec![0u8; 20]), &KEY, &IV, 10, 20, 16),
            Err(MediaError::OutOfBounds)
        ));
        Ok(())
    }

    #[test]
    fn ctr_counter_and_offset_overflow_are_rejected_before_mutation() -> Result<(), Box<dyn Error>>
    {
        let exhausted = CencCipher::new(&KEY, &[0xff; 16])?;

        let mut seventeen = vec![0x5a; 17];
        let original = seventeen.clone();
        assert!(matches!(
            exhausted.apply_at(0, &mut seventeen),
            Err(MediaError::CounterOverflow)
        ));
        assert_eq!(
            seventeen, original,
            "counter exhaustion must be detected before XOR"
        );

        // The final byte of the final counter block is valid; no unused next counter is needed.
        let mut final_byte = [0xa5];
        exhausted.apply_at(15, &mut final_byte)?;

        let mut crosses_counter = [0x33, 0x44];
        let original_crosses = crosses_counter;
        assert!(matches!(
            exhausted.apply_at(15, &mut crosses_counter),
            Err(MediaError::CounterOverflow)
        ));
        assert_eq!(crosses_counter, original_crosses);

        let regular = CencCipher::new(&KEY, &IV)?;
        let mut unrepresentable_range = [0x11, 0x22];
        let original_range = unrepresentable_range;
        assert!(matches!(
            regular.apply_at(u64::MAX - 1, &mut unrepresentable_range),
            Err(MediaError::CounterOverflow)
        ));
        assert_eq!(unrepresentable_range, original_range);
        Ok(())
    }

    #[test]
    fn parser_covers_extended_zero_uuid_meta_and_source_bounds() -> Result<(), Box<dyn Error>> {
        let extended = unhex("00000001667265650000000000000014aabbccdd")?;
        let parsed = parse_box_tree(&extended, &MediaLimits::default())?;
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, *b"free");
        assert_eq!(parsed[0].offset, 0);
        assert_eq!(parsed[0].size, 20);
        assert_eq!(parsed[0].header_size, 16);
        assert_eq!(parsed[0].payload_range, 16..20);
        assert!(parsed[0].children.is_empty());

        let size_zero = unhex("000000006672656501020304")?;
        let parsed = parse_box_tree(&size_zero, &MediaLimits::default())?;
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, *b"free");
        assert_eq!(parsed[0].size, 12);
        assert_eq!(parsed[0].header_size, 8);
        assert_eq!(parsed[0].payload_range, 8..12);

        let uuid = unhex("0000001975756964000102030405060708090a0b0c0d0e0faa")?;
        let parsed = parse_box_tree(&uuid, &MediaLimits::default())?;
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, *b"uuid");
        assert_eq!(parsed[0].size, 25);
        assert_eq!(parsed[0].header_size, 24);
        assert_eq!(parsed[0].payload_range, 24..25);

        let extended_uuid =
            unhex("00000001757569640000000000000021000102030405060708090a0b0c0d0e0faa")?;
        let parsed = parse_box_tree(&extended_uuid, &MediaLimits::default())?;
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, *b"uuid");
        assert_eq!(parsed[0].size, 33);
        assert_eq!(parsed[0].header_size, 32);
        assert_eq!(parsed[0].payload_range, 32..33);

        let meta = unhex("000000186d657461000000000000000c6672656501020304")?;
        let parsed = parse_box_tree(&meta, &MediaLimits::default())?;
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, *b"meta");
        assert_eq!(parsed[0].size, 24);
        assert_eq!(parsed[0].header_size, 8);
        assert_eq!(parsed[0].payload_range, 8..24);
        assert_eq!(parsed[0].children.len(), 1);
        assert_eq!(parsed[0].children[0].kind, *b"free");
        assert_eq!(parsed[0].children[0].offset, 12);
        assert_eq!(parsed[0].children[0].size, 12);
        assert_eq!(parsed[0].children[0].payload_range, 20..24);

        let capped = MediaLimits {
            max_source_bytes: extended.len() - 1,
            ..MediaLimits::default()
        };
        assert!(matches!(
            parse_box_tree(&extended, &capped),
            Err(MediaError::LimitExceeded(_))
        ));

        let parent_overrun = unhex("000000106d6f6f760000000c66726565")?;
        assert!(matches!(
            parse_box_tree(&parent_overrun, &MediaLimits::default()),
            Err(MediaError::InvalidBox(_))
        ));
        Ok(())
    }

    #[test]
    fn decrypt_rejects_source_end_overflow_without_writing() -> Result<(), Box<dyn Error>> {
        let mut source = Cursor::new(vec![0u8; 4]);
        let mut output = Vec::new();
        assert!(matches!(
            decrypt_range(
                &mut source,
                &mut output,
                &KEY,
                &IV,
                DecryptRequest {
                    source_offset: u64::MAX - 1,
                    sample_len: 2,
                    range: 0..1,
                    chunk_size: 16,
                }
            ),
            Err(MediaError::OutOfBounds)
        ));
        assert!(output.is_empty());
        assert!(matches!(
            CencReader::new(Cursor::new(vec![0u8; 4]), &KEY, &IV, u64::MAX - 1, 2, 16),
            Err(MediaError::OutOfBounds)
        ));
        Ok(())
    }
}
