//! Bounded parsing of ISO BMFF CENC protection metadata.
//!
//! This module intentionally accepts only the whole-sample AES-CTR "cenc"
//! scheme. Pattern-encrypted "cens"/"cbcs" inputs are rejected rather than
//! being accidentally decrypted as ordinary CTR streams.

use crate::{BoxInfo, CencCipher, MediaError, MediaLimits, parse_box_tree};
use std::ops::Range;

pub const MAX_CENC_SAMPLES: usize = 1_000_000;
pub const MAX_CENC_SUBSAMPLES_PER_SAMPLE: usize = 65_536;
pub const MAX_CENC_AUX_OFFSETS: usize = 4_096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CencProtectionInfo {
    pub original_format: [u8; 4],
    pub scheme_type: [u8; 4],
    pub scheme_version: u32,
    pub is_protected: bool,
    pub default_iv_size: u8,
    pub default_kid: [u8; 16],
    pub crypt_byte_block: u8,
    pub skip_byte_block: u8,
    pub constant_iv: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubsampleEncryption {
    pub clear_bytes: u16,
    pub encrypted_bytes: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SampleEncryptionEntry {
    pub iv: Vec<u8>,
    pub subsamples: Vec<SubsampleEncryption>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuxiliaryInfoSizes {
    pub default_sample_info_size: u8,
    pub sample_count: u32,
    /// Empty when a non-zero default size applies to every sample.
    pub sample_info_sizes: Vec<u8>,
}

impl AuxiliaryInfoSizes {
    pub fn size_for_sample(&self, index: usize) -> Option<u8> {
        if index >= self.sample_count as usize {
            return None;
        }
        if self.default_sample_info_size != 0 {
            Some(self.default_sample_info_size)
        } else {
            self.sample_info_sizes.get(index).copied()
        }
    }
}

/// Parses a complete sinf box and validates that schm explicitly selects cenc.
pub fn parse_sinf(bytes: &[u8], limits: &MediaLimits) -> Result<CencProtectionInfo, MediaError> {
    let tree = parse_box_tree(bytes, limits)?;
    if tree.len() != 1 || tree[0].kind != *b"sinf" {
        return Err(MediaError::InvalidBox("expected one sinf box"));
    }
    let frma = find_box(&tree, *b"frma").ok_or(MediaError::InvalidBox("missing frma box"))?;
    let frma_payload = payload(bytes, frma)?;
    if frma_payload.len() != 4 {
        return Err(MediaError::InvalidBox("invalid frma payload"));
    }
    let mut original_format = [0u8; 4];
    original_format.copy_from_slice(frma_payload);
    let schm = find_box(&tree, *b"schm").ok_or(MediaError::InvalidBox("missing schm box"))?;
    let schm_payload = payload(bytes, schm)?;
    if schm_payload.len() < 12 || schm_payload[0] != 0 {
        return Err(MediaError::InvalidBox("invalid schm full-box header"));
    }
    let schm_flags = read_u24(&schm_payload[1..4])?;
    if schm_flags & !1 != 0
        || (schm_flags & 1 == 0 && schm_payload.len() != 12)
        || (schm_flags & 1 != 0
            && (schm_payload.len() <= 12
                || schm_payload.last() != Some(&0)
                || schm_payload[12..schm_payload.len() - 1].contains(&0)))
    {
        return Err(MediaError::InvalidBox("invalid schm full-box header"));
    }
    let mut scheme_type = [0u8; 4];
    scheme_type.copy_from_slice(&schm_payload[4..8]);
    if scheme_type != *b"cenc" {
        return Err(MediaError::InvalidBox(
            "only cenc AES-CTR scheme is supported",
        ));
    }
    let scheme_version = read_u32(&schm_payload[8..12])?;

    // FullBox('tenc'): offsets include both reserved/pattern bytes. The
    // protected flag, IV size, KID and optional constant IV start at 6, 7, 8, 24.
    let tenc = find_box(&tree, *b"tenc").ok_or(MediaError::InvalidBox("missing tenc box"))?;
    let tenc_payload = payload(bytes, tenc)?;
    if tenc_payload.len() < 24 || tenc_payload[0] > 1 || read_u24(&tenc_payload[1..4])? != 0 {
        return Err(MediaError::InvalidBox("invalid tenc full-box header"));
    }
    if tenc_payload[4] != 0 {
        return Err(MediaError::InvalidBox("non-zero tenc reserved byte"));
    }
    let version = tenc_payload[0];
    let pattern = tenc_payload[5];
    let (crypt_byte_block, skip_byte_block) = if version == 0 {
        if pattern != 0 {
            return Err(MediaError::InvalidBox(
                "non-zero tenc version-0 reserved byte",
            ));
        }
        (0, 0)
    } else {
        (pattern >> 4, pattern & 0x0f)
    };
    if crypt_byte_block != 0 || skip_byte_block != 0 {
        return Err(MediaError::InvalidBox(
            "cenc must not use a crypt/skip pattern",
        ));
    }
    let is_protected = match tenc_payload[6] {
        0 => false,
        1 => true,
        _ => return Err(MediaError::InvalidBox("invalid tenc isProtected value")),
    };
    let default_iv_size = tenc_payload[7];
    let mut default_kid = [0u8; 16];
    default_kid.copy_from_slice(&tenc_payload[8..24]);
    let constant_iv = if !is_protected {
        if default_iv_size != 0 || tenc_payload.len() != 24 {
            return Err(MediaError::InvalidBox("invalid unprotected tenc fields"));
        }
        None
    } else {
        match default_iv_size {
            8 | 16 => {
                if tenc_payload.len() != 24 {
                    return Err(MediaError::InvalidBox("unexpected tenc constant IV"));
                }
                None
            }
            0 => {
                return Err(MediaError::InvalidBox(
                    "cenc constant IV is not supported",
                ));
            }
            _ => return Err(MediaError::InvalidBox("invalid default IV size")),
        }
    };
    Ok(CencProtectionInfo {
        original_format,
        scheme_type,
        scheme_version,
        is_protected,
        default_iv_size,
        default_kid,
        crypt_byte_block,
        skip_byte_block,
        constant_iv,
    })
}

/// Parses one senc box with strict sample and subsample bounds.
pub fn parse_senc(
    bytes: &[u8],
    protection: &CencProtectionInfo,
    max_samples: usize,
) -> Result<Vec<SampleEncryptionEntry>, MediaError> {
    let tree = one_box(bytes, *b"senc")?;
    let value = payload(bytes, &tree)?;
    if value.len() < 8 || value[0] != 0 {
        return Err(MediaError::InvalidBox("invalid senc full-box header"));
    }
    let flags = read_u24(&value[1..4])?;
    // Flag 0x1 overrides track encryption parameters; this parser deliberately
    // rejects it rather than decoding entries with mismatched IV/key metadata.
    if flags & !0x2 != 0 {
        return Err(MediaError::InvalidBox("unsupported senc flags"));
    }
    let count = usize::try_from(read_u32(&value[4..8])?)
        .map_err(|_| MediaError::LimitExceeded("senc sample count"))?;
    let limit = max_samples.min(MAX_CENC_SAMPLES);
    if count > limit {
        return Err(MediaError::LimitExceeded("senc sample count"));
    }
    let mut cursor = 8usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let iv = if protection.is_protected {
            if protection.default_iv_size != 0 {
                take(value, &mut cursor, usize::from(protection.default_iv_size))?.to_vec()
            } else {
                protection
                    .constant_iv
                    .clone()
                    .ok_or(MediaError::InvalidBox(
                        "protected senc sample has no IV source",
                    ))?
            }
        } else {
            Vec::new()
        };
        let mut subsamples = Vec::new();
        if flags & 0x2 != 0 {
            let sub_count = usize::from(read_u16(take(value, &mut cursor, 2)?)?);
            if sub_count > MAX_CENC_SUBSAMPLES_PER_SAMPLE {
                return Err(MediaError::LimitExceeded("senc subsample count"));
            }
            let table_bytes = sub_count
                .checked_mul(6)
                .ok_or(MediaError::LimitExceeded("senc subsample table"))?;
            let end = cursor
                .checked_add(table_bytes)
                .ok_or(MediaError::InvalidBox("senc table offset overflow"))?;
            if end > value.len() {
                return Err(MediaError::InvalidBox("truncated senc subsample table"));
            }
            subsamples.reserve(sub_count);
            for _ in 0..sub_count {
                let clear_bytes = read_u16(take(value, &mut cursor, 2)?)?;
                let encrypted_bytes = read_u32(take(value, &mut cursor, 4)?)?;
                subsamples.push(SubsampleEncryption {
                    clear_bytes,
                    encrypted_bytes,
                });
            }
        }
        entries.push(SampleEncryptionEntry { iv, subsamples });
    }
    if cursor != value.len() {
        return Err(MediaError::InvalidBox("trailing senc bytes"));
    }
    Ok(entries)
}

/// Parses one sample's auxiliary encryption record described by ISO/IEC 23001-7 saiz/saio.
pub fn parse_sample_aux_encryption(
    record: &[u8],
    protection: &CencProtectionInfo,
) -> Result<SampleEncryptionEntry, MediaError> {
    if !protection.is_protected {
        if !record.is_empty() {
            return Err(MediaError::InvalidBox(
                "unexpected aux bytes for clear track",
            ));
        }
        return Ok(SampleEncryptionEntry {
            iv: Vec::new(),
            subsamples: Vec::new(),
        });
    }
    let mut cursor = 0usize;
    let iv = if protection.default_iv_size != 0 {
        take(record, &mut cursor, usize::from(protection.default_iv_size))?.to_vec()
    } else {
        protection
            .constant_iv
            .clone()
            .ok_or(MediaError::InvalidBox(
                "protected aux sample has no IV source",
            ))?
    };
    let mut subsamples = Vec::new();
    if cursor < record.len() {
        let count = usize::from(read_u16(take(record, &mut cursor, 2)?)?);
        if count > MAX_CENC_SUBSAMPLES_PER_SAMPLE {
            return Err(MediaError::LimitExceeded("aux subsample count"));
        }
        let expected = count
            .checked_mul(6)
            .ok_or(MediaError::LimitExceeded("aux subsample table"))?;
        if record.len().checked_sub(cursor) != Some(expected) {
            return Err(MediaError::InvalidBox("invalid aux subsample table length"));
        }
        subsamples.reserve(count);
        for _ in 0..count {
            subsamples.push(SubsampleEncryption {
                clear_bytes: read_u16(take(record, &mut cursor, 2)?)?,
                encrypted_bytes: read_u32(take(record, &mut cursor, 4)?)?,
            });
        }
    }
    if cursor != record.len() {
        return Err(MediaError::InvalidBox(
            "trailing auxiliary encryption bytes",
        ));
    }
    Ok(SampleEncryptionEntry { iv, subsamples })
}

/// Parses saiz, enforcing the sample cap before allocating the per-sample table.
pub fn parse_saiz(bytes: &[u8], max_samples: usize) -> Result<AuxiliaryInfoSizes, MediaError> {
    let tree = one_box(bytes, *b"saiz")?;
    let value = payload(bytes, &tree)?;
    if value.len() < 9 || value[0] != 0 {
        return Err(MediaError::InvalidBox("invalid saiz full-box header"));
    }
    let flags = read_u24(&value[1..4])?;
    if flags & !1 != 0 {
        return Err(MediaError::InvalidBox("unsupported saiz flags"));
    }
    let mut cursor = 4usize;
    if flags & 1 != 0 {
        take(value, &mut cursor, 8)?;
    }
    let default_sample_info_size = take(value, &mut cursor, 1)?[0];
    let sample_count = read_u32(take(value, &mut cursor, 4)?)?;
    let count = usize::try_from(sample_count)
        .map_err(|_| MediaError::LimitExceeded("saiz sample count"))?;
    if count > max_samples.min(MAX_CENC_SAMPLES) {
        return Err(MediaError::LimitExceeded("saiz sample count"));
    }
    let sample_info_sizes = if default_sample_info_size == 0 {
        take(value, &mut cursor, count)?.to_vec()
    } else {
        Vec::new()
    };
    if cursor != value.len() {
        return Err(MediaError::InvalidBox("trailing saiz bytes"));
    }
    Ok(AuxiliaryInfoSizes {
        default_sample_info_size,
        sample_count,
        sample_info_sizes,
    })
}

/// Parses every saio offset. No "first offset only" shortcut is permitted.
pub fn parse_saio_offsets(bytes: &[u8]) -> Result<Vec<u64>, MediaError> {
    let tree = one_box(bytes, *b"saio")?;
    let value = payload(bytes, &tree)?;
    if value.len() < 8 || value[0] > 1 {
        return Err(MediaError::InvalidBox("invalid saio full-box header"));
    }
    let flags = read_u24(&value[1..4])?;
    if flags & !1 != 0 {
        return Err(MediaError::InvalidBox("unsupported saio flags"));
    }
    let mut cursor = 4usize;
    if flags & 1 != 0 {
        take(value, &mut cursor, 8)?;
    }
    let count = usize::try_from(read_u32(take(value, &mut cursor, 4)?)?)
        .map_err(|_| MediaError::LimitExceeded("saio offset count"))?;
    if count == 0 || count > MAX_CENC_AUX_OFFSETS {
        return Err(MediaError::LimitExceeded("saio offset count"));
    }
    let width = if value[0] == 0 { 4 } else { 8 };
    let table_bytes = count
        .checked_mul(width)
        .ok_or(MediaError::LimitExceeded("saio offset table"))?;
    if value.len().checked_sub(cursor) != Some(table_bytes) {
        return Err(MediaError::InvalidBox("invalid saio offset table length"));
    }
    let mut offsets = Vec::with_capacity(count);
    for _ in 0..count {
        let item = take(value, &mut cursor, width)?;
        offsets.push(if width == 4 {
            u64::from(read_u32(item)?)
        } else {
            read_u64(item)?
        });
    }
    Ok(offsets)
}

/// Validates all auxiliary offsets against the enclosing box base and file length.
pub fn validate_saio_offsets(
    base_offset: u64,
    file_length: u64,
    offsets: &[u64],
    minimum_bytes_at_each_offset: u64,
) -> Result<Vec<Range<u64>>, MediaError> {
    if offsets.is_empty() || offsets.len() > MAX_CENC_AUX_OFFSETS {
        return Err(MediaError::LimitExceeded("saio offset count"));
    }
    let mut ranges = Vec::with_capacity(offsets.len());
    for offset in offsets {
        let start = base_offset
            .checked_add(*offset)
            .ok_or(MediaError::OutOfBounds)?;
        let end = start
            .checked_add(minimum_bytes_at_each_offset)
            .ok_or(MediaError::OutOfBounds)?;
        if start > file_length || end > file_length {
            return Err(MediaError::OutOfBounds);
        }
        ranges.push(start..end);
    }
    Ok(ranges)
}

/// Decrypts a complete sample in place according to ISO/IEC 23001-7 `cenc` subsample entries.
///
/// Clear byte ranges remain untouched. AES-CTR offsets advance only over encrypted
/// bytes, not over clear bytes between subsample ranges. The full sample coverage
/// and counter range are validated before the first mutation.
pub fn decrypt_subsample_sample(
    key: &[u8; 16],
    sample: &mut [u8],
    entry: &SampleEncryptionEntry,
) -> Result<(), MediaError> {
    let cipher = CencCipher::new(key, &entry.iv)?;
    if entry.subsamples.is_empty() {
        let total = u64::try_from(sample.len()).map_err(|_| MediaError::CounterOverflow)?;
        cipher.validate_range(0, total)?;
        return cipher.apply_at_iso23001_7(0, sample);
    }

    let mut sample_bytes = 0usize;
    let mut encrypted_bytes = 0u64;
    for subsample in &entry.subsamples {
        let clear = usize::from(subsample.clear_bytes);
        let encrypted =
            usize::try_from(subsample.encrypted_bytes).map_err(|_| MediaError::CounterOverflow)?;
        sample_bytes = sample_bytes
            .checked_add(clear)
            .and_then(|value| value.checked_add(encrypted))
            .ok_or(MediaError::OutOfBounds)?;
        encrypted_bytes = encrypted_bytes
            .checked_add(u64::from(subsample.encrypted_bytes))
            .ok_or(MediaError::CounterOverflow)?;
    }
    if sample_bytes != sample.len() {
        return Err(MediaError::InvalidInput(
            "CENC subsample sizes must exactly cover the sample",
        ));
    }
    cipher.validate_range(0, encrypted_bytes)?;

    let mut sample_offset = 0usize;
    let mut cipher_offset = 0u64;
    for subsample in &entry.subsamples {
        sample_offset = sample_offset
            .checked_add(usize::from(subsample.clear_bytes))
            .ok_or(MediaError::OutOfBounds)?;
        let encrypted =
            usize::try_from(subsample.encrypted_bytes).map_err(|_| MediaError::CounterOverflow)?;
        let end = sample_offset
            .checked_add(encrypted)
            .ok_or(MediaError::OutOfBounds)?;
        let bytes = sample
            .get_mut(sample_offset..end)
            .ok_or(MediaError::OutOfBounds)?;
        cipher.apply_at_iso23001_7(cipher_offset, bytes)?;
        sample_offset = end;
        cipher_offset = cipher_offset
            .checked_add(u64::from(subsample.encrypted_bytes))
            .ok_or(MediaError::CounterOverflow)?;
    }
    Ok(())
}

/// Applies the bounded ISO/IEC 23001-7 cenc AES-CTR transform.
pub fn apply_at_iso23001_7(
    cipher: &CencCipher,
    sample_offset: u64,
    bytes: &mut [u8],
) -> Result<(), MediaError> {
    cipher.apply_at_iso23001_7(sample_offset, bytes)
}

fn one_box(bytes: &[u8], expected: [u8; 4]) -> Result<BoxInfo, MediaError> {
    let tree = parse_box_tree(bytes, &MediaLimits::default())?;
    if tree.len() != 1 || tree[0].kind != expected {
        return Err(MediaError::InvalidBox("unexpected top-level CENC box"));
    }
    tree.into_iter()
        .next()
        .ok_or(MediaError::InvalidBox("missing CENC box"))
}

fn find_box(nodes: &[BoxInfo], kind: [u8; 4]) -> Option<&BoxInfo> {
    for node in nodes {
        if node.kind == kind {
            return Some(node);
        }
        if let Some(found) = find_box(&node.children, kind) {
            return Some(found);
        }
    }
    None
}

fn payload<'a>(bytes: &'a [u8], info: &BoxInfo) -> Result<&'a [u8], MediaError> {
    bytes
        .get(info.payload_range.clone())
        .ok_or(MediaError::InvalidBox("CENC payload outside input"))
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, count: usize) -> Result<&'a [u8], MediaError> {
    let end = cursor
        .checked_add(count)
        .ok_or(MediaError::InvalidBox("CENC cursor overflow"))?;
    let value = bytes
        .get(*cursor..end)
        .ok_or(MediaError::InvalidBox("truncated CENC field"))?;
    *cursor = end;
    Ok(value)
}

fn read_u16(bytes: &[u8]) -> Result<u16, MediaError> {
    let value: [u8; 2] = bytes
        .try_into()
        .map_err(|_| MediaError::InvalidBox("invalid u16 field"))?;
    Ok(u16::from_be_bytes(value))
}

fn read_u24(bytes: &[u8]) -> Result<u32, MediaError> {
    if bytes.len() != 3 {
        return Err(MediaError::InvalidBox("invalid u24 field"));
    }
    Ok((u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]))
}

fn read_u32(bytes: &[u8]) -> Result<u32, MediaError> {
    let value: [u8; 4] = bytes
        .try_into()
        .map_err(|_| MediaError::InvalidBox("invalid u32 field"))?;
    Ok(u32::from_be_bytes(value))
}

fn read_u64(bytes: &[u8]) -> Result<u64, MediaError> {
    let value: [u8; 8] = bytes
        .try_into()
        .map_err(|_| MediaError::InvalidBox("invalid u64 field"))?;
    Ok(u64::from_be_bytes(value))
}

#[cfg(test)]
mod tests {
    use super::{
        CencProtectionInfo, SampleEncryptionEntry, SubsampleEncryption, decrypt_subsample_sample,
        parse_saio_offsets, parse_saiz, parse_sample_aux_encryption, parse_senc, parse_sinf,
        validate_saio_offsets,
    };
    use crate::{CencCipher, MediaError, MediaLimits};

    fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut result = Vec::with_capacity(payload.len() + 8);
        result.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
        result.extend_from_slice(kind);
        result.extend_from_slice(payload);
        result
    }

    fn protected_sinf(scheme: &[u8; 4], iv_size: u8) -> Vec<u8> {
        let frma_payload = Vec::from(*b"avc1");
        let frma = box_bytes(b"frma", &frma_payload);
        let mut schm_payload = vec![0, 0, 0, 0];
        schm_payload.extend_from_slice(scheme);
        schm_payload.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
        let schm = box_bytes(b"schm", &schm_payload);
        let mut tenc_payload = vec![0, 0, 0, 0, 0, 0, 1, iv_size];
        tenc_payload.extend_from_slice(&[0x22; 16]);
        let tenc = box_bytes(b"tenc", &tenc_payload);
        let schi = box_bytes(b"schi", &tenc);
        let mut sinf_payload = frma;
        sinf_payload.extend_from_slice(&schm);
        sinf_payload.extend_from_slice(&schi);
        box_bytes(b"sinf", &sinf_payload)
    }

    fn senc_box(entries: &[u8], flags: u8, count: u32) -> Vec<u8> {
        let mut payload = vec![0, 0, 0, flags];
        payload.extend_from_slice(&count.to_be_bytes());
        payload.extend_from_slice(entries);
        box_bytes(b"senc", &payload)
    }

    fn saio_box(offsets: &[u32]) -> Vec<u8> {
        let mut payload = vec![0, 0, 0, 0];
        payload.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
        for offset in offsets {
            payload.extend_from_slice(&offset.to_be_bytes());
        }
        box_bytes(b"saio", &payload)
    }

    #[test]
    fn decrypts_subsamples_in_place_and_preserves_clear_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        let key = [0x21; 16];
        let iv = [0x43; 8];
        let cipher = CencCipher::new(&key, &iv)?;
        let plain = b"HDRabcdefghijklmnopqrstuOKvwxyz";
        let mut sample = plain.to_vec();
        cipher.apply_at_iso23001_7(0, sample.get_mut(3..24).ok_or(MediaError::OutOfBounds)?)?;
        cipher.apply_at_iso23001_7(21, sample.get_mut(26..31).ok_or(MediaError::OutOfBounds)?)?;
        let entry = SampleEncryptionEntry {
            iv: iv.to_vec(),
            subsamples: vec![
                SubsampleEncryption {
                    clear_bytes: 3,
                    encrypted_bytes: 21,
                },
                SubsampleEncryption {
                    clear_bytes: 2,
                    encrypted_bytes: 5,
                },
            ],
        };
        decrypt_subsample_sample(&key, &mut sample, &entry)?;
        assert_eq!(sample.as_slice(), plain);

        let mut malformed = sample.clone();
        let before = malformed.clone();
        let bad_entry = SampleEncryptionEntry {
            iv: iv.to_vec(),
            subsamples: vec![SubsampleEncryption {
                clear_bytes: 3,
                encrypted_bytes: 99,
            }],
        };
        assert!(decrypt_subsample_sample(&key, &mut malformed, &bad_entry).is_err());
        assert_eq!(malformed, before);
        Ok(())
    }

    #[test]
    fn accepts_schm_scheme_uri_and_parses_auxiliary_sample_record()
    -> Result<(), Box<dyn std::error::Error>> {
        let frma = box_bytes(b"frma", b"avc1");
        let mut schm_payload = vec![0, 0, 0, 1];
        schm_payload.extend_from_slice(b"cenc");
        schm_payload.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
        schm_payload.extend_from_slice(b"https://example.invalid/cenc\0");
        let schm = box_bytes(b"schm", &schm_payload);
        let mut tenc_payload = vec![0, 0, 0, 0, 0, 0, 1, 8];
        tenc_payload.extend_from_slice(&[0x22; 16]);
        let tenc = box_bytes(b"tenc", &tenc_payload);
        let schi = box_bytes(b"schi", &tenc);
        let mut sinf_payload = frma;
        sinf_payload.extend_from_slice(&schm);
        sinf_payload.extend_from_slice(&schi);
        let info = parse_sinf(&box_bytes(b"sinf", &sinf_payload), &MediaLimits::default())?;
        assert_eq!(info.default_iv_size, 8);
        assert_eq!(info.default_kid, [0x22; 16]);
        let mut record = vec![1, 2, 3, 4, 5, 6, 7, 8];
        record.extend_from_slice(&1u16.to_be_bytes());
        record.extend_from_slice(&4u16.to_be_bytes());
        record.extend_from_slice(&16u32.to_be_bytes());
        let entry = parse_sample_aux_encryption(&record, &info)?;
        assert_eq!(entry.iv, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(entry.subsamples.len(), 1);
        assert_eq!(entry.subsamples[0].clear_bytes, 4);
        assert_eq!(entry.subsamples[0].encrypted_bytes, 16);
        Ok(())
    }

    #[test]
    fn parses_cenc_protection_and_sample_iv() -> Result<(), Box<dyn std::error::Error>> {
        let sinf = protected_sinf(b"cenc", 8);
        let info = parse_sinf(&sinf, &MediaLimits::default())?;
        assert_eq!(info.scheme_type, *b"cenc");
        assert_eq!(info.original_format, *b"avc1");
        assert!(info.is_protected);
        assert_eq!(info.default_iv_size, 8);
        let senc = senc_box(&[1, 2, 3, 4, 5, 6, 7, 8], 0, 1);
        let entries = parse_senc(&senc, &info, 8)?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].iv, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        Ok(())
    }

    #[test]
    fn rejects_non_cenc_schemes_instead_of_guessing_ctr_semantics() {
        assert!(matches!(
            parse_sinf(&protected_sinf(b"cbcs", 16), &MediaLimits::default()),
            Err(MediaError::InvalidBox(_))
        ));
        assert!(matches!(
            parse_sinf(&protected_sinf(b"cens", 8), &MediaLimits::default()),
            Err(MediaError::InvalidBox(_))
        ));
    }

    #[test]
    fn rejects_constant_iv_in_cenc_tenc() {
        let frma = box_bytes(b"frma", b"avc1");
        let mut schm_payload = vec![0, 0, 0, 0];
        schm_payload.extend_from_slice(b"cenc");
        schm_payload.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
        let schm = box_bytes(b"schm", &schm_payload);
        let mut tenc_payload = vec![1, 0, 0, 0, 0, 0, 1, 0];
        tenc_payload.extend_from_slice(&[0x22; 16]);
        tenc_payload.push(16);
        tenc_payload.extend_from_slice(&[0x33; 16]);
        let tenc = box_bytes(b"tenc", &tenc_payload);
        let schi = box_bytes(b"schi", &tenc);
        let mut sinf_payload = frma;
        sinf_payload.extend_from_slice(&schm);
        sinf_payload.extend_from_slice(&schi);
        assert!(matches!(
            parse_sinf(&box_bytes(b"sinf", &sinf_payload), &MediaLimits::default()),
            Err(MediaError::InvalidBox(_))
        ));
    }

    #[test]
    fn validates_every_saio_offset_and_rejects_out_of_range_later_offset()
    -> Result<(), Box<dyn std::error::Error>> {
        let offsets = parse_saio_offsets(&saio_box(&[16, 30]))?;
        assert_eq!(offsets, vec![16, 30]);
        assert_eq!(
            validate_saio_offsets(100, 138, &offsets, 8)?,
            vec![116..124, 130..138]
        );
        assert!(matches!(
            validate_saio_offsets(100, 137, &offsets, 8),
            Err(MediaError::OutOfBounds)
        ));
        Ok(())
    }

    #[test]
    fn parses_saiz_default_and_per_sample_sizes() -> Result<(), Box<dyn std::error::Error>> {
        let payload = vec![0, 0, 0, 0, 0, 0, 0, 0, 3, 4, 5, 6];
        let saiz = box_bytes(b"saiz", &payload);
        let info = parse_saiz(&saiz, 8)?;
        assert_eq!(info.size_for_sample(0), Some(4));
        assert_eq!(info.size_for_sample(2), Some(6));
        assert_eq!(info.size_for_sample(3), None);
        let payload = vec![0, 0, 0, 0, 12, 0, 0, 0, 2];
        let saiz = box_bytes(b"saiz", &payload);
        let info = parse_saiz(&saiz, 8)?;
        assert_eq!(info.size_for_sample(1), Some(12));
        Ok(())
    }

    #[test]
    fn rejects_senc_count_and_trailing_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let info = parse_sinf(&protected_sinf(b"cenc", 8), &MediaLimits::default())?;
        let excessive = senc_box(&[], 0, 9);
        assert!(matches!(
            parse_senc(&excessive, &info, 8),
            Err(MediaError::LimitExceeded(_))
        ));
        let trailing = senc_box(&[1, 2, 3, 4, 5, 6, 7, 8, 0], 0, 1);
        assert!(matches!(
            parse_senc(&trailing, &info, 8),
            Err(MediaError::InvalidBox(_))
        ));
        Ok(())
    }

    #[test]
    fn parsed_protection_type_remains_explicit() {
        let info = CencProtectionInfo {
            original_format: *b"avc1",
            scheme_type: *b"cenc",
            scheme_version: 0x0001_0000,
            is_protected: false,
            default_iv_size: 0,
            default_kid: [0; 16],
            crypt_byte_block: 0,
            skip_byte_block: 0,
            constant_iv: None,
        };
        assert!(!info.is_protected);
    }
}
