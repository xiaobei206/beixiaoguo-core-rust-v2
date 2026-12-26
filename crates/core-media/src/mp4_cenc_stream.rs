//! Seekable in-memory CENC decryption for classic MP4 and fragmented MP4.
//!
//! The reader builds a bounded sample index, then decrypts only the encrypted
//! portions of samples as bytes are read. It does not modify or persist the
//! upstream source. Unsupported protection layouts fail closed.

use crate::mp4_cenc::{
    AuxiliaryInfoSizes, CencProtectionInfo, SampleEncryptionEntry, parse_saio_offsets, parse_saiz,
    parse_sample_aux_encryption, parse_senc, parse_sinf,
};
use crate::{
    AES_BLOCK_BYTES, CencCipher, DEFAULT_MAX_CHUNK_BYTES, MediaError, MediaLimits, parse_box_tree,
};
use aes::Aes128;
use aes::cipher::KeyInit;
use std::collections::{HashMap, VecDeque};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

const MAX_METADATA_BOX_BYTES: usize = 64 * 1024 * 1024;
const MAX_FRAGMENT_BOX_BYTES: usize = 16 * 1024 * 1024;
const MAX_AUX_INFO_BYTES: usize = 16 * 1024 * 1024;
const MAX_FRAGMENTS: usize = 65_536;
const MAX_TOP_LEVEL_BOXES: usize = 1_000_000;
const INDEX_BUFFER_BYTES: usize = 64 * 1024;
const STREAM_BUFFER_BYTES: usize = 512 * 1024;
const MAX_SAMPLE_SIZE: u64 = 32 * 1024 * 1024;
const MAX_SAMPLE_COUNT: usize = crate::mp4_cenc::MAX_CENC_SAMPLES;
const MAX_LAZY_CACHE_FRAGMENTS: usize = 128;
const MAX_LAZY_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
struct EncryptedSample {
    offset: u64,
    size: u64,
    encryption: SampleEncryptionEntry,
}

/// Length-preserving metadata bytes. Patches are applied to Range reads without moving media.
#[derive(Clone, Debug)]
struct MetadataPatch {
    offset: u64,
    bytes: Vec<u8>,
}

struct TopLevelMetadata {
    moov_offset: u64,
    moov_bytes: Vec<u8>,
    media_ranges: Vec<std::ops::Range<u64>>,
    top_level_pssh_offsets: Vec<u64>,
    moof_boxes: Vec<(u64, BoxHeader)>,
    sidx_segments: Vec<SidxSegment>,
}

struct FragmentTrackContext<'a> {
    tracks: &'a HashMap<u32, TrackInfo>,
    has_protected_tracks: bool,
}

struct ParsedMovieMetadata {
    tracks: HashMap<u32, TrackInfo>,
    samples: Vec<EncryptedSample>,
    metadata_patches: Vec<MetadataPatch>,
}

#[derive(Clone, Copy, Debug)]
struct BoxHeader {
    kind: [u8; 4],
    size: u64,
    header_size: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct TrackDefaults {
    description_index: usize,
    sample_size: u32,
}

#[derive(Clone, Debug)]
struct TrackInfo {
    track_id: u32,
    descriptions: Vec<Option<CencProtectionInfo>>,
    protection: Option<CencProtectionInfo>,
    has_encrypted_entry: bool,
    defaults: TrackDefaults,
}

fn same_cenc_key(left: &CencProtectionInfo, right: &CencProtectionInfo) -> bool {
    left.scheme_type == right.scheme_type
        && left.scheme_version == right.scheme_version
        && left.is_protected == right.is_protected
        && left.default_kid == right.default_kid
}

fn same_track_encryption_policy(left: &CencProtectionInfo, right: &CencProtectionInfo) -> bool {
    same_cenc_key(left, right)
        && left.default_iv_size == right.default_iv_size
        && left.constant_iv == right.constant_iv
        && left.crypt_byte_block == right.crypt_byte_block
        && left.skip_byte_block == right.skip_byte_block
}

impl TrackInfo {
    fn protection_for(
        &self,
        description_index: usize,
    ) -> Result<Option<&CencProtectionInfo>, MediaError> {
        if description_index == 0 {
            return Err(MediaError::InvalidBox("zero sample description index"));
        }
        self.descriptions
            .get(description_index - 1)
            .map(Option::as_ref)
            .ok_or(MediaError::InvalidBox(
                "sample description index is out of range",
            ))
    }
}

/// Bounded, key-free summary for diagnosing a protected MP4 index on a device.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CencMp4IndexSummary {
    pub file_length: u64,
    pub sample_count: usize,
    pub subsample_count: usize,
    pub clear_bytes: u64,
    pub encrypted_bytes: u64,
    pub max_sample_size: u64,
    pub max_subsamples_per_sample: usize,
    pub metadata_patch_count: usize,
    pub has_protected_tracks: bool,
    pub first_sample_offset: Option<u64>,
    pub first_sample_size: Option<u64>,
}

#[derive(Clone, Debug)]
struct CachedFragmentIndex {
    samples: Vec<EncryptedSample>,
    metadata_patches: Vec<MetadataPatch>,
    cache_bytes: usize,
}

#[derive(Clone, Debug)]
struct LazyFragmentDescriptor {
    offset: u64,
    header: BoxHeader,
    media_ranges: Vec<std::ops::Range<u64>>,
    complete: bool,
    cached: Option<CachedFragmentIndex>,
}

#[derive(Clone, Debug)]
struct SidxSegment {
    start: u64,
    end: u64,
    scanned: bool,
}

#[derive(Debug)]
struct LazyFragmentState {
    scan_cursor: u64,
    top_level_count: usize,
    media_ranges: Vec<std::ops::Range<u64>>,
    top_level_pssh_offsets: Vec<u64>,
    fragments: Vec<LazyFragmentDescriptor>,
    sidx_segments: Vec<SidxSegment>,
    current_fragment: Option<usize>,
    cache_order: VecDeque<usize>,
    cache_bytes: usize,
    reached_eof: bool,
    tracks: Arc<HashMap<u32, TrackInfo>>,
    has_protected_tracks: bool,
}

/// Key-free immutable CENC sample index reusable across concurrent Range readers.
#[derive(Clone, Debug)]
pub struct CencMp4Index {
    file_length: u64,
    samples: Vec<EncryptedSample>,
    metadata_patches: Vec<MetadataPatch>,
    has_protected_tracks: bool,
    lazy_fragments: Option<Arc<Mutex<LazyFragmentState>>>,
}

impl CencMp4Index {
    pub fn build<R: Read + Seek>(source: R) -> Result<Self, MediaError> {
        Self::build_internal(source, false)
    }

    /// Builds a bounded metadata view even when the MP4 contains no encrypted samples.
    /// This constructor is intended for clear-media metadata normalization.
    pub fn build_for_media<R: Read + Seek>(source: R) -> Result<Self, MediaError> {
        Self::build_internal(source, true)
    }

    /// Builds the initialization metadata for fragmented MP4 without reading each
    /// fragment payload. Requested byte ranges resolve only the fragments they touch.
    /// Non-fragmented/progressive MP4 falls back to the complete compatibility index.
    pub fn build_lazy<R: Read + Seek>(mut source: R) -> Result<Self, MediaError> {
        let file_length = source.seek(SeekFrom::End(0))?;
        if file_length < 8 {
            return Err(MediaError::InvalidBox("media source is too short for MP4"));
        }
        let (metadata, scan_cursor, top_level_count, moof_before_moov) =
            scan_lazy_top_level_metadata(&mut source, file_length)?;
        let moov_tree = parse_box_tree(
            &metadata.moov_bytes,
            &MediaLimits {
                max_source_bytes: MAX_METADATA_BOX_BYTES,
                ..MediaLimits::default()
            },
        )?;
        if moov_tree.len() != 1 || moov_tree[0].kind != *b"moov" {
            return Err(MediaError::InvalidBox("expected one moov box"));
        }
        let has_mvex = moov_tree[0]
            .children
            .iter()
            .any(|child| child.kind == *b"mvex");
        let parsed = parse_movie_metadata(
            &mut source,
            &metadata.moov_bytes,
            &moov_tree[0],
            metadata.moov_offset,
            file_length,
        )?;
        let has_protected_tracks = parsed
            .tracks
            .values()
            .any(|track| track.protection.is_some() || track.has_encrypted_entry);

        // Progressive protected MP4 already has a complete sample table from the
        // metadata parse above. Reuse it rather than downloading/parsing a large moov twice.
        if !moof_before_moov
            && !has_mvex
            && has_protected_tracks
            && !parsed.samples.is_empty()
            && scan_cursor >= file_length
        {
            let mut samples = parsed.samples;
            samples.sort_by_key(|sample| sample.offset);
            let mut metadata_patches = parsed.metadata_patches;
            for &pssh_offset in &metadata.top_level_pssh_offsets {
                push_absolute_box_type_patch(&mut metadata_patches, pssh_offset, *b"free")?;
            }
            validate_sample_ranges(&samples, &metadata.media_ranges, file_length)?;
            validate_metadata_patches(&mut metadata_patches, file_length)?;
            return Ok(Self {
                file_length,
                samples,
                metadata_patches,
                has_protected_tracks,
                lazy_fragments: None,
            });
        }

        // Preserve the old, fully validated index for classic MP4,
        // and init segments without a following media fragment.
        if moof_before_moov
            || !has_mvex
            || !has_protected_tracks
            || !parsed.samples.is_empty()
            || scan_cursor >= file_length
        {
            source.seek(SeekFrom::Start(0))?;
            return Self::build_internal(source, false);
        }

        let mut metadata_patches = Vec::new();
        for &pssh_offset in &metadata.top_level_pssh_offsets {
            push_absolute_box_type_patch(&mut metadata_patches, pssh_offset, *b"free")?;
        }
        metadata_patches.extend(parsed.metadata_patches);
        validate_metadata_patches(&mut metadata_patches, file_length)?;

        let sidx_segments = validated_sidx_segments(metadata.sidx_segments, scan_cursor);
        let effective_cursor = sidx_segments
            .last()
            .map_or(scan_cursor, |segment| segment.end);
        let reached_eof = effective_cursor >= file_length;
        let lazy_state = LazyFragmentState {
            scan_cursor: effective_cursor,
            top_level_count,
            media_ranges: metadata.media_ranges,
            top_level_pssh_offsets: metadata.top_level_pssh_offsets,
            fragments: Vec::new(),
            sidx_segments,
            current_fragment: None,
            cache_order: VecDeque::new(),
            cache_bytes: 0,
            reached_eof,
            tracks: Arc::new(parsed.tracks),
            has_protected_tracks,
        };
        Ok(Self {
            file_length,
            samples: Vec::new(),
            metadata_patches,
            has_protected_tracks,
            lazy_fragments: Some(Arc::new(Mutex::new(lazy_state))),
        })
    }

    fn build_internal<R: Read + Seek>(
        mut source: R,
        allow_clear_media: bool,
    ) -> Result<Self, MediaError> {
        if allow_clear_media {
            // The clear-media index reads only a few top-level headers and the moov
            // metadata before it stops. Avoid BufReader's seek-triggered 64-KiB
            // refills, which amplify upstream HTTP Range requests for tiny headers.
            Self::build_from_reader(&mut source, true)
        } else {
            let mut buffered = BufReader::with_capacity(INDEX_BUFFER_BYTES, source);
            Self::build_from_reader(&mut buffered, false)
        }
    }

    fn build_from_reader<R: Read + Seek>(
        source: &mut R,
        allow_clear_media: bool,
    ) -> Result<Self, MediaError> {
        let file_length = source.seek(SeekFrom::End(0))?;
        if file_length < 8 {
            return Err(MediaError::InvalidBox("media source is too short for MP4"));
        }
        let TopLevelMetadata {
            moov_offset,
            moov_bytes,
            media_ranges: mdat_ranges,
            top_level_pssh_offsets,
            moof_boxes,
            sidx_segments: _,
        } = scan_top_level_metadata(source, file_length, allow_clear_media)?;
        let moov_tree = parse_box_tree(
            &moov_bytes,
            &MediaLimits {
                max_source_bytes: MAX_METADATA_BOX_BYTES,
                ..MediaLimits::default()
            },
        )?;
        if moov_tree.len() != 1 || moov_tree[0].kind != *b"moov" {
            return Err(MediaError::InvalidBox("expected one moov box"));
        }
        let ParsedMovieMetadata {
            tracks,
            mut samples,
            metadata_patches: mut moov_patches,
        } = parse_movie_metadata(source, &moov_bytes, &moov_tree[0], moov_offset, file_length)?;
        let has_protected_tracks = tracks
            .values()
            .any(|track| track.protection.is_some() || track.has_encrypted_entry);
        if allow_clear_media && has_protected_tracks {
            return Err(MediaError::InvalidInput(
                "clear-media indexing refuses protected tracks without a content key",
            ));
        }
        let mut metadata_patches = Vec::new();
        if has_protected_tracks {
            for pssh_offset in top_level_pssh_offsets {
                push_absolute_box_type_patch(&mut metadata_patches, pssh_offset, *b"free")?;
            }
        }
        metadata_patches.append(&mut moov_patches);

        for (moof_offset, header) in moof_boxes {
            let bytes = read_box_bytes(source, moof_offset, header, MAX_FRAGMENT_BOX_BYTES)?;
            let mut fragment_patches = Vec::new();
            parse_fragment(
                source,
                &bytes,
                moof_offset,
                file_length,
                FragmentTrackContext {
                    tracks: &tracks,
                    has_protected_tracks,
                },
                &mut samples,
                &mut fragment_patches,
            )?;
            metadata_patches.append(&mut fragment_patches);
            if samples.len() > MAX_SAMPLE_COUNT {
                return Err(MediaError::LimitExceeded("encrypted sample count"));
            }
        }
        if samples.is_empty() && !allow_clear_media {
            return Err(MediaError::InvalidBox(
                "no supported CENC sample encryption entries were found",
            ));
        }
        samples.sort_by_key(|sample| sample.offset);
        validate_sample_ranges(&samples, &mdat_ranges, file_length)?;
        validate_metadata_patches(&mut metadata_patches, file_length)?;
        Ok(Self {
            file_length,
            samples,
            metadata_patches,
            has_protected_tracks,
            lazy_fragments: None,
        })
    }

    /// Returns an immutable index snapshot sufficient to transform one byte range.
    /// Progressive indexes already contain all samples; lazy fMP4 indexes resolve
    /// only fragments whose moof/mdat overlaps the requested half-open range.
    pub fn index_for_range<R: Read + Seek>(
        &self,
        source: &mut R,
        range: std::ops::Range<u64>,
    ) -> Result<Self, MediaError> {
        if range.start > range.end || range.end > self.file_length {
            return Err(MediaError::OutOfBounds);
        }
        let Some(shared_state) = self.lazy_fragments.as_ref() else {
            return Ok(self.clone());
        };
        if range.start == range.end {
            return Ok(Self {
                file_length: self.file_length,
                samples: self.samples.clone(),
                metadata_patches: self.metadata_patches.clone(),
                has_protected_tracks: self.has_protected_tracks,
                lazy_fragments: None,
            });
        }

        let unscanned_sidx = {
            let state = match shared_state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            state
                .sidx_segments
                .iter()
                .enumerate()
                .filter_map(|(index, segment)| {
                    (!segment.scanned && ranges_overlap(segment.start, segment.end, &range))
                        .then_some((index, segment.start, segment.end))
                })
                .collect::<Vec<_>>()
        };
        for (segment_index, segment_start, segment_end) in unscanned_sidx {
            let scanned =
                scan_sidx_subsegment(source, segment_start, segment_end, self.file_length)?;
            let mut state = match shared_state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state
                .sidx_segments
                .get(segment_index)
                .is_some_and(|segment| !segment.scanned)
            {
                state.top_level_count = state
                    .top_level_count
                    .checked_add(scanned.box_count)
                    .ok_or(MediaError::LimitExceeded("top-level box count overflow"))?;
                if state.top_level_count > MAX_TOP_LEVEL_BOXES {
                    return Err(MediaError::LimitExceeded("top-level box count"));
                }
                if state
                    .fragments
                    .len()
                    .saturating_add(scanned.fragments.len())
                    > MAX_FRAGMENTS
                    || state
                        .media_ranges
                        .len()
                        .saturating_add(scanned.media_ranges.len())
                        > MAX_FRAGMENTS
                    || state
                        .top_level_pssh_offsets
                        .len()
                        .saturating_add(scanned.top_level_pssh_offsets.len())
                        > MAX_FRAGMENTS
                {
                    return Err(MediaError::LimitExceeded("fragment count"));
                }
                state.fragments.extend(scanned.fragments);
                state.media_ranges.extend(scanned.media_ranges);
                state
                    .top_level_pssh_offsets
                    .extend(scanned.top_level_pssh_offsets);
                state.sidx_segments[segment_index].scanned = true;
            }
        }

        scan_lazy_fragment_headers_unlocked(source, shared_state, self.file_length, &range)?;

        let (selected, missing, mut selected_entries, media_ranges, tracks, has_protected_tracks) = {
            let state = match shared_state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let selected = state
                .fragments
                .iter()
                .enumerate()
                .filter_map(|(index, fragment)| {
                    fragment_overlaps_range(fragment, &range).then_some(index)
                })
                .collect::<Vec<_>>();
            let mut missing = Vec::new();
            let mut selected_entries = Vec::new();
            for &index in &selected {
                let fragment = &state.fragments[index];
                if !fragment.complete {
                    return Err(MediaError::InvalidBox(
                        "requested fragmented MP4 range has an incomplete fragment index",
                    ));
                }
                if let Some(cached) = fragment.cached.as_ref() {
                    selected_entries.push((index, cached.clone()));
                } else {
                    missing.push((index, fragment.clone()));
                }
            }
            (
                selected,
                missing,
                selected_entries,
                state.media_ranges.clone(),
                Arc::clone(&state.tracks),
                state.has_protected_tracks,
            )
        };

        let mut parsed_missing = Vec::with_capacity(missing.len());
        for (index, descriptor) in missing {
            let bytes = read_box_bytes(
                source,
                descriptor.offset,
                descriptor.header,
                MAX_FRAGMENT_BOX_BYTES,
            )?;
            let mut fragment_samples = Vec::new();
            let mut fragment_patches = Vec::new();
            parse_fragment(
                source,
                &bytes,
                descriptor.offset,
                self.file_length,
                FragmentTrackContext {
                    tracks: &tracks,
                    has_protected_tracks,
                },
                &mut fragment_samples,
                &mut fragment_patches,
            )?;
            fragment_samples.sort_by_key(|sample| sample.offset);
            validate_sample_ranges(&fragment_samples, &media_ranges, self.file_length)?;
            validate_metadata_patches(&mut fragment_patches, self.file_length)?;
            let cache_bytes = estimate_fragment_index_bytes(&fragment_samples, &fragment_patches);
            if cache_bytes > MAX_LAZY_CACHE_BYTES {
                return Err(MediaError::LimitExceeded("lazy fragment index cache bytes"));
            }
            parsed_missing.push((
                index,
                CachedFragmentIndex {
                    samples: fragment_samples,
                    metadata_patches: fragment_patches,
                    cache_bytes,
                },
            ));
        }

        // Store entries in the shared LRU where they fit, but keep a per-request
        // snapshot as the response range may need more fragments than the LRU can hold.
        let mut state = match shared_state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        for (index, entry) in &parsed_missing {
            if state.fragments[*index].cached.is_none() {
                state
                    .cache_order
                    .retain(|cached_index| cached_index != index);
                while state.cache_order.len() >= MAX_LAZY_CACHE_FRAGMENTS
                    || state.cache_bytes.saturating_add(entry.cache_bytes) > MAX_LAZY_CACHE_BYTES
                {
                    let Some(evicted_index) = state.cache_order.pop_front() else {
                        break;
                    };
                    if let Some(evicted) = state.fragments[evicted_index].cached.take() {
                        state.cache_bytes = state.cache_bytes.saturating_sub(evicted.cache_bytes);
                    }
                }
                state.cache_bytes = state.cache_bytes.saturating_add(entry.cache_bytes);
                state.fragments[*index].cached = Some(entry.clone());
                state.cache_order.push_back(*index);
            } else {
                state
                    .cache_order
                    .retain(|cached_index| cached_index != index);
                state.cache_order.push_back(*index);
            }
            selected_entries.push((*index, entry.clone()));
        }
        for &index in &selected {
            if state.fragments[index].cached.is_some() {
                state
                    .cache_order
                    .retain(|cached_index| *cached_index != index);
                state.cache_order.push_back(index);
            }
        }
        let final_media_ranges = state.media_ranges.clone();
        let top_level_pssh_offsets = state.top_level_pssh_offsets.clone();
        drop(state);

        let selected_entries = selected_entries.into_iter().collect::<HashMap<_, _>>();
        let mut samples = self.samples.clone();
        let mut metadata_patches = self.metadata_patches.clone();
        for index in selected {
            let cached = selected_entries.get(&index).ok_or(MediaError::InvalidBox(
                "lazy fragment request snapshot is missing",
            ))?;
            if samples
                .len()
                .checked_add(cached.samples.len())
                .is_none_or(|total| total > MAX_SAMPLE_COUNT)
            {
                return Err(MediaError::LimitExceeded("encrypted sample count"));
            }
            samples.extend(cached.samples.clone());
            metadata_patches.extend(cached.metadata_patches.clone());
        }
        if has_protected_tracks {
            for pssh_offset in top_level_pssh_offsets {
                let patch_offset = pssh_offset.checked_add(4).ok_or(MediaError::OutOfBounds)?;
                if !metadata_patches
                    .iter()
                    .any(|patch| patch.offset == patch_offset)
                {
                    push_absolute_box_type_patch(&mut metadata_patches, pssh_offset, *b"free")?;
                }
            }
        }
        samples.sort_by_key(|sample| sample.offset);
        validate_sample_ranges(&samples, &final_media_ranges, self.file_length)?;
        validate_metadata_patches(&mut metadata_patches, self.file_length)?;
        Ok(Self {
            file_length: self.file_length,
            samples,
            metadata_patches,
            has_protected_tracks: self.has_protected_tracks,
            lazy_fragments: None,
        })
    }

    pub fn is_lazy(&self) -> bool {
        self.lazy_fragments.is_some()
    }

    pub fn len(&self) -> u64 {
        self.file_length
    }
    pub fn is_empty(&self) -> bool {
        self.file_length == 0
    }
    pub fn encrypted_sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn has_encrypted_samples(&self) -> bool {
        !self.samples.is_empty()
    }

    pub fn has_protected_tracks(&self) -> bool {
        self.has_protected_tracks
    }

    pub fn diagnostic_summary(&self) -> CencMp4IndexSummary {
        let mut summary = CencMp4IndexSummary {
            file_length: self.file_length,
            sample_count: self.samples.len(),
            metadata_patch_count: self.metadata_patches.len(),
            has_protected_tracks: self.has_protected_tracks,
            first_sample_offset: self.samples.first().map(|sample| sample.offset),
            first_sample_size: self.samples.first().map(|sample| sample.size),
            ..CencMp4IndexSummary::default()
        };
        for sample in &self.samples {
            summary.max_sample_size = summary.max_sample_size.max(sample.size);
            summary.max_subsamples_per_sample = summary
                .max_subsamples_per_sample
                .max(sample.encryption.subsamples.len());
            if sample.encryption.subsamples.is_empty() {
                summary.encrypted_bytes = summary.encrypted_bytes.saturating_add(sample.size);
            } else {
                for part in &sample.encryption.subsamples {
                    summary.subsample_count = summary.subsample_count.saturating_add(1);
                    summary.clear_bytes = summary
                        .clear_bytes
                        .saturating_add(u64::from(part.clear_bytes));
                    summary.encrypted_bytes = summary
                        .encrypted_bytes
                        .saturating_add(u64::from(part.encrypted_bytes));
                }
            }
        }
        summary
    }
}

/// Single-direction, length-preserving transformation for sequential HTTP chunks.
///
/// The caller supplies the absolute file offset for the first byte and then feeds
/// adjacent chunks in order. Metadata patches and CENC sample positions are
/// advanced with cursors, so per-chunk work is linear in the overlapping entries.
pub struct CencStreamTransform {
    index: Arc<CencMp4Index>,
    _key: Option<Zeroizing<[u8; AES_BLOCK_BYTES]>>,
    cipher: Option<Aes128>,
    position: u64,
    patch_cursor: usize,
    sample_cursor: usize,
}

impl CencStreamTransform {
    pub fn new(
        index: Arc<CencMp4Index>,
        key: Option<&[u8; AES_BLOCK_BYTES]>,
        start_offset: u64,
    ) -> Result<Self, MediaError> {
        if start_offset > index.file_length {
            return Err(MediaError::OutOfBounds);
        }
        if index.is_lazy() {
            return Err(MediaError::InvalidInput(
                "lazy CENC index must be resolved via index_for_range before transforming",
            ));
        }
        if key.is_none() && (index.has_encrypted_samples() || index.has_protected_tracks()) {
            return Err(MediaError::InvalidInput(
                "protected MP4 stream cannot be opened without its CENC key",
            ));
        }
        let cipher = key
            .map(|value| {
                Aes128::new_from_slice(value)
                    .map_err(|_| MediaError::InvalidInput("AES-128 key must be 16 bytes"))
            })
            .transpose()?;
        let patch_cursor = index.metadata_patches.partition_point(|patch| {
            patch.offset.saturating_add(patch.bytes.len() as u64) <= start_offset
        });
        let sample_cursor = index
            .samples
            .partition_point(|sample| sample.offset.saturating_add(sample.size) <= start_offset);
        Ok(Self {
            index,
            _key: key.map(|value| Zeroizing::new(*value)),
            cipher,
            position: start_offset,
            patch_cursor,
            sample_cursor,
        })
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    /// Reports whether the next contiguous chunk overlaps a metadata patch or encrypted sample.
    pub fn next_chunk_needs_transform(&self, len: usize) -> bool {
        if len == 0 {
            return false;
        }
        let end = self.position.saturating_add(len as u64);
        if self
            .index
            .metadata_patches
            .get(self.patch_cursor)
            .is_some_and(|patch| patch.offset < end)
        {
            return true;
        }
        self.index
            .samples
            .get(self.sample_cursor)
            .is_some_and(|sample| sample.offset < end)
    }

    /// Advances over a verified-clear contiguous range without modifying its bytes.
    /// Rejects ranges that overlap metadata patches or encrypted samples.
    pub fn advance_clear(&mut self, len: usize) -> io::Result<()> {
        if len == 0 {
            return Ok(());
        }
        let start = self.position;
        let end = start
            .checked_add(len as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "stream range overflow"))?;
        if end > self.index.file_length {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "stream chunk exceeds indexed media length",
            ));
        }

        let mut patch_cursor = self.patch_cursor;
        while let Some(patch) = self.index.metadata_patches.get(patch_cursor) {
            let patch_end = patch
                .offset
                .checked_add(patch.bytes.len() as u64)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "patch end overflow"))?;
            if patch_end <= start {
                patch_cursor += 1;
                continue;
            }
            if patch.offset < end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "clear stream chunk overlaps metadata patch",
                ));
            }
            break;
        }

        let mut sample_cursor = self.sample_cursor;
        while let Some(sample) = self.index.samples.get(sample_cursor) {
            let sample_end = sample
                .offset
                .checked_add(sample.size)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sample end overflow"))?;
            if sample_end <= start {
                sample_cursor += 1;
                continue;
            }
            if sample.offset < end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "clear stream chunk overlaps encrypted sample",
                ));
            }
            break;
        }

        self.patch_cursor = patch_cursor;
        self.sample_cursor = sample_cursor;
        self.position = end;
        Ok(())
    }

    /// Transforms the next contiguous chunk in place and advances its absolute offset.
    pub fn transform_chunk(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let start = self.position;
        let end = start
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "stream range overflow"))?;
        if end > self.index.file_length {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "stream chunk exceeds indexed media length",
            ));
        }

        while let Some(patch) = self.index.metadata_patches.get(self.patch_cursor) {
            let patch_end = patch
                .offset
                .checked_add(patch.bytes.len() as u64)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "patch end overflow"))?;
            if patch_end <= start {
                self.patch_cursor += 1;
                continue;
            }
            if patch.offset >= end {
                break;
            }
            let overlap_start = patch.offset.max(start);
            let overlap_end = patch_end.min(end);
            let output_start = usize::try_from(overlap_start - start)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "patch output offset"))?;
            let output_end = usize::try_from(overlap_end - start)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "patch output end"))?;
            let patch_start = usize::try_from(overlap_start - patch.offset)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "patch input offset"))?;
            let patch_src_end = usize::try_from(overlap_end - patch.offset)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "patch input end"))?;
            bytes[output_start..output_end]
                .copy_from_slice(&patch.bytes[patch_start..patch_src_end]);
            if patch_end <= end {
                self.patch_cursor += 1;
            } else {
                break;
            }
        }

        while let Some(sample) = self.index.samples.get(self.sample_cursor) {
            let sample_end = sample
                .offset
                .checked_add(sample.size)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sample end overflow"))?;
            if sample_end <= start {
                self.sample_cursor += 1;
                continue;
            }
            if sample.offset >= end {
                break;
            }
            let overlap_start = sample.offset.max(start);
            let overlap_end = sample_end.min(end);
            if overlap_start < overlap_end {
                let output_start = usize::try_from(overlap_start - start).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "sample output offset")
                })?;
                let output_end = usize::try_from(overlap_end - start)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "sample output end"))?;
                decrypt_sample_overlap(
                    self.cipher.as_ref(),
                    sample,
                    overlap_start,
                    &mut bytes[output_start..output_end],
                )?;
            }
            if sample_end <= end {
                self.sample_cursor += 1;
            } else {
                break;
            }
        }
        self.position = end;
        Ok(())
    }
}

/// A length-preserving MP4 view with optional CENC decryption and metadata normalization.
pub struct CencMp4Reader<R> {
    source: BufReader<R>,
    index: Arc<CencMp4Index>,
    _key: Option<Zeroizing<[u8; AES_BLOCK_BYTES]>>,
    cipher: Option<Aes128>,
    position: u64,
    source_position: Option<u64>,
}

impl<R: Read + Seek> CencMp4Reader<R> {
    pub fn new(source: R, key: &[u8; AES_BLOCK_BYTES]) -> Result<Self, MediaError> {
        let mut source = BufReader::with_capacity(STREAM_BUFFER_BYTES, source);
        let index = Arc::new(CencMp4Index::build_from_reader(&mut source, false)?);
        source.seek(SeekFrom::Start(0))?;
        let cipher = Aes128::new_from_slice(key)
            .map_err(|_| MediaError::InvalidInput("AES-128 key must be 16 bytes"))?;
        Ok(Self {
            source,
            index,
            _key: Some(Zeroizing::new(*key)),
            cipher: Some(cipher),
            position: 0,
            source_position: Some(0),
        })
    }

    pub fn from_index(source: R, index: Arc<CencMp4Index>, key: &[u8; AES_BLOCK_BYTES]) -> Self {
        let cipher = Aes128::new_from_slice(key).ok();
        Self {
            source: BufReader::with_capacity(STREAM_BUFFER_BYTES, source),
            index,
            _key: Some(Zeroizing::new(*key)),
            cipher,
            position: 0,
            source_position: None,
        }
    }

    /// Creates a metadata-only reader for an index with no protected samples.
    pub fn from_clear_index(source: R, index: Arc<CencMp4Index>) -> Result<Self, MediaError> {
        if index.has_encrypted_samples() || index.has_protected_tracks() {
            return Err(MediaError::InvalidInput(
                "clear MP4 reader cannot open encrypted samples or protected tracks",
            ));
        }
        Ok(Self {
            source: BufReader::with_capacity(STREAM_BUFFER_BYTES, source),
            index,
            _key: None,
            cipher: None,
            position: 0,
            source_position: None,
        })
    }

    pub fn len(&self) -> u64 {
        self.index.file_length
    }
    pub fn is_empty(&self) -> bool {
        self.index.file_length == 0
    }
    pub fn encrypted_sample_count(&self) -> usize {
        self.index.samples.len()
    }

    fn decrypt_overlap(
        &self,
        sample: &EncryptedSample,
        absolute_start: u64,
        bytes: &mut [u8],
    ) -> io::Result<()> {
        decrypt_sample_overlap(self.cipher.as_ref(), sample, absolute_start, bytes)
    }
}

fn decrypt_sample_overlap(
    cipher: Option<&Aes128>,
    sample: &EncryptedSample,
    absolute_start: u64,
    bytes: &mut [u8],
) -> io::Result<()> {
    let relative_start = absolute_start
        .checked_sub(sample.offset)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sample offset underflow"))?;
    let relative_end = relative_start
        .checked_add(bytes.len() as u64)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sample range overflow"))?;
    let cipher = cipher.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "missing key for encrypted MP4 sample",
        )
    })?;

    if sample.encryption.subsamples.is_empty() {
        CencCipher::apply_with_aes128(cipher, &sample.encryption.iv, relative_start, bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        return Ok(());
    }

    let mut sample_cursor = 0u64;
    let mut cipher_cursor = 0u64;
    for subsample in &sample.encryption.subsamples {
        let clear_end = sample_cursor
            .checked_add(u64::from(subsample.clear_bytes))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "subsample offset overflow")
            })?;
        let encrypted_end = clear_end
            .checked_add(u64::from(subsample.encrypted_bytes))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "subsample end overflow"))?;
        let overlap_start = relative_start.max(clear_end);
        let overlap_end = relative_end.min(encrypted_end);
        if overlap_start < overlap_end {
            let output_start = usize::try_from(overlap_start - relative_start).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "buffer offset overflow")
            })?;
            let output_end = usize::try_from(overlap_end - relative_start)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "buffer end overflow"))?;
            let cipher_offset = cipher_cursor
                .checked_add(overlap_start - clear_end)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "cipher offset overflow")
                })?;
            CencCipher::apply_with_aes128(
                cipher,
                &sample.encryption.iv,
                cipher_offset,
                &mut bytes[output_start..output_end],
            )
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        }
        sample_cursor = encrypted_end;
        cipher_cursor = cipher_cursor
            .checked_add(u64::from(subsample.encrypted_bytes))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "cipher length overflow"))?;
    }
    Ok(())
}

impl<R: Read + Seek> Read for CencMp4Reader<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.index.is_lazy() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "lazy CENC index must be resolved via index_for_range before reading",
            ));
        }
        if output.is_empty() || self.position >= self.index.file_length {
            return Ok(0);
        }
        let remaining = self.index.file_length - self.position;
        let count = output
            .len()
            .min(DEFAULT_MAX_CHUNK_BYTES)
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let end = self
            .position
            .checked_add(count as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "media range overflow"))?;
        if self.source_position != Some(self.position) {
            self.source_position = None;
            self.source.seek(SeekFrom::Start(self.position))?;
        }
        self.source_position = None;
        self.source.read_exact(&mut output[..count])?;
        self.source_position = Some(end);
        apply_metadata_patches(
            &self.index.metadata_patches,
            self.position,
            end,
            &mut output[..count],
        )?;
        let first = self
            .index
            .samples
            .partition_point(|sample| sample.offset.saturating_add(sample.size) <= self.position);
        for sample in &self.index.samples[first..] {
            if sample.offset >= end {
                break;
            }
            let sample_end = sample
                .offset
                .checked_add(sample.size)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sample end overflow"))?;
            let overlap_start = sample.offset.max(self.position);
            let overlap_end = sample_end.min(end);
            if overlap_start >= overlap_end {
                continue;
            }
            let output_start = usize::try_from(overlap_start - self.position).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "output offset overflow")
            })?;
            let output_end = usize::try_from(overlap_end - self.position).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "output offset overflow")
            })?;
            self.decrypt_overlap(sample, overlap_start, &mut output[output_start..output_end])?;
        }
        self.position = end;
        Ok(count)
    }
}

impl<R: Read + Seek> Seek for CencMp4Reader<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(value) => i128::from(value),
            SeekFrom::Current(delta) => i128::from(self.position) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.index.file_length) + i128::from(delta),
        };
        if target < 0 || target > i128::from(self.index.file_length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "media seek out of bounds",
            ));
        }
        self.position = u64::try_from(target)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "media seek out of bounds"))?;
        Ok(self.position)
    }
}

fn push_absolute_box_type_patch(
    patches: &mut Vec<MetadataPatch>,
    box_offset: u64,
    replacement: [u8; 4],
) -> Result<(), MediaError> {
    let offset = box_offset.checked_add(4).ok_or(MediaError::OutOfBounds)?;
    patches.push(MetadataPatch {
        offset,
        bytes: replacement.to_vec(),
    });
    Ok(())
}

fn push_relative_box_type_patch(
    patches: &mut Vec<MetadataPatch>,
    base_offset: u64,
    relative_box_offset: usize,
    replacement: [u8; 4],
) -> Result<(), MediaError> {
    let relative = u64::try_from(relative_box_offset).map_err(|_| MediaError::OutOfBounds)?;
    let absolute = base_offset
        .checked_add(relative)
        .ok_or(MediaError::OutOfBounds)?;
    push_absolute_box_type_patch(patches, absolute, replacement)
}

fn push_relative_byte_patch(
    patches: &mut Vec<MetadataPatch>,
    base_offset: u64,
    relative_offset: usize,
    replacement: u8,
) -> Result<(), MediaError> {
    let relative = u64::try_from(relative_offset).map_err(|_| MediaError::OutOfBounds)?;
    let absolute = base_offset
        .checked_add(relative)
        .ok_or(MediaError::OutOfBounds)?;
    patches.push(MetadataPatch {
        offset: absolute,
        bytes: vec![replacement],
    });
    Ok(())
}

fn validate_metadata_patches(
    patches: &mut [MetadataPatch],
    file_length: u64,
) -> Result<(), MediaError> {
    patches.sort_by_key(|patch| patch.offset);
    let mut previous_end = 0u64;
    for patch in patches {
        let patch_len = u64::try_from(patch.bytes.len()).map_err(|_| MediaError::OutOfBounds)?;
        if patch_len == 0 {
            return Err(MediaError::InvalidBox("empty MP4 metadata patch"));
        }
        let end = patch
            .offset
            .checked_add(patch_len)
            .ok_or(MediaError::OutOfBounds)?;
        if patch.offset < previous_end || end > file_length {
            return Err(MediaError::InvalidBox(
                "metadata rewrite ranges overlap or exceed the media source",
            ));
        }
        previous_end = end;
    }
    Ok(())
}

fn apply_metadata_patches(
    patches: &[MetadataPatch],
    range_start: u64,
    range_end: u64,
    output: &mut [u8],
) -> io::Result<()> {
    let first = patches.partition_point(|patch| {
        patch.offset.saturating_add(patch.bytes.len() as u64) <= range_start
    });
    for patch in &patches[first..] {
        if patch.offset >= range_end {
            break;
        }
        let patch_end = patch
            .offset
            .checked_add(patch.bytes.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "metadata patch overflow"))?;
        let overlap_start = patch.offset.max(range_start);
        let overlap_end = patch_end.min(range_end);
        if overlap_start >= overlap_end {
            continue;
        }
        let output_start = usize::try_from(overlap_start - range_start).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "metadata output offset overflow",
            )
        })?;
        let output_end = usize::try_from(overlap_end - range_start).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "metadata output offset overflow",
            )
        })?;
        let patch_start = usize::try_from(overlap_start - patch.offset).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "metadata patch offset overflow")
        })?;
        let patch_end = usize::try_from(overlap_end - patch.offset).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "metadata patch offset overflow")
        })?;
        output[output_start..output_end].copy_from_slice(&patch.bytes[patch_start..patch_end]);
    }
    Ok(())
}

fn ranges_overlap(left_start: u64, left_end: u64, right: &std::ops::Range<u64>) -> bool {
    left_start < right.end && right.start < left_end
}

fn fragment_overlaps_range(
    fragment: &LazyFragmentDescriptor,
    range: &std::ops::Range<u64>,
) -> bool {
    let fragment_end = fragment.offset.saturating_add(fragment.header.size);
    ranges_overlap(fragment.offset, fragment_end, range)
        || fragment
            .media_ranges
            .iter()
            .any(|media_range| ranges_overlap(media_range.start, media_range.end, range))
}

fn estimate_fragment_index_bytes(samples: &[EncryptedSample], patches: &[MetadataPatch]) -> usize {
    let sample_bytes = samples.iter().fold(0usize, |total, sample| {
        total
            .saturating_add(std::mem::size_of::<EncryptedSample>())
            .saturating_add(sample.encryption.iv.len())
            .saturating_add(sample.encryption.subsamples.len().saturating_mul(16))
    });
    patches.iter().fold(sample_bytes, |total, patch| {
        total
            .saturating_add(std::mem::size_of::<MetadataPatch>())
            .saturating_add(patch.bytes.len())
    })
}

/// Reads only top-level headers until the first moof after moov. moof payloads
/// remain unread until a requested byte range intersects the fragment.
fn scan_lazy_top_level_metadata<R: Read + Seek>(
    source: &mut R,
    file_length: u64,
) -> Result<(TopLevelMetadata, u64, usize, bool), MediaError> {
    let mut cursor = 0u64;
    let mut moov = None;
    let mut media_ranges = Vec::new();
    let mut top_level_pssh_offsets = Vec::new();
    let mut sidx_segments = Vec::new();
    let mut top_level_count = 0usize;
    let mut moof_before_moov = false;

    while cursor < file_length {
        top_level_count = top_level_count
            .checked_add(1)
            .ok_or(MediaError::LimitExceeded("top-level box count overflow"))?;
        if top_level_count > MAX_TOP_LEVEL_BOXES {
            return Err(MediaError::LimitExceeded("top-level box count"));
        }
        let header = read_box_header(source, cursor, file_length)?;
        if header.kind == *b"moof" && moov.is_some() {
            // The first post-moov fragment is the next scan cursor, not a parsed box.
            top_level_count = top_level_count.saturating_sub(1);
            break;
        }
        if header.kind == *b"moof" && moov.is_none() {
            moof_before_moov = true;
        }
        let box_end = cursor
            .checked_add(header.size)
            .ok_or(MediaError::OutOfBounds)?;
        match &header.kind {
            b"moov" => {
                if moov.is_some() {
                    return Err(MediaError::InvalidBox("multiple moov boxes"));
                }
                moov = Some((
                    cursor,
                    read_box_bytes(source, cursor, header, MAX_METADATA_BOX_BYTES)?,
                ));
            }
            b"sidx" if moov.is_some() && sidx_segments.is_empty() => {
                if let Ok(sidx_bytes) =
                    read_box_bytes(source, cursor, header, MAX_FRAGMENT_BOX_BYTES)
                {
                    if let Some(parsed) = parse_sidx_segments(&sidx_bytes, cursor, file_length) {
                        sidx_segments = parsed;
                    }
                }
            }
            b"pssh" => {
                if top_level_pssh_offsets.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("pssh box count"));
                }
                top_level_pssh_offsets.push(cursor);
            }
            b"mdat" => {
                if media_ranges.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("mdat box count"));
                }
                let start = cursor
                    .checked_add(header.header_size)
                    .ok_or(MediaError::OutOfBounds)?;
                media_ranges.push(start..box_end);
            }
            _ => {}
        }
        cursor = box_end;
    }

    let (moov_offset, moov_bytes) = moov.ok_or(MediaError::InvalidBox("missing moov box"))?;
    Ok((
        TopLevelMetadata {
            moov_offset,
            moov_bytes,
            media_ranges,
            top_level_pssh_offsets,
            moof_boxes: Vec::new(),
            sidx_segments,
        },
        cursor,
        top_level_count,
        moof_before_moov,
    ))
}

/// Advances top-level headers without holding the shared metadata mutex during I/O.
fn scan_lazy_fragment_headers_unlocked<R: Read + Seek>(
    source: &mut R,
    shared_state: &Mutex<LazyFragmentState>,
    file_length: u64,
    requested_range: &std::ops::Range<u64>,
) -> Result<(), MediaError> {
    loop {
        let offset = {
            let mut state = match shared_state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.reached_eof {
                break;
            }
            let current_overlaps = state.current_fragment.is_some_and(|index| {
                fragment_overlaps_range(&state.fragments[index], requested_range)
            });
            if state.scan_cursor >= requested_range.end && !current_overlaps {
                break;
            }
            if state.scan_cursor >= file_length {
                state.reached_eof = true;
                if let Some(index) = state.current_fragment.take() {
                    state.fragments[index].complete = true;
                }
                break;
            }
            if state.top_level_count >= MAX_TOP_LEVEL_BOXES {
                return Err(MediaError::LimitExceeded("top-level box count"));
            }
            state.scan_cursor
        };

        let header = read_box_header(source, offset, file_length)?;
        let box_end = offset
            .checked_add(header.size)
            .ok_or(MediaError::OutOfBounds)?;

        let mut state = match shared_state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if state.scan_cursor != offset {
            continue;
        }
        state.top_level_count = state
            .top_level_count
            .checked_add(1)
            .ok_or(MediaError::LimitExceeded("top-level box count overflow"))?;
        if state.top_level_count > MAX_TOP_LEVEL_BOXES {
            return Err(MediaError::LimitExceeded("top-level box count"));
        }

        match &header.kind {
            b"moof" => {
                if let Some(previous) = state.current_fragment.take() {
                    state.fragments[previous].complete = true;
                }
                if state.fragments.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("fragment count"));
                }
                let index = state.fragments.len();
                state.fragments.push(LazyFragmentDescriptor {
                    offset,
                    header,
                    media_ranges: Vec::new(),
                    complete: false,
                    cached: None,
                });
                state.current_fragment = Some(index);
            }
            b"mdat" => {
                if state.media_ranges.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("mdat box count"));
                }
                let media_start = offset
                    .checked_add(header.header_size)
                    .ok_or(MediaError::OutOfBounds)?;
                let media_range = media_start..box_end;
                state.media_ranges.push(media_range.clone());
                if let Some(index) = state.current_fragment {
                    state.fragments[index].media_ranges.push(media_range);
                }
            }
            b"pssh" => {
                if state.top_level_pssh_offsets.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("pssh box count"));
                }
                state.top_level_pssh_offsets.push(offset);
            }
            _ => {}
        }
        state.scan_cursor = box_end;
        if state.scan_cursor >= file_length {
            state.reached_eof = true;
            if let Some(index) = state.current_fragment.take() {
                state.fragments[index].complete = true;
            }
            break;
        }
    }
    Ok(())
}

fn validated_sidx_segments(segments: Vec<SidxSegment>, scan_cursor: u64) -> Vec<SidxSegment> {
    if segments
        .first()
        .is_some_and(|first| first.start == scan_cursor)
    {
        segments
    } else {
        // The first reference must begin exactly where linear scanning paused.
        // Any gap/overlap means the index cannot prove complete media coverage.
        Vec::new()
    }
}

fn parse_sidx_segments(
    bytes: &[u8],
    sidx_offset: u64,
    file_length: u64,
) -> Option<Vec<SidxSegment>> {
    let header = parse_box_header_slice(bytes, 0, bytes.len()).ok()?;
    let header_size = usize::try_from(header.header_size).ok()?;
    let payload = bytes.get(header_size..)?;
    let version = *payload.first()?;
    let (first_offset, mut cursor) = match version {
        0 => (u64::from(read_u32(payload.get(16..20)?).ok()?), 20usize),
        1 => (read_u64(payload.get(20..28)?).ok()?, 28usize),
        _ => return None,
    };
    let count_bytes = payload.get(cursor.checked_add(2)?..cursor.checked_add(4)?)?;
    let ref_count = usize::from(u16::from_be_bytes([count_bytes[0], count_bytes[1]]));
    cursor = cursor.checked_add(4)?;
    if ref_count == 0 || ref_count > MAX_FRAGMENTS {
        return None;
    }
    let expected_bytes = ref_count.checked_mul(12)?;
    if payload.len().checked_sub(cursor) != Some(expected_bytes) {
        return None;
    }
    let mut position = sidx_offset
        .checked_add(header.size)?
        .checked_add(first_offset)?;
    let mut segments = Vec::with_capacity(ref_count);
    for _ in 0..ref_count {
        let word0 = read_u32(payload.get(cursor..cursor.checked_add(4)?)?).ok()?;
        if (word0 >> 31) != 0 {
            return None;
        }
        let ref_size = u64::from(word0 & 0x7fff_ffff);
        if ref_size < 8 {
            return None;
        }
        let end = position.checked_add(ref_size)?;
        if end > file_length {
            return None;
        }
        segments.push(SidxSegment {
            start: position,
            end,
            scanned: false,
        });
        position = end;
        cursor = cursor.checked_add(12)?;
    }
    Some(segments)
}

struct ScannedSidxSubsegment {
    fragments: Vec<LazyFragmentDescriptor>,
    media_ranges: Vec<std::ops::Range<u64>>,
    top_level_pssh_offsets: Vec<u64>,
    box_count: usize,
}

fn scan_sidx_subsegment<R: Read + Seek>(
    source: &mut R,
    start: u64,
    end: u64,
    file_length: u64,
) -> Result<ScannedSidxSubsegment, MediaError> {
    let mut cursor = start;
    let mut fragments: Vec<LazyFragmentDescriptor> = Vec::new();
    let mut media_ranges = Vec::new();
    let mut top_level_pssh_offsets = Vec::new();
    let mut box_count = 0usize;
    while cursor < end {
        box_count = box_count
            .checked_add(1)
            .ok_or(MediaError::LimitExceeded("top-level box count overflow"))?;
        if box_count > MAX_TOP_LEVEL_BOXES {
            return Err(MediaError::LimitExceeded("top-level box count"));
        }
        let header = read_box_header(source, cursor, file_length)?;
        let box_end = cursor
            .checked_add(header.size)
            .ok_or(MediaError::OutOfBounds)?;
        if box_end > end {
            return Err(MediaError::InvalidBox("sidx subsegment box exceeds bounds"));
        }
        match &header.kind {
            b"moof" => {
                if let Some(previous) = fragments.last_mut() {
                    previous.complete = true;
                }
                if fragments.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("fragment count"));
                }
                fragments.push(LazyFragmentDescriptor {
                    offset: cursor,
                    header,
                    media_ranges: Vec::new(),
                    complete: false,
                    cached: None,
                });
            }
            b"mdat" => {
                let Some(current) = fragments.last_mut() else {
                    return Err(MediaError::InvalidBox(
                        "sidx subsegment mdat has no preceding moof",
                    ));
                };
                if media_ranges.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("mdat box count"));
                }
                let media_start = cursor
                    .checked_add(header.header_size)
                    .ok_or(MediaError::OutOfBounds)?;
                let media_range = media_start..box_end;
                media_ranges.push(media_range.clone());
                current.media_ranges.push(media_range);
            }
            b"pssh" => {
                if top_level_pssh_offsets.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("pssh box count"));
                }
                top_level_pssh_offsets.push(cursor);
            }
            _ => {}
        }
        cursor = box_end;
    }
    if let Some(last) = fragments.last_mut() {
        last.complete = true;
    }
    Ok(ScannedSidxSubsegment {
        fragments,
        media_ranges,
        top_level_pssh_offsets,
        box_count,
    })
}

fn scan_top_level_metadata<R: Read + Seek>(
    source: &mut R,
    file_length: u64,
    allow_clear_media: bool,
) -> Result<TopLevelMetadata, MediaError> {
    let mut cursor = 0u64;
    let mut moov = None;
    let mut media_ranges = Vec::new();
    let mut top_level_pssh_offsets = Vec::new();
    let mut moof_boxes = Vec::new();
    let mut top_level_count = 0usize;

    while cursor < file_length {
        top_level_count = top_level_count
            .checked_add(1)
            .ok_or(MediaError::LimitExceeded("top-level box count overflow"))?;
        if top_level_count > MAX_TOP_LEVEL_BOXES {
            return Err(MediaError::LimitExceeded("top-level box count"));
        }
        let header = read_box_header(source, cursor, file_length)?;
        let box_end = cursor
            .checked_add(header.size)
            .ok_or(MediaError::OutOfBounds)?;
        match &header.kind {
            b"moov" => {
                if moov.is_some() {
                    return Err(MediaError::InvalidBox("multiple moov boxes"));
                }
                moov = Some((
                    cursor,
                    read_box_bytes(source, cursor, header, MAX_METADATA_BOX_BYTES)?,
                ));
            }
            b"moof" if !allow_clear_media => {
                if moof_boxes.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("fragment count"));
                }
                moof_boxes.push((cursor, header));
            }
            b"pssh" => {
                if top_level_pssh_offsets.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("pssh box count"));
                }
                top_level_pssh_offsets.push(cursor);
            }
            b"mdat" => {
                if media_ranges.len() >= MAX_FRAGMENTS {
                    return Err(MediaError::LimitExceeded("mdat box count"));
                }
                let start = cursor
                    .checked_add(header.header_size)
                    .ok_or(MediaError::OutOfBounds)?;
                media_ranges.push(start..box_end);
            }
            _ => {}
        }
        cursor = box_end;
        // A clear-media reader has no sample index to validate. Once both moov and
        // one mdat are known, later fragmented-media headers cannot affect the
        // metadata patch plan, so stop issuing serial Range reads for every moof.
        if allow_clear_media && moov.is_some() && !media_ranges.is_empty() {
            break;
        }
    }

    let (moov_offset, moov_bytes) = moov.ok_or(MediaError::InvalidBox("missing moov box"))?;
    if media_ranges.is_empty() {
        return Err(MediaError::InvalidBox("MP4 has no media data box"));
    }
    Ok(TopLevelMetadata {
        moov_offset,
        moov_bytes,
        media_ranges,
        top_level_pssh_offsets,
        moof_boxes,
        sidx_segments: Vec::new(),
    })
}

fn read_box_header<R: Read + Seek>(
    source: &mut R,
    offset: u64,
    file_length: u64,
) -> Result<BoxHeader, MediaError> {
    if offset > file_length || file_length - offset < 8 {
        return Err(MediaError::InvalidBox("truncated top-level box header"));
    }
    source.seek(SeekFrom::Start(offset))?;
    let mut fixed = [0u8; 16];
    source.read_exact(&mut fixed[..8])?;
    let size32 = read_u32(&fixed[..4])?;
    let kind: [u8; 4] = fixed[4..8]
        .try_into()
        .map_err(|_| MediaError::InvalidBox("invalid top-level box type"))?;
    let (mut size, mut header_size) = match size32 {
        0 => (file_length - offset, 8u64),
        1 => {
            if file_length - offset < 16 {
                return Err(MediaError::InvalidBox("truncated extended-size box header"));
            }
            source.read_exact(&mut fixed[8..16])?;
            (read_u64(&fixed[8..16])?, 16u64)
        }
        value => (u64::from(value), 8u64),
    };
    if kind == *b"uuid" {
        header_size = header_size.checked_add(16).ok_or(MediaError::OutOfBounds)?;
    }
    if size32 == 0 {
        size = file_length - offset;
    }
    if size < header_size || size > file_length - offset {
        return Err(MediaError::InvalidBox("invalid top-level box size"));
    }
    Ok(BoxHeader {
        kind,
        size,
        header_size,
    })
}

fn read_box_bytes<R: Read + Seek>(
    source: &mut R,
    offset: u64,
    header: BoxHeader,
    limit: usize,
) -> Result<Vec<u8>, MediaError> {
    let length =
        usize::try_from(header.size).map_err(|_| MediaError::LimitExceeded("metadata box size"))?;
    if length > limit {
        return Err(MediaError::LimitExceeded("metadata box size"));
    }
    let mut bytes = vec![0u8; length];
    source.seek(SeekFrom::Start(offset))?;
    source.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn parse_movie_metadata<R: Read + Seek>(
    source: &mut R,
    bytes: &[u8],
    moov: &crate::BoxInfo,
    moov_offset: u64,
    file_length: u64,
) -> Result<ParsedMovieMetadata, MediaError> {
    let mut tracks = HashMap::new();
    let mut metadata_patches = Vec::new();
    for trak in moov.children.iter().filter(|node| node.kind == *b"trak") {
        let track = parse_track(bytes, trak, moov_offset, &mut metadata_patches)?;
        if tracks.insert(track.track_id, track).is_some() {
            return Err(MediaError::InvalidBox("duplicate MP4 track ID"));
        }
    }
    if tracks.is_empty() {
        return Err(MediaError::InvalidBox("moov contains no tracks"));
    }
    if tracks.values().any(|track| track.protection.is_some()) {
        for child in &moov.children {
            if child.kind == *b"pssh" {
                push_relative_box_type_patch(
                    &mut metadata_patches,
                    moov_offset,
                    child.offset,
                    *b"free",
                )?;
            }
        }
    }

    if let Some(mvex) = unique_child(moov, *b"mvex")? {
        let mut seen = HashMap::new();
        for trex in mvex.children.iter().filter(|node| node.kind == *b"trex") {
            let value = box_payload(bytes, trex)?;
            if value.len() != 24 || value[0] != 0 || read_u24(&value[1..4])? != 0 {
                return Err(MediaError::InvalidBox("invalid trex full-box payload"));
            }
            let track_id = read_u32(&value[4..8])?;
            let defaults = TrackDefaults {
                description_index: usize::try_from(read_u32(&value[8..12])?)
                    .map_err(|_| MediaError::OutOfBounds)?,
                sample_size: read_u32(&value[16..20])?,
            };
            if defaults.description_index == 0 {
                return Err(MediaError::InvalidBox(
                    "trex has zero sample description index",
                ));
            }
            if seen.insert(track_id, ()).is_some() {
                return Err(MediaError::InvalidBox("duplicate trex track defaults"));
            }
            let track = tracks
                .get_mut(&track_id)
                .ok_or(MediaError::InvalidBox("trex references an unknown track"))?;
            track.defaults = defaults;
        }
    }

    let mut samples = Vec::new();
    let mut common_protection: Option<CencProtectionInfo> = None;
    for track in tracks.values() {
        if let Some(protection) = &track.protection {
            if common_protection
                .as_ref()
                .is_some_and(|value| !same_cenc_key(value, protection))
            {
                return Err(MediaError::InvalidBox(
                    "protected tracks do not share one CENC default key and IV policy",
                ));
            }
            common_protection = Some(protection.clone());
        }
    }

    for trak in moov.children.iter().filter(|node| node.kind == *b"trak") {
        let track_id = parse_track_id(bytes, trak)?;
        let track = tracks
            .get(&track_id)
            .ok_or(MediaError::InvalidBox("track metadata disappeared"))?;
        let Some(protection) = &track.protection else {
            continue;
        };
        let Some(stbl) = find_track_stbl(trak) else {
            return Err(MediaError::InvalidBox(
                "protected track has no sample table",
            ));
        };

        let stsz = unique_child(stbl, *b"stsz")?;
        let stsc = unique_child(stbl, *b"stsc")?;
        let stco = unique_child(stbl, *b"stco")?;
        let co64 = unique_child(stbl, *b"co64")?;
        let chunk_box = match (stco, co64) {
            (Some(_), Some(_)) => {
                return Err(MediaError::InvalidBox("stbl contains both stco and co64"));
            }
            (Some(value), None) | (None, Some(value)) => Some(value),
            (None, None) => None,
        };
        let table_presence = [stsz.is_some(), stsc.is_some(), chunk_box.is_some()];
        if table_presence.iter().all(|present| !present) {
            continue;
        }
        if table_presence.iter().any(|present| !present) {
            return Err(MediaError::InvalidBox(
                "incomplete progressive sample table",
            ));
        }
        reject_sample_group_overrides(bytes, stbl)?;

        let sample_sizes = parse_stsz(bytes, stsz.ok_or(MediaError::InvalidBox("missing stsz"))?)?;
        if sample_sizes.is_empty() {
            continue;
        }
        let chunk_offsets = parse_chunk_offsets(
            bytes,
            chunk_box.ok_or(MediaError::InvalidBox("missing stco/co64"))?,
        )?;
        let chunk_map = parse_stsc(bytes, stsc.ok_or(MediaError::InvalidBox("missing stsc"))?)?;
        if chunk_map.first().map(|item| item.0) != Some(1) {
            return Err(MediaError::InvalidBox("stsc must begin at chunk one"));
        }
        let mut chunk_sample_counts = Vec::with_capacity(chunk_offsets.len());
        let mut map_index_for_counts = 0usize;
        for chunk_number in 1..=chunk_offsets.len() {
            while map_index_for_counts + 1 < chunk_map.len()
                && chunk_map[map_index_for_counts + 1].0 <= chunk_number
            {
                map_index_for_counts += 1;
            }
            let (first_chunk, samples_per_chunk, _) = *chunk_map
                .get(map_index_for_counts)
                .ok_or(MediaError::InvalidBox("stsc does not map all chunks"))?;
            if first_chunk > chunk_number {
                return Err(MediaError::InvalidBox("invalid stsc first_chunk"));
            }
            chunk_sample_counts.push(samples_per_chunk as usize);
        }
        let encryption_entries = resolve_cenc_sample_entries(
            source,
            bytes,
            stbl,
            moov_offset,
            0,
            file_length,
            protection,
            sample_sizes.len(),
            Some(&chunk_sample_counts),
            &mut metadata_patches,
        )?;

        let mut sample_index = 0usize;
        let mut map_index = 0usize;
        if chunk_map.first().map(|item| item.0) != Some(1) {
            return Err(MediaError::InvalidBox("stsc must begin at chunk one"));
        }
        for (chunk_index, chunk_offset) in chunk_offsets.iter().enumerate() {
            let chunk_number = chunk_index + 1;
            while map_index + 1 < chunk_map.len() && chunk_map[map_index + 1].0 <= chunk_number {
                map_index += 1;
            }
            let (first_chunk, samples_per_chunk, description_index) = *chunk_map
                .get(map_index)
                .ok_or(MediaError::InvalidBox("stsc does not map all chunks"))?;
            if first_chunk > chunk_number {
                return Err(MediaError::InvalidBox("invalid stsc first_chunk"));
            }
            let description_protection = track.protection_for(description_index)?;
            if !description_protection
                .is_some_and(|value| same_track_encryption_policy(value, protection))
            {
                return Err(MediaError::InvalidBox(
                    "progressive sample description does not match tenc protection",
                ));
            }
            let mut sample_offset = *chunk_offset;
            for _ in 0..samples_per_chunk {
                let size = *sample_sizes
                    .get(sample_index)
                    .ok_or(MediaError::InvalidBox("stsc maps more samples than stsz"))?;
                let encryption = encryption_entries
                    .get(sample_index)
                    .cloned()
                    .ok_or(MediaError::InvalidBox("senc entry is missing"))?;
                validate_subsample_layout(u64::from(size), &encryption)?;
                samples.push(EncryptedSample {
                    offset: sample_offset,
                    size: u64::from(size),
                    encryption,
                });
                sample_offset = sample_offset
                    .checked_add(u64::from(size))
                    .ok_or(MediaError::OutOfBounds)?;
                sample_index = sample_index
                    .checked_add(1)
                    .ok_or(MediaError::LimitExceeded("sample index overflow"))?;
                if sample_index > MAX_SAMPLE_COUNT || samples.len() > MAX_SAMPLE_COUNT {
                    return Err(MediaError::LimitExceeded("sample count"));
                }
            }
            if sample_offset > file_length {
                return Err(MediaError::OutOfBounds);
            }
        }
        if sample_index != sample_sizes.len() {
            return Err(MediaError::InvalidBox(
                "stsc does not cover every stsz sample",
            ));
        }
    }

    Ok(ParsedMovieMetadata {
        tracks,
        samples,
        metadata_patches,
    })
}

fn parse_track(
    bytes: &[u8],
    trak: &crate::BoxInfo,
    moov_offset: u64,
    metadata_patches: &mut Vec<MetadataPatch>,
) -> Result<TrackInfo, MediaError> {
    let track_id = parse_track_id(bytes, trak)?;
    let stbl = find_track_stbl(trak).ok_or(MediaError::InvalidBox("track is missing stbl"))?;
    let stsd =
        unique_child(stbl, *b"stsd")?.ok_or(MediaError::InvalidBox("track is missing stsd"))?;
    let (descriptions, has_encrypted_entry) =
        parse_sample_descriptions(bytes, stsd, moov_offset, metadata_patches)?;
    let has_protected = descriptions.iter().any(Option::is_some);
    if has_protected && descriptions.iter().any(Option::is_none) {
        return Err(MediaError::InvalidBox(
            "mixed protected and unprotected sample descriptions are not supported",
        ));
    }
    let protection = descriptions.iter().flatten().next().cloned();
    if descriptions.iter().flatten().any(|item| {
        protection
            .as_ref()
            .is_some_and(|value| !same_track_encryption_policy(item, value))
    }) {
        return Err(MediaError::InvalidBox(
            "sample descriptions have inconsistent CENC key or IV parameters",
        ));
    }
    Ok(TrackInfo {
        track_id,
        descriptions,
        protection,
        has_encrypted_entry,
        defaults: TrackDefaults::default(),
    })
}

fn parse_track_id(bytes: &[u8], trak: &crate::BoxInfo) -> Result<u32, MediaError> {
    let tkhd =
        unique_child(trak, *b"tkhd")?.ok_or(MediaError::InvalidBox("track is missing tkhd"))?;
    let value = box_payload(bytes, tkhd)?;
    if value.len() < 16 {
        return Err(MediaError::InvalidBox("truncated tkhd payload"));
    }
    let offset = match value[0] {
        0 => 12,
        1 => 20,
        _ => return Err(MediaError::InvalidBox("unsupported tkhd version")),
    };
    read_u32(
        value
            .get(offset..offset + 4)
            .ok_or(MediaError::InvalidBox("missing tkhd track ID"))?,
    )
}

fn find_track_stbl(trak: &crate::BoxInfo) -> Option<&crate::BoxInfo> {
    trak.children
        .iter()
        .find(|node| node.kind == *b"mdia")?
        .children
        .iter()
        .find(|node| node.kind == *b"minf")?
        .children
        .iter()
        .find(|node| node.kind == *b"stbl")
}

fn parse_sample_descriptions(
    bytes: &[u8],
    stsd: &crate::BoxInfo,
    moov_offset: u64,
    metadata_patches: &mut Vec<MetadataPatch>,
) -> Result<(Vec<Option<CencProtectionInfo>>, bool), MediaError> {
    let value = box_payload(bytes, stsd)?;
    if value.len() < 8 || value[0] != 0 || read_u24(&value[1..4])? != 0 {
        return Err(MediaError::InvalidBox("invalid stsd full-box header"));
    }
    let count = usize::try_from(read_u32(&value[4..8])?)
        .map_err(|_| MediaError::LimitExceeded("sample description count"))?;
    if count == 0 || count > 256 {
        return Err(MediaError::LimitExceeded("sample description count"));
    }

    let mut cursor = stsd
        .payload_range
        .start
        .checked_add(8)
        .ok_or(MediaError::OutOfBounds)?;
    let end = stsd.payload_range.end;
    let mut descriptions = Vec::with_capacity(count);
    let mut has_encrypted_entry = false;
    for _ in 0..count {
        let header = parse_box_header_slice(bytes, cursor, end)?;
        let entry_size = usize::try_from(header.size).map_err(|_| MediaError::OutOfBounds)?;
        let header_size =
            usize::try_from(header.header_size).map_err(|_| MediaError::OutOfBounds)?;
        let entry_end = cursor
            .checked_add(entry_size)
            .ok_or(MediaError::OutOfBounds)?;
        let body_start = cursor
            .checked_add(header_size)
            .ok_or(MediaError::OutOfBounds)?;
        let is_encrypted_entry = matches!(&header.kind, b"encv" | b"enca");
        has_encrypted_entry |= is_encrypted_entry;
        let body_prefix = match &header.kind {
            b"encv" | b"hvc1" | b"hev1" => Some(78usize),
            b"enca" => {
                let version_bytes = bytes
                    .get(body_start + 8..body_start + 10)
                    .ok_or(MediaError::InvalidBox("truncated audio sample entry"))?;
                let version = u16::from_be_bytes(
                    version_bytes
                        .try_into()
                        .map_err(|_| MediaError::InvalidBox("invalid audio sample entry"))?,
                );
                match version {
                    0 => Some(28),
                    1 => Some(44),
                    2 => Some(64),
                    _ => {
                        return Err(MediaError::InvalidBox(
                            "unsupported encrypted audio sample entry version",
                        ));
                    }
                }
            }
            _ => None,
        };

        let mut protection = None;
        let mut codec_format = header.kind;
        let mut hvcc_payload_range = None;
        let mut has_sinf = false;
        if let Some(prefix) = body_prefix {
            let child_start = body_start
                .checked_add(prefix)
                .ok_or(MediaError::OutOfBounds)?;
            if child_start > entry_end {
                return Err(MediaError::InvalidBox(
                    "sample entry child boxes are truncated",
                ));
            }
            let mut child_cursor = child_start;
            while child_cursor < entry_end {
                let child = parse_box_header_slice(bytes, child_cursor, entry_end)?;
                let child_size =
                    usize::try_from(child.size).map_err(|_| MediaError::OutOfBounds)?;
                let child_end = child_cursor
                    .checked_add(child_size)
                    .ok_or(MediaError::OutOfBounds)?;
                if child.kind == *b"sinf" {
                    if has_sinf {
                        return Err(MediaError::InvalidBox("duplicate sinf in sample entry"));
                    }
                    has_sinf = true;
                    // A sinf box remains evidence of an encrypted sample entry even when
                    // tenc.default_IsProtected is zero (clear-lead / seig-enabled media).
                    has_encrypted_entry = true;
                    let sinf = bytes
                        .get(child_cursor..child_end)
                        .ok_or(MediaError::InvalidBox("sinf outside sample entry"))?;
                    let parsed = parse_sinf(sinf, &MediaLimits::default())?;
                    codec_format = parsed.original_format;
                    if parsed.is_protected {
                        // Restore the original codec FourCC from frma and hide the
                        // nested CENC sinf tree without changing any atom sizes.
                        push_relative_box_type_patch(
                            metadata_patches,
                            moov_offset,
                            cursor,
                            parsed.original_format,
                        )?;
                        push_relative_box_type_patch(
                            metadata_patches,
                            moov_offset,
                            child_cursor,
                            *b"free",
                        )?;
                        protection = Some(parsed);
                    }
                }
                if child.kind == *b"hvcC" {
                    if hvcc_payload_range.is_some() {
                        return Err(MediaError::InvalidBox("duplicate hvcC in sample entry"));
                    }
                    let child_header_size =
                        usize::try_from(child.header_size).map_err(|_| MediaError::OutOfBounds)?;
                    let payload_start = child_cursor
                        .checked_add(child_header_size)
                        .ok_or(MediaError::OutOfBounds)?;
                    hvcc_payload_range = Some((payload_start, child_end));
                }
                child_cursor = child_end;
            }
        }
        if is_encrypted_entry && !has_sinf {
            return Err(MediaError::InvalidBox(
                "encrypted sample entry is missing sinf",
            ));
        }
        if has_sinf && protection.is_none() {
            return Err(MediaError::InvalidBox(
                "clear-lead CENC sample entries are not supported",
            ));
        }
        // Do not normalize hvcC inside an encv/enca or sinf-bearing entry unless
        // tenc explicitly declares it protected and the CENC reader can own it.
        // A clear-lead entry (is_protected=0) may later be encrypted by seig.
        if (codec_format == *b"hvc1" || codec_format == *b"hev1")
            && ((!is_encrypted_entry && !has_sinf) || protection.is_some())
        {
            if let Some((payload_start, payload_end)) = hvcc_payload_range {
                let payload = bytes
                    .get(payload_start..payload_end)
                    .ok_or(MediaError::InvalidBox("hvcC payload outside sample entry"))?;
                if let Some(patches) = crate::hevc::level_patches(payload) {
                    for (relative, value) in patches {
                        let absolute_relative = payload_start
                            .checked_add(relative)
                            .ok_or(MediaError::OutOfBounds)?;
                        push_relative_byte_patch(
                            metadata_patches,
                            moov_offset,
                            absolute_relative,
                            value,
                        )?;
                    }
                }
            }
        }
        descriptions.push(protection);
        cursor = entry_end;
    }
    if cursor != end {
        return Err(MediaError::InvalidBox("stsd contains trailing bytes"));
    }
    Ok((descriptions, has_encrypted_entry))
}

fn parse_stsz(bytes: &[u8], info: &crate::BoxInfo) -> Result<Vec<u32>, MediaError> {
    let value = box_payload(bytes, info)?;
    if value.len() < 12 || value[0] != 0 || read_u24(&value[1..4])? != 0 {
        return Err(MediaError::InvalidBox("invalid stsz full-box header"));
    }
    let fixed_size = read_u32(&value[4..8])?;
    let count = usize::try_from(read_u32(&value[8..12])?)
        .map_err(|_| MediaError::LimitExceeded("stsz sample count"))?;
    if count > MAX_SAMPLE_COUNT {
        return Err(MediaError::LimitExceeded("stsz sample count"));
    }
    if fixed_size != 0 {
        if value.len() != 12 {
            return Err(MediaError::InvalidBox(
                "stsz fixed-size table has trailing bytes",
            ));
        }
        return Ok(vec![fixed_size; count]);
    }
    let table_bytes = count.checked_mul(4).ok_or(MediaError::OutOfBounds)?;
    if value.len().checked_sub(12) != Some(table_bytes) {
        return Err(MediaError::InvalidBox("invalid stsz sample-size table"));
    }
    (0..count)
        .map(|index| read_u32(&value[12 + index * 4..16 + index * 4]))
        .collect()
}

fn parse_chunk_offsets(bytes: &[u8], info: &crate::BoxInfo) -> Result<Vec<u64>, MediaError> {
    let value = box_payload(bytes, info)?;
    if value.len() < 8 || value[0] != 0 || read_u24(&value[1..4])? != 0 {
        return Err(MediaError::InvalidBox("invalid stco/co64 full-box header"));
    }
    let count = usize::try_from(read_u32(&value[4..8])?)
        .map_err(|_| MediaError::LimitExceeded("chunk offset count"))?;
    if count > MAX_SAMPLE_COUNT {
        return Err(MediaError::LimitExceeded("chunk offset count"));
    }
    let width = if info.kind == *b"stco" { 4 } else { 8 };
    let table_bytes = count.checked_mul(width).ok_or(MediaError::OutOfBounds)?;
    if value.len().checked_sub(8) != Some(table_bytes) {
        return Err(MediaError::InvalidBox("invalid chunk offset table"));
    }
    (0..count)
        .map(|index| {
            let start = 8 + index * width;
            if width == 4 {
                Ok(u64::from(read_u32(&value[start..start + 4])?))
            } else {
                read_u64(&value[start..start + 8])
            }
        })
        .collect()
}

fn parse_stsc(bytes: &[u8], info: &crate::BoxInfo) -> Result<Vec<(usize, u32, usize)>, MediaError> {
    let value = box_payload(bytes, info)?;
    if value.len() < 8 || value[0] != 0 || read_u24(&value[1..4])? != 0 {
        return Err(MediaError::InvalidBox("invalid stsc full-box header"));
    }
    let count = usize::try_from(read_u32(&value[4..8])?)
        .map_err(|_| MediaError::LimitExceeded("stsc entry count"))?;
    if count == 0 || count > MAX_SAMPLE_COUNT {
        return Err(MediaError::LimitExceeded("stsc entry count"));
    }
    let table_bytes = count.checked_mul(12).ok_or(MediaError::OutOfBounds)?;
    if value.len().checked_sub(8) != Some(table_bytes) {
        return Err(MediaError::InvalidBox("invalid stsc entry table"));
    }
    let mut entries = Vec::with_capacity(count);
    let mut previous_chunk = 0usize;
    for index in 0..count {
        let at = 8 + index * 12;
        let first_chunk =
            usize::try_from(read_u32(&value[at..at + 4])?).map_err(|_| MediaError::OutOfBounds)?;
        let samples_per_chunk = read_u32(&value[at + 4..at + 8])?;
        let description_index = usize::try_from(read_u32(&value[at + 8..at + 12])?)
            .map_err(|_| MediaError::OutOfBounds)?;
        if first_chunk == 0
            || first_chunk <= previous_chunk
            || samples_per_chunk == 0
            || description_index == 0
        {
            return Err(MediaError::InvalidBox("invalid stsc mapping entry"));
        }
        entries.push((first_chunk, samples_per_chunk, description_index));
        previous_chunk = first_chunk;
    }
    Ok(entries)
}

#[derive(Clone, Copy, Debug)]
struct Tfhd {
    track_id: u32,
    base_data_offset: Option<u64>,
    description_index: Option<usize>,
    default_sample_size: Option<u32>,
    default_base_is_moof: bool,
}

fn parse_tfhd(bytes: &[u8], info: &crate::BoxInfo) -> Result<Tfhd, MediaError> {
    let value = box_payload(bytes, info)?;
    if value.len() < 8 || value[0] != 0 {
        return Err(MediaError::InvalidBox("invalid tfhd full-box header"));
    }
    let flags = read_u24(&value[1..4])?;
    if flags & !0x03003b != 0 || flags & 0x000001 != 0 && flags & 0x020000 != 0 {
        return Err(MediaError::InvalidBox("unsupported tfhd flags"));
    }
    let track_id = read_u32(&value[4..8])?;
    if track_id == 0 {
        return Err(MediaError::InvalidBox("zero tfhd track ID"));
    }
    let mut cursor = 8usize;
    let base_data_offset = if flags & 0x000001 != 0 {
        Some(read_u64(take(value, &mut cursor, 8)?)?)
    } else {
        None
    };
    let description_index = if flags & 0x000002 != 0 {
        Some(
            usize::try_from(read_u32(take(value, &mut cursor, 4)?)?)
                .map_err(|_| MediaError::OutOfBounds)?,
        )
    } else {
        None
    };
    if flags & 0x000008 != 0 {
        take(value, &mut cursor, 4)?;
    }
    let default_sample_size = if flags & 0x000010 != 0 {
        Some(read_u32(take(value, &mut cursor, 4)?)?)
    } else {
        None
    };
    if flags & 0x000020 != 0 {
        take(value, &mut cursor, 4)?;
    }
    if cursor != value.len() {
        return Err(MediaError::InvalidBox("trailing tfhd bytes"));
    }
    Ok(Tfhd {
        track_id,
        base_data_offset,
        description_index,
        default_sample_size,
        default_base_is_moof: flags & 0x020000 != 0,
    })
}

fn parse_fragment<R: Read + Seek>(
    source: &mut R,
    bytes: &[u8],
    moof_offset: u64,
    file_length: u64,
    track_context: FragmentTrackContext<'_>,
    output: &mut Vec<EncryptedSample>,
    metadata_patches: &mut Vec<MetadataPatch>,
) -> Result<(), MediaError> {
    let FragmentTrackContext {
        tracks,
        has_protected_tracks,
    } = track_context;
    let tree = parse_box_tree(
        bytes,
        &MediaLimits {
            max_source_bytes: MAX_FRAGMENT_BOX_BYTES,
            ..MediaLimits::default()
        },
    )?;
    if tree.len() != 1 || tree[0].kind != *b"moof" {
        return Err(MediaError::InvalidBox("expected one moof box"));
    }
    if has_protected_tracks {
        for child in &tree[0].children {
            if child.kind == *b"pssh" {
                push_relative_box_type_patch(
                    metadata_patches,
                    moof_offset,
                    child.offset,
                    *b"free",
                )?;
            }
        }
    }
    let moof_end = moof_offset
        .checked_add(bytes.len() as u64)
        .ok_or(MediaError::OutOfBounds)?;
    let mut implicit_base = moof_offset;

    for traf in tree[0].children.iter().filter(|node| node.kind == *b"traf") {
        let tfhd_box =
            unique_child(traf, *b"tfhd")?.ok_or(MediaError::InvalidBox("traf is missing tfhd"))?;
        let tfhd = parse_tfhd(bytes, tfhd_box)?;
        let track = tracks
            .get(&tfhd.track_id)
            .ok_or(MediaError::InvalidBox("tfhd references an unknown track"))?;

        let base = tfhd
            .base_data_offset
            .or_else(|| tfhd.default_base_is_moof.then_some(moof_offset))
            .unwrap_or(implicit_base);
        let default_size = tfhd
            .default_sample_size
            .filter(|size| *size != 0)
            .unwrap_or(track.defaults.sample_size);
        let mut sample_ranges = Vec::new();
        let mut trun_sample_counts = Vec::new();
        let mut previous_run_end = None;
        for trun in traf.children.iter().filter(|node| node.kind == *b"trun") {
            let (mut ranges, run_end) =
                parse_trun(bytes, trun, base, previous_run_end, default_size)?;
            trun_sample_counts.push(ranges.len());
            sample_ranges.append(&mut ranges);
            previous_run_end = Some(run_end);
            if sample_ranges.len() > MAX_SAMPLE_COUNT {
                return Err(MediaError::LimitExceeded("fragment sample count"));
            }
        }
        implicit_base = previous_run_end.unwrap_or(moof_end);
        if sample_ranges.is_empty() {
            continue;
        }

        let description_index = tfhd
            .description_index
            .unwrap_or(track.defaults.description_index);
        if description_index == 0 {
            return Err(MediaError::InvalidBox(
                "fragment has no sample description index",
            ));
        }
        reject_sample_group_overrides(bytes, traf)?;
        let Some(protection) = track.protection_for(description_index)? else {
            continue;
        };
        let entries = resolve_cenc_sample_entries(
            source,
            bytes,
            traf,
            moof_offset,
            base,
            file_length,
            protection,
            sample_ranges.len(),
            Some(&trun_sample_counts),
            metadata_patches,
        )?;

        for ((offset, size), encryption) in sample_ranges.into_iter().zip(entries) {
            if size == 0 || u64::from(size) > MAX_SAMPLE_SIZE {
                return Err(MediaError::LimitExceeded("fragment sample size"));
            }
            validate_subsample_layout(u64::from(size), &encryption)?;
            let sample_end = offset
                .checked_add(u64::from(size))
                .ok_or(MediaError::OutOfBounds)?;
            if sample_end > file_length {
                return Err(MediaError::OutOfBounds);
            }
            output.push(EncryptedSample {
                offset,
                size: u64::from(size),
                encryption,
            });
            if output.len() > MAX_SAMPLE_COUNT {
                return Err(MediaError::LimitExceeded("encrypted sample count"));
            }
        }
    }
    Ok(())
}

fn parse_trun(
    bytes: &[u8],
    info: &crate::BoxInfo,
    base: u64,
    previous_run_end: Option<u64>,
    default_sample_size: u32,
) -> Result<(Vec<(u64, u32)>, u64), MediaError> {
    let value = box_payload(bytes, info)?;
    if value.len() < 8 || value[0] > 1 {
        return Err(MediaError::InvalidBox("invalid trun full-box header"));
    }
    let flags = read_u24(&value[1..4])?;
    if flags & !0x000f05 != 0 {
        return Err(MediaError::InvalidBox("unsupported trun flags"));
    }
    let count = usize::try_from(read_u32(&value[4..8])?)
        .map_err(|_| MediaError::LimitExceeded("trun sample count"))?;
    if count > MAX_SAMPLE_COUNT {
        return Err(MediaError::LimitExceeded("trun sample count"));
    }
    let mut cursor = 8usize;
    let data_offset = if flags & 0x000001 != 0 {
        Some(read_i32(take(value, &mut cursor, 4)?)?)
    } else {
        None
    };
    if flags & 0x000004 != 0 {
        take(value, &mut cursor, 4)?;
    }
    let mut sample_offset = match data_offset {
        Some(delta) => add_signed(base, delta)?,
        None => previous_run_end.unwrap_or(base),
    };
    let mut ranges = Vec::with_capacity(count);
    for _ in 0..count {
        if flags & 0x000100 != 0 {
            take(value, &mut cursor, 4)?;
        }
        let size = if flags & 0x000200 != 0 {
            read_u32(take(value, &mut cursor, 4)?)?
        } else {
            default_sample_size
        };
        if flags & 0x000400 != 0 {
            take(value, &mut cursor, 4)?;
        }
        if flags & 0x000800 != 0 {
            take(value, &mut cursor, 4)?;
        }
        if size == 0 || u64::from(size) > MAX_SAMPLE_SIZE {
            return Err(MediaError::LimitExceeded("fragment sample size"));
        }
        ranges.push((sample_offset, size));
        sample_offset = sample_offset
            .checked_add(u64::from(size))
            .ok_or(MediaError::OutOfBounds)?;
    }
    if cursor != value.len() {
        return Err(MediaError::InvalidBox("trailing trun bytes"));
    }
    Ok((ranges, sample_offset))
}

fn validate_sample_ranges(
    samples: &[EncryptedSample],
    media_ranges: &[std::ops::Range<u64>],
    file_length: u64,
) -> Result<(), MediaError> {
    let mut previous_end = 0u64;
    let mut last_media_index = 0usize;
    for sample in samples {
        if sample.size == 0 || sample.size > MAX_SAMPLE_SIZE {
            return Err(MediaError::LimitExceeded("encrypted sample size"));
        }
        let end = sample
            .offset
            .checked_add(sample.size)
            .ok_or(MediaError::OutOfBounds)?;
        if end > file_length || sample.offset < previous_end {
            return Err(MediaError::InvalidBox(
                "encrypted sample ranges overlap or exceed the media source",
            ));
        }
        let in_last = media_ranges
            .get(last_media_index)
            .is_some_and(|range| sample.offset >= range.start && end <= range.end);
        if !in_last {
            if let Some(matched) = media_ranges
                .iter()
                .position(|range| sample.offset >= range.start && end <= range.end)
            {
                last_media_index = matched;
            } else {
                return Err(MediaError::InvalidBox(
                    "encrypted sample is outside every mdat box",
                ));
            }
        }
        validate_subsample_layout(sample.size, &sample.encryption)?;
        previous_end = end;
    }
    Ok(())
}

fn validate_subsample_layout(
    sample_size: u64,
    encryption: &SampleEncryptionEntry,
) -> Result<(), MediaError> {
    if !matches!(encryption.iv.len(), 8 | AES_BLOCK_BYTES) {
        return Err(MediaError::InvalidBox("invalid sample IV size"));
    }
    let mut total = 0u64;
    let mut encrypted = 0u64;
    for entry in &encryption.subsamples {
        total = total
            .checked_add(u64::from(entry.clear_bytes))
            .and_then(|value| value.checked_add(u64::from(entry.encrypted_bytes)))
            .ok_or(MediaError::OutOfBounds)?;
        encrypted = encrypted
            .checked_add(u64::from(entry.encrypted_bytes))
            .ok_or(MediaError::CounterOverflow)?;
    }
    if encryption.subsamples.is_empty() {
        encrypted = sample_size;
    } else if total != sample_size {
        return Err(MediaError::InvalidBox(
            "CENC subsample sizes do not cover the complete sample",
        ));
    }
    CencCipher::validate_iv_range(&encryption.iv, 0, encrypted)
}

fn is_cenc_aux_box(bytes: &[u8], info: &crate::BoxInfo) -> Result<bool, MediaError> {
    let value = box_payload(bytes, info)?;
    if value.len() < 4 {
        return Err(MediaError::InvalidBox("truncated saiz/saio header"));
    }
    let flags = read_u24(&value[1..4])?;
    if flags & !1 != 0 {
        return Err(MediaError::InvalidBox("unsupported saiz/saio flags"));
    }
    if flags & 1 == 0 {
        return Ok(true);
    }
    if value.len() < 12 {
        return Err(MediaError::InvalidBox("truncated saiz/saio aux_info_type"));
    }
    Ok(&value[4..8] == b"cenc" && read_u32(&value[8..12])? == 0)
}

#[allow(clippy::too_many_arguments)]
fn resolve_cenc_sample_entries<R: Read + Seek>(
    source: &mut R,
    bytes: &[u8],
    container: &crate::BoxInfo,
    container_base_offset: u64,
    aux_base_offset: u64,
    file_length: u64,
    protection: &CencProtectionInfo,
    expected_samples: usize,
    chunk_sample_counts: Option<&[usize]>,
    metadata_patches: &mut Vec<MetadataPatch>,
) -> Result<Vec<SampleEncryptionEntry>, MediaError> {
    let mut cenc_saiz = None;
    let mut cenc_saio = None;
    for child in &container.children {
        if child.kind == *b"saiz" && is_cenc_aux_box(bytes, child)? {
            if cenc_saiz.is_some() {
                return Err(MediaError::InvalidBox("duplicate cenc saiz box"));
            }
            push_relative_box_type_patch(
                metadata_patches,
                container_base_offset,
                child.offset,
                *b"free",
            )?;
            cenc_saiz = Some(child);
        } else if child.kind == *b"saio" && is_cenc_aux_box(bytes, child)? {
            if cenc_saio.is_some() {
                return Err(MediaError::InvalidBox("duplicate cenc saio box"));
            }
            push_relative_box_type_patch(
                metadata_patches,
                container_base_offset,
                child.offset,
                *b"free",
            )?;
            cenc_saio = Some(child);
        }
    }
    if cenc_saiz.is_some() != cenc_saio.is_some() {
        return Err(MediaError::InvalidBox(
            "cenc saiz/saio must appear together",
        ));
    }

    if let Some(senc) = unique_child(container, *b"senc")? {
        push_relative_box_type_patch(
            metadata_patches,
            container_base_offset,
            senc.offset,
            *b"free",
        )?;
        let senc_end = senc
            .offset
            .checked_add(senc.size)
            .ok_or(MediaError::OutOfBounds)?;
        let senc_bytes = bytes
            .get(senc.offset..senc_end)
            .ok_or(MediaError::InvalidBox("senc outside container"))?;
        let entries = parse_senc(senc_bytes, protection, MAX_SAMPLE_COUNT)?;
        if entries.len() != expected_samples {
            return Err(MediaError::InvalidBox("senc sample count mismatch"));
        }
        if let (Some(sz), Some(so)) = (cenc_saiz, cenc_saio) {
            let sz_end = sz
                .offset
                .checked_add(sz.size)
                .ok_or(MediaError::OutOfBounds)?;
            let so_end = so
                .offset
                .checked_add(so.size)
                .ok_or(MediaError::OutOfBounds)?;
            let sizes = parse_saiz(
                bytes
                    .get(sz.offset..sz_end)
                    .ok_or(MediaError::InvalidBox("saiz outside container"))?,
                MAX_SAMPLE_COUNT,
            )?;
            let offsets = parse_saio_offsets(
                bytes
                    .get(so.offset..so_end)
                    .ok_or(MediaError::InvalidBox("saio outside container"))?,
            )?;
            if sizes.sample_count as usize != expected_samples {
                return Err(MediaError::InvalidBox("saiz sample count mismatch"));
            }
            for offset in offsets {
                if aux_base_offset
                    .checked_add(offset)
                    .ok_or(MediaError::OutOfBounds)?
                    > file_length
                {
                    return Err(MediaError::OutOfBounds);
                }
            }
        }
        return Ok(entries);
    }

    let (Some(sz), Some(so)) = (cenc_saiz, cenc_saio) else {
        return Err(MediaError::InvalidBox(
            "protected track is missing senc or cenc saiz/saio",
        ));
    };
    let sz_end = sz
        .offset
        .checked_add(sz.size)
        .ok_or(MediaError::OutOfBounds)?;
    let so_end = so
        .offset
        .checked_add(so.size)
        .ok_or(MediaError::OutOfBounds)?;
    let sizes = parse_saiz(
        bytes
            .get(sz.offset..sz_end)
            .ok_or(MediaError::InvalidBox("saiz outside container"))?,
        MAX_SAMPLE_COUNT,
    )?;
    let offsets = parse_saio_offsets(
        bytes
            .get(so.offset..so_end)
            .ok_or(MediaError::InvalidBox("saio outside container"))?,
    )?;
    if sizes.sample_count as usize != expected_samples {
        return Err(MediaError::InvalidBox("saiz sample count mismatch"));
    }
    read_entries_from_saiz_saio(
        source,
        aux_base_offset,
        file_length,
        protection,
        &sizes,
        &offsets,
        chunk_sample_counts,
    )
}

fn read_entries_from_saiz_saio<R: Read + Seek>(
    source: &mut R,
    aux_base_offset: u64,
    file_length: u64,
    protection: &CencProtectionInfo,
    saiz: &AuxiliaryInfoSizes,
    offsets: &[u64],
    chunk_sample_counts: Option<&[usize]>,
) -> Result<Vec<SampleEncryptionEntry>, MediaError> {
    let total_samples = saiz.sample_count as usize;
    let groups: Vec<usize> = if offsets.len() == 1 {
        vec![total_samples]
    } else if let Some(counts) = chunk_sample_counts {
        let covered = counts
            .iter()
            .try_fold(0usize, |sum, value| sum.checked_add(*value))
            .ok_or(MediaError::OutOfBounds)?;
        if counts.len() != offsets.len() || covered != total_samples {
            return Err(MediaError::InvalidBox(
                "saio offset count does not match sample groups",
            ));
        }
        counts.to_vec()
    } else {
        return Err(MediaError::InvalidBox(
            "unsupported multi-offset saio layout",
        ));
    };
    let mut entries = Vec::with_capacity(total_samples);
    let mut sample_index = 0usize;
    let mut bytes_total = 0usize;
    for (offset, group_samples) in offsets.iter().zip(groups) {
        let mut group_bytes = 0usize;
        for local in 0..group_samples {
            let index = sample_index
                .checked_add(local)
                .ok_or(MediaError::OutOfBounds)?;
            group_bytes = group_bytes
                .checked_add(usize::from(
                    saiz.size_for_sample(index)
                        .ok_or(MediaError::InvalidBox("missing saiz sample size"))?,
                ))
                .ok_or(MediaError::LimitExceeded("aux info size overflow"))?;
        }
        bytes_total = bytes_total
            .checked_add(group_bytes)
            .ok_or(MediaError::LimitExceeded("aux info size overflow"))?;
        if bytes_total > MAX_AUX_INFO_BYTES {
            return Err(MediaError::LimitExceeded("aux info size limit"));
        }
        let start = aux_base_offset
            .checked_add(*offset)
            .ok_or(MediaError::OutOfBounds)?;
        let end = start
            .checked_add(group_bytes as u64)
            .ok_or(MediaError::OutOfBounds)?;
        if end > file_length {
            return Err(MediaError::OutOfBounds);
        }
        let mut buffer = vec![0u8; group_bytes];
        if !buffer.is_empty() {
            source.seek(SeekFrom::Start(start))?;
            source.read_exact(&mut buffer)?;
        }
        let mut cursor = 0usize;
        for local in 0..group_samples {
            let index = sample_index
                .checked_add(local)
                .ok_or(MediaError::OutOfBounds)?;
            let size = usize::from(
                saiz.size_for_sample(index)
                    .ok_or(MediaError::InvalidBox("missing saiz sample size"))?,
            );
            let next = cursor.checked_add(size).ok_or(MediaError::OutOfBounds)?;
            let record = buffer
                .get(cursor..next)
                .ok_or(MediaError::InvalidBox("truncated aux info record"))?;
            entries.push(parse_sample_aux_encryption(record, protection)?);
            cursor = next;
        }
        sample_index = sample_index
            .checked_add(group_samples)
            .ok_or(MediaError::OutOfBounds)?;
    }
    if sample_index != total_samples {
        return Err(MediaError::InvalidBox("saiz/saio sample coverage mismatch"));
    }
    Ok(entries)
}

fn reject_sample_group_overrides(bytes: &[u8], parent: &crate::BoxInfo) -> Result<(), MediaError> {
    for node in &parent.children {
        if node.kind == *b"sgpd" || node.kind == *b"sbgp" {
            let value = box_payload(bytes, node)?;
            if value.len() < 8 {
                return Err(MediaError::InvalidBox(
                    "truncated sgpd/sbgp full-box header",
                ));
            }
            if &value[4..8] == b"seig" {
                return Err(MediaError::InvalidBox(
                    "seig sample-group encryption overrides are not supported",
                ));
            }
        }
    }
    Ok(())
}

fn unique_child(
    parent: &crate::BoxInfo,
    kind: [u8; 4],
) -> Result<Option<&crate::BoxInfo>, MediaError> {
    let mut found = None;
    for child in &parent.children {
        if child.kind == kind {
            if found.is_some() {
                return Err(MediaError::InvalidBox("duplicate MP4 child box"));
            }
            found = Some(child);
        }
    }
    Ok(found)
}

fn box_payload<'a>(bytes: &'a [u8], info: &crate::BoxInfo) -> Result<&'a [u8], MediaError> {
    bytes
        .get(info.payload_range.clone())
        .ok_or(MediaError::InvalidBox("box payload outside metadata"))
}

fn parse_box_header_slice(
    bytes: &[u8],
    offset: usize,
    end: usize,
) -> Result<BoxHeader, MediaError> {
    if offset > end || end > bytes.len() || end - offset < 8 {
        return Err(MediaError::InvalidBox("truncated nested box header"));
    }
    let size32 = read_u32(&bytes[offset..offset + 4])?;
    let kind: [u8; 4] = bytes[offset + 4..offset + 8]
        .try_into()
        .map_err(|_| MediaError::InvalidBox("invalid nested box type"))?;
    let (size, mut header_size) = if size32 == 1 {
        if end - offset < 16 {
            return Err(MediaError::InvalidBox(
                "truncated extended nested box header",
            ));
        }
        (read_u64(&bytes[offset + 8..offset + 16])?, 16u64)
    } else if size32 == 0 {
        ((end - offset) as u64, 8u64)
    } else {
        (u64::from(size32), 8u64)
    };
    if kind == *b"uuid" {
        header_size = header_size.checked_add(16).ok_or(MediaError::OutOfBounds)?;
    }
    if size < header_size || size > (end - offset) as u64 {
        return Err(MediaError::InvalidBox("invalid nested box size"));
    }
    Ok(BoxHeader {
        kind,
        size,
        header_size,
    })
}

fn take<'a>(value: &'a [u8], cursor: &mut usize, count: usize) -> Result<&'a [u8], MediaError> {
    let end = cursor.checked_add(count).ok_or(MediaError::OutOfBounds)?;
    let bytes = value
        .get(*cursor..end)
        .ok_or(MediaError::InvalidBox("truncated MP4 field"))?;
    *cursor = end;
    Ok(bytes)
}

fn add_signed(base: u64, delta: i32) -> Result<u64, MediaError> {
    if delta >= 0 {
        base.checked_add(delta as u64)
            .ok_or(MediaError::OutOfBounds)
    } else {
        base.checked_sub(u64::from(delta.unsigned_abs()))
            .ok_or(MediaError::OutOfBounds)
    }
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

fn read_i32(bytes: &[u8]) -> Result<i32, MediaError> {
    let value: [u8; 4] = bytes
        .try_into()
        .map_err(|_| MediaError::InvalidBox("invalid i32 field"))?;
    Ok(i32::from_be_bytes(value))
}

fn read_u64(bytes: &[u8]) -> Result<u64, MediaError> {
    let value: [u8; 8] = bytes
        .try_into()
        .map_err(|_| MediaError::InvalidBox("invalid u64 field"))?;
    Ok(u64::from_be_bytes(value))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{
        CencMp4Index, CencMp4Reader, CencStreamTransform, SidxSegment, parse_sidx_segments,
        scan_sidx_subsegment, validated_sidx_segments,
    };
    #[test]
    fn sidx_index_falls_back_when_first_reference_is_not_scan_cursor() {
        let misaligned = vec![SidxSegment {
            start: 108,
            end: 208,
            scanned: false,
        }];
        assert!(validated_sidx_segments(misaligned, 100).is_empty());

        let aligned = vec![SidxSegment {
            start: 100,
            end: 200,
            scanned: false,
        }];
        let accepted = validated_sidx_segments(aligned, 100);
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].start, 100);
    }

    #[test]
    fn sidx_subsegment_rejects_mdat_without_a_preceding_moof() {
        let mdat = box_bytes(b"mdat", &[0; 16]);
        let length = mdat.len() as u64;
        assert!(matches!(
            scan_sidx_subsegment(&mut Cursor::new(mdat), 0, length, length),
            Err(crate::MediaError::InvalidBox(_))
        ));
    }

    #[test]
    fn sidx_parser_checks_reference_bounds_and_offsets() -> Result<(), Box<dyn std::error::Error>> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&44_u32.to_be_bytes());
        bytes.extend_from_slice(b"sidx");
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(&1_u32.to_be_bytes());
        bytes.extend_from_slice(&1000_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u16.to_be_bytes());
        bytes.extend_from_slice(&1_u16.to_be_bytes());
        bytes.extend_from_slice(&256_u32.to_be_bytes());
        bytes.extend_from_slice(&1000u32.to_be_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(bytes.len(), 44);
        let segments = parse_sidx_segments(&bytes, 100, 500)
            .ok_or_else(|| std::io::Error::other("valid bounded sidx did not parse"))?;
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].start, 144);
        assert_eq!(segments[0].end, 400);
        assert!(!segments[0].scanned);
        assert!(parse_sidx_segments(&bytes, 100, 300).is_none());
        Ok(())
    }
    use crate::mp4_cenc::{SampleEncryptionEntry, SubsampleEncryption};
    use crate::{AES_BLOCK_BYTES, CencCipher};
    use std::io::{Cursor, Read, Seek, SeekFrom};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const KEY: [u8; AES_BLOCK_BYTES] = [0x21; AES_BLOCK_BYTES];
    const IV: [u8; 8] = [0x31; 8];
    const PLAIN: &[u8] = b"video-sample-payload-for-cenc-reader";
    const CLEAR_BYTES: usize = 5;

    struct CountingReader {
        inner: Cursor<Vec<u8>>,
        read_bytes: Arc<AtomicUsize>,
    }

    impl Read for CountingReader {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let read = self.inner.read(buffer)?;
            self.read_bytes.fetch_add(read, Ordering::Relaxed);
            Ok(read)
        }
    }

    impl Seek for CountingReader {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(position)
        }
    }

    struct SeekRecordingReader {
        inner: Cursor<Vec<u8>>,
        seek_starts: Arc<std::sync::Mutex<Vec<u64>>>,
    }

    impl Read for SeekRecordingReader {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.inner.read(buffer)
        }
    }

    impl Seek for SeekRecordingReader {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            let start = match position {
                SeekFrom::Start(offset) => Some(offset),
                _ => None,
            };
            let result = self.inner.seek(position)?;
            if let Some(offset) = start {
                self.seek_starts
                    .lock()
                    .map_err(|_| std::io::Error::other("seek trace lock poisoned"))?
                    .push(offset);
            }
            Ok(result)
        }
    }

    fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut result = Vec::with_capacity(payload.len() + 8);
        result.extend_from_slice(&u32::try_from(payload.len() + 8).unwrap().to_be_bytes());
        result.extend_from_slice(kind);
        result.extend_from_slice(payload);
        result
    }

    fn full_box(kind: &[u8; 4], flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut body = vec![
            0,
            ((flags >> 16) & 0xff) as u8,
            ((flags >> 8) & 0xff) as u8,
            (flags & 0xff) as u8,
        ];
        body.extend_from_slice(payload);
        box_bytes(kind, &body)
    }

    fn protection_sinf_for_format(format: [u8; 4]) -> Vec<u8> {
        let frma = box_bytes(b"frma", &format);
        let mut schm_payload = vec![0, 0, 0, 0];
        schm_payload.extend_from_slice(b"cenc");
        schm_payload.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        let schm = box_bytes(b"schm", &schm_payload);
        let mut tenc_payload = vec![0, 0, 0, 0, 0, 0, 1, 8];
        tenc_payload.extend_from_slice(&[0x44; 16]);
        let tenc = box_bytes(b"tenc", &tenc_payload);
        let schi = box_bytes(b"schi", &tenc);
        let mut payload = frma;
        payload.extend_from_slice(&schm);
        payload.extend_from_slice(&schi);
        box_bytes(b"sinf", &payload)
    }

    fn protection_sinf() -> Vec<u8> {
        protection_sinf_for_format(*b"avc1")
    }

    fn encrypted_sample() -> (Vec<u8>, SampleEncryptionEntry) {
        let encryption = SampleEncryptionEntry {
            iv: IV.to_vec(),
            subsamples: vec![SubsampleEncryption {
                clear_bytes: CLEAR_BYTES as u16,
                encrypted_bytes: (PLAIN.len() - CLEAR_BYTES) as u32,
            }],
        };
        let mut encrypted = PLAIN.to_vec();
        let cipher = CencCipher::new(&KEY, &IV).unwrap();
        cipher
            .apply_at_iso23001_7(0, &mut encrypted[CLEAR_BYTES..])
            .unwrap();
        (encrypted, encryption)
    }

    fn encrypted_multi_subsample() -> (Vec<u8>, SampleEncryptionEntry) {
        let first_clear = CLEAR_BYTES;
        let first_encrypted = 9usize;
        let second_clear = 4usize;
        let second_encrypted = PLAIN.len() - first_clear - first_encrypted - second_clear;
        let encryption = SampleEncryptionEntry {
            iv: IV.to_vec(),
            subsamples: vec![
                SubsampleEncryption {
                    clear_bytes: first_clear as u16,
                    encrypted_bytes: first_encrypted as u32,
                },
                SubsampleEncryption {
                    clear_bytes: second_clear as u16,
                    encrypted_bytes: second_encrypted as u32,
                },
            ],
        };
        let mut encrypted = PLAIN.to_vec();
        let cipher = CencCipher::new(&KEY, &IV).unwrap();
        cipher
            .apply_at_iso23001_7(
                0,
                &mut encrypted[first_clear..first_clear + first_encrypted],
            )
            .unwrap();
        cipher
            .apply_at_iso23001_7(
                first_encrypted as u64,
                &mut encrypted[first_clear + first_encrypted + second_clear..],
            )
            .unwrap();
        (encrypted, encryption)
    }

    fn protected_visual_entry() -> Vec<u8> {
        let mut payload = vec![0u8; 78];
        payload.extend_from_slice(&protection_sinf());
        box_bytes(b"encv", &payload)
    }

    fn tkhd() -> Vec<u8> {
        let mut payload = vec![0u8; 8];
        payload.extend_from_slice(&1u32.to_be_bytes());
        payload.extend_from_slice(&[0u8; 4]);
        full_box(b"tkhd", 0, &payload)
    }

    fn stsd_with_entry(entry: Vec<u8>) -> Vec<u8> {
        let mut payload = 1u32.to_be_bytes().to_vec();
        payload.extend_from_slice(&entry);
        full_box(b"stsd", 0, &payload)
    }

    fn stsd() -> Vec<u8> {
        stsd_with_entry(protected_visual_entry())
    }

    fn test_to_ebsp(rbsp: &[u8]) -> Vec<u8> {
        let mut output = Vec::with_capacity(rbsp.len());
        let mut zero_count = 0usize;
        for byte in rbsp {
            if zero_count == 2 && *byte <= 3 {
                output.push(3);
                zero_count = 0;
            }
            output.push(*byte);
            zero_count = if *byte == 0 { zero_count + 1 } else { 0 };
        }
        output
    }

    fn test_rbsp_byte_offset(nal: &[u8], target: usize) -> Option<usize> {
        let mut rbsp_index = 0usize;
        let mut zero_count = 0usize;
        for (offset, byte) in nal.iter().enumerate().skip(2) {
            if zero_count == 2 && *byte == 3 {
                if *nal.get(offset + 1)? > 3 {
                    return None;
                }
                zero_count = 0;
                continue;
            }
            if rbsp_index == target {
                return Some(offset);
            }
            zero_count = if *byte == 0 { zero_count + 1 } else { 0 };
            rbsp_index += 1;
        }
        None
    }

    fn test_write_bits(bits: &mut Vec<bool>, value: u64, count: usize) {
        for shift in (0..count).rev() {
            bits.push(shift < u64::BITS as usize && ((value >> shift) & 1) != 0);
        }
    }

    fn test_write_ue(bits: &mut Vec<bool>, value: u32) {
        let code_num = u64::from(value) + 1;
        let width = usize::try_from(u64::BITS - code_num.leading_zeros()).unwrap();
        for _ in 1..width {
            bits.push(false);
        }
        test_write_bits(bits, code_num, width);
    }

    fn test_sps_nal(level: u8, width: u32, height: u32, dpb_frames: u32) -> Vec<u8> {
        let mut bits = Vec::new();
        test_write_bits(&mut bits, 0, 4);
        test_write_bits(&mut bits, 0, 3);
        bits.push(true);
        test_write_bits(&mut bits, 0, 88);
        test_write_bits(&mut bits, u64::from(level), 8);
        test_write_ue(&mut bits, 0);
        test_write_ue(&mut bits, 1);
        test_write_ue(&mut bits, width);
        test_write_ue(&mut bits, height);
        bits.push(false);
        test_write_ue(&mut bits, 0);
        test_write_ue(&mut bits, 0);
        test_write_ue(&mut bits, 0);
        bits.push(true);
        test_write_ue(&mut bits, dpb_frames - 1);
        test_write_ue(&mut bits, 0);
        test_write_ue(&mut bits, 0);
        bits.push(true);
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        let rbsp = bits
            .chunks(8)
            .map(|chunk| {
                chunk
                    .iter()
                    .fold(0u8, |value, bit| (value << 1) | u8::from(*bit))
            })
            .collect::<Vec<_>>();
        let mut sps = vec![0x42, 0x01];
        sps.extend_from_slice(&test_to_ebsp(&rbsp));
        sps
    }

    fn hevc_hvcc_without_vps() -> Vec<u8> {
        let mut payload = vec![0u8; 23];
        payload[0] = 1;
        payload[12] = 186;
        payload[22] = 1;
        let sps = test_sps_nal(186, 1920, 1080, 1);
        payload.extend_from_slice(&[0xa1, 0, 1]);
        payload.extend_from_slice(&(u16::try_from(sps.len()).unwrap()).to_be_bytes());
        payload.extend_from_slice(&sps);
        payload
    }

    fn hevc_visual_entry(protected: bool) -> Vec<u8> {
        let mut payload = vec![0u8; 78];
        payload[24..26].copy_from_slice(&1920u16.to_be_bytes());
        payload[26..28].copy_from_slice(&1080u16.to_be_bytes());
        payload.extend_from_slice(&box_bytes(b"hvcC", &hevc_hvcc_without_vps()));
        if protected {
            payload.extend_from_slice(&protection_sinf_for_format(*b"hvc1"));
            box_bytes(b"encv", &payload)
        } else {
            box_bytes(b"hev1", &payload)
        }
    }

    fn clear_hevc_file() -> Vec<u8> {
        let stbl = box_bytes(b"stbl", &stsd_with_entry(hevc_visual_entry(false)));
        let minf = box_bytes(b"minf", &stbl);
        let mdia = box_bytes(b"mdia", &minf);
        let mut trak_payload = tkhd();
        trak_payload.extend_from_slice(&mdia);
        let moov = box_bytes(b"moov", &box_bytes(b"trak", &trak_payload));
        let mut file = box_bytes(b"ftyp", b"isom0000");
        file.extend_from_slice(&moov);
        file.extend_from_slice(&box_bytes(b"mdat", b"clear-media"));
        file
    }

    fn clear_lead_sinf_for_format(format: [u8; 4]) -> Vec<u8> {
        let frma = box_bytes(b"frma", &format);
        let mut schm_payload = vec![0, 0, 0, 0];
        schm_payload.extend_from_slice(b"cenc");
        schm_payload.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        let schm = box_bytes(b"schm", &schm_payload);
        // Version 0 tenc: default_IsProtected=0, default_Per_Sample_IV_Size=0.
        // Later fragment seig entries may still turn individual samples on.
        let mut tenc_payload = vec![0, 0, 0, 0, 0, 0, 0, 0];
        tenc_payload.extend_from_slice(&[0u8; 16]);
        let tenc = box_bytes(b"tenc", &tenc_payload);
        let schi = box_bytes(b"schi", &tenc);
        let mut payload = frma;
        payload.extend_from_slice(&schm);
        payload.extend_from_slice(&schi);
        box_bytes(b"sinf", &payload)
    }

    fn clear_lead_empty_sample_file() -> Vec<u8> {
        let mut entry_payload = vec![0u8; 78];
        entry_payload.extend_from_slice(&box_bytes(b"hvcC", &hevc_hvcc_without_vps()));
        entry_payload.extend_from_slice(&clear_lead_sinf_for_format(*b"hvc1"));
        let entry = box_bytes(b"encv", &entry_payload);

        let mut stbl_payload = stsd_with_entry(entry);
        let empty_stsz = {
            let mut payload = 0u32.to_be_bytes().to_vec();
            payload.extend_from_slice(&0u32.to_be_bytes());
            full_box(b"stsz", 0, &payload)
        };
        stbl_payload.extend_from_slice(&empty_stsz);
        let stbl = box_bytes(b"stbl", &stbl_payload);
        let minf = box_bytes(b"minf", &stbl);
        let mdia = box_bytes(b"mdia", &minf);
        let mut trak_payload = tkhd();
        trak_payload.extend_from_slice(&mdia);
        let moov = box_bytes(b"moov", &box_bytes(b"trak", &trak_payload));
        let mut file = box_bytes(b"ftyp", b"isom0000");
        file.extend_from_slice(&moov);
        file.extend_from_slice(&box_bytes(b"mdat", b"clear-lead-media"));
        file
    }

    fn protected_empty_sample_file() -> Vec<u8> {
        let mut stbl_payload = stsd_with_entry(hevc_visual_entry(true));
        let empty_stsz = {
            let mut payload = 0u32.to_be_bytes().to_vec();
            payload.extend_from_slice(&0u32.to_be_bytes());
            full_box(b"stsz", 0, &payload)
        };
        stbl_payload.extend_from_slice(&empty_stsz);
        let stbl = box_bytes(b"stbl", &stbl_payload);
        let minf = box_bytes(b"minf", &stbl);
        let mdia = box_bytes(b"mdia", &minf);
        let mut trak_payload = tkhd();
        trak_payload.extend_from_slice(&mdia);
        let moov = box_bytes(b"moov", &box_bytes(b"trak", &trak_payload));
        let mut file = box_bytes(b"ftyp", b"isom0000");
        file.extend_from_slice(&box_bytes(b"pssh", &[0, 0, 0, 0]));
        file.extend_from_slice(&moov);
        file.extend_from_slice(&box_bytes(b"mdat", b"clear-media"));
        file
    }

    fn senc(encryption: &SampleEncryptionEntry) -> Vec<u8> {
        let mut payload = 1u32.to_be_bytes().to_vec();
        payload.extend_from_slice(&encryption.iv);
        payload.extend_from_slice(&(encryption.subsamples.len() as u16).to_be_bytes());
        for entry in &encryption.subsamples {
            payload.extend_from_slice(&entry.clear_bytes.to_be_bytes());
            payload.extend_from_slice(&entry.encrypted_bytes.to_be_bytes());
        }
        full_box(b"senc", 0x2, &payload)
    }

    fn progressive_file(sample: &[u8], encryption: &SampleEncryptionEntry) -> Vec<u8> {
        progressive_file_with_entry(sample, encryption, protected_visual_entry())
    }

    fn progressive_file_with_entry(
        sample: &[u8],
        encryption: &SampleEncryptionEntry,
        entry: Vec<u8>,
    ) -> Vec<u8> {
        let stsz = {
            let mut payload = 0u32.to_be_bytes().to_vec();
            payload.extend_from_slice(&1u32.to_be_bytes());
            payload.extend_from_slice(&(sample.len() as u32).to_be_bytes());
            full_box(b"stsz", 0, &payload)
        };
        let stsc = {
            let mut payload = 1u32.to_be_bytes().to_vec();
            payload.extend_from_slice(&1u32.to_be_bytes());
            payload.extend_from_slice(&1u32.to_be_bytes());
            payload.extend_from_slice(&1u32.to_be_bytes());
            full_box(b"stsc", 0, &payload)
        };
        let stco = |offset: u32| {
            let mut payload = 1u32.to_be_bytes().to_vec();
            payload.extend_from_slice(&offset.to_be_bytes());
            full_box(b"stco", 0, &payload)
        };
        let make_moov = |offset| {
            let mut stbl_payload = stsd_with_entry(entry.clone());
            stbl_payload.extend_from_slice(&stsz);
            stbl_payload.extend_from_slice(&stsc);
            stbl_payload.extend_from_slice(&stco(offset));
            stbl_payload.extend_from_slice(&senc(encryption));
            let stbl = box_bytes(b"stbl", &stbl_payload);
            let minf = box_bytes(b"minf", &stbl);
            let mdia = box_bytes(b"mdia", &minf);
            let mut trak_payload = tkhd();
            trak_payload.extend_from_slice(&mdia);
            let trak = box_bytes(b"trak", &trak_payload);
            box_bytes(b"moov", &trak)
        };
        let prefix = box_bytes(b"pssh", &[0, 0, 0, 0]);
        let initial = make_moov(0);
        let data_offset = u32::try_from(prefix.len() + initial.len() + 8).unwrap();
        let moov = make_moov(data_offset);
        let mut file = prefix;
        file.extend_from_slice(&moov);
        file.extend_from_slice(&box_bytes(b"mdat", sample));
        file
    }

    fn fragmented_file(sample: &[u8], encryption: &SampleEncryptionEntry) -> Vec<u8> {
        let stbl = box_bytes(b"stbl", &stsd());
        let minf = box_bytes(b"minf", &stbl);
        let mdia = box_bytes(b"mdia", &minf);
        let mut trak_payload = tkhd();
        trak_payload.extend_from_slice(&mdia);
        let trak = box_bytes(b"trak", &trak_payload);

        let mut trex_payload = 1u32.to_be_bytes().to_vec();
        trex_payload.extend_from_slice(&1u32.to_be_bytes());
        trex_payload.extend_from_slice(&0u32.to_be_bytes());
        trex_payload.extend_from_slice(&0u32.to_be_bytes());
        trex_payload.extend_from_slice(&0u32.to_be_bytes());
        let trex = full_box(b"trex", 0, &trex_payload);
        let mvex = box_bytes(b"mvex", &trex);
        let mut moov_payload = trak;
        moov_payload.extend_from_slice(&mvex);
        let moov = box_bytes(b"moov", &moov_payload);

        let tfhd = {
            let payload = 1u32.to_be_bytes().to_vec();
            full_box(b"tfhd", 0x020000, &payload)
        };
        let make_moof = |data_offset: i32| {
            let mut trun_payload = 1u32.to_be_bytes().to_vec();
            trun_payload.extend_from_slice(&data_offset.to_be_bytes());
            trun_payload.extend_from_slice(&(sample.len() as u32).to_be_bytes());
            let trun = full_box(b"trun", 0x000201, &trun_payload);
            let mut traf_payload = tfhd.clone();
            traf_payload.extend_from_slice(&trun);
            traf_payload.extend_from_slice(&senc(encryption));
            let traf = box_bytes(b"traf", &traf_payload);
            box_bytes(b"moof", &traf)
        };
        let first = make_moof(0);
        let moof = make_moof(i32::try_from(first.len() + 8).unwrap());
        let mut file = box_bytes(b"pssh", &[0, 0, 0, 0]);
        file.extend_from_slice(&moov);
        file.extend_from_slice(&moof);
        file.extend_from_slice(&box_bytes(b"mdat", sample));
        file
    }

    fn replace_fourcc_once(bytes: &mut [u8], old: &[u8; 4], new: &[u8; 4]) {
        let positions = bytes
            .windows(4)
            .enumerate()
            .filter_map(|(index, value)| (value == old.as_slice()).then_some(index))
            .collect::<Vec<_>>();
        assert_eq!(positions.len(), 1, "expected one {old:?} FourCC");
        let start = positions[0];
        bytes[start..start + 4].copy_from_slice(new);
    }

    fn assert_clear_view(file: Vec<u8>, sample_offset: usize) {
        let mut expected = file.clone();
        expected[sample_offset..sample_offset + PLAIN.len()].copy_from_slice(PLAIN);
        // The output must no longer advertise encrypted entries or CENC aux data.
        replace_fourcc_once(&mut expected, b"encv", b"avc1");
        replace_fourcc_once(&mut expected, b"sinf", b"free");
        replace_fourcc_once(&mut expected, b"senc", b"free");
        replace_fourcc_once(&mut expected, b"pssh", b"free");

        let mut reader = CencMp4Reader::new(Cursor::new(file), &KEY).unwrap();
        assert_eq!(reader.encrypted_sample_count(), 1);
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, expected);

        reader
            .seek(SeekFrom::Start((sample_offset + 3) as u64))
            .unwrap();
        let mut partial = [0u8; 11];
        reader.read_exact(&mut partial).unwrap();
        assert_eq!(&partial, &PLAIN[3..14]);
    }

    #[test]
    fn progressive_mp4_reads_clear_subsamples_and_supports_random_seek() {
        let (ciphertext, encryption) = encrypted_sample();
        let file = progressive_file(&ciphertext, &encryption);
        let sample_offset = file.len() - ciphertext.len();
        assert_clear_view(file, sample_offset);
    }

    #[test]
    fn fragmented_mp4_reads_clear_subsamples_and_supports_random_seek() {
        let (ciphertext, encryption) = encrypted_sample();
        let file = fragmented_file(&ciphertext, &encryption);
        let sample_offset = file.len() - ciphertext.len();
        assert_clear_view(file, sample_offset);
    }

    #[test]
    fn lazy_index_falls_back_when_progressive_moov_is_followed_by_moof()
    -> Result<(), Box<dyn std::error::Error>> {
        let (ciphertext, encryption) = encrypted_sample();
        let mut file = progressive_file(&ciphertext, &encryption);

        // This hybrid has a protected progressive sample and a subsequent fragmented
        // sample. The tfhd carries sample_description_index explicitly because this
        // progressive moov intentionally has no mvex/trex defaults.
        let mut tfhd_payload = 1u32.to_be_bytes().to_vec();
        tfhd_payload.extend_from_slice(&1u32.to_be_bytes());
        let tfhd = full_box(b"tfhd", 0x020002, &tfhd_payload);
        let make_moof = |data_offset: i32| {
            let mut trun_payload = 1u32.to_be_bytes().to_vec();
            trun_payload.extend_from_slice(&data_offset.to_be_bytes());
            trun_payload.extend_from_slice(&(ciphertext.len() as u32).to_be_bytes());
            let trun = full_box(b"trun", 0x000201, &trun_payload);
            let mut traf_payload = tfhd.clone();
            traf_payload.extend_from_slice(&trun);
            traf_payload.extend_from_slice(&senc(&encryption));
            let traf = box_bytes(b"traf", &traf_payload);
            box_bytes(b"moof", &traf)
        };
        let first_moof = make_moof(0);
        let moof_data_offset = i32::try_from(first_moof.len() + 8)?;
        file.extend_from_slice(&make_moof(moof_data_offset));
        file.extend_from_slice(&box_bytes(b"mdat", &ciphertext));

        let index = CencMp4Index::build_lazy(Cursor::new(file.clone()))?;
        assert!(!index.is_lazy(), "hybrid MP4 must use the complete index");
        assert_eq!(index.len(), file.len() as u64);
        assert_eq!(index.encrypted_sample_count(), 2);
        Ok(())
    }

    #[test]
    fn lazy_fmp4_index_reads_fragment_payload_only_when_range_requires_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut ciphertext = vec![0x5a; 2 * 1024 * 1024];
        let expected_plaintext = ciphertext.clone();
        let encryption = SampleEncryptionEntry {
            iv: IV.to_vec(),
            subsamples: Vec::new(),
        };
        CencCipher::new(&KEY, &IV)?.apply_at_iso23001_7(0, &mut ciphertext)?;
        let file = fragmented_file(&ciphertext, &encryption);
        let sample_offset = file.len() - ciphertext.len();

        let startup_bytes = Arc::new(AtomicUsize::new(0));
        let index = CencMp4Index::build_lazy(CountingReader {
            inner: Cursor::new(file.clone()),
            read_bytes: Arc::clone(&startup_bytes),
        })?;
        assert!(index.is_lazy());
        assert_eq!(index.encrypted_sample_count(), 0);
        assert!(
            startup_bytes.load(Ordering::Relaxed) < expected_plaintext.len() / 4,
            "lazy startup read {} bytes for a {}-byte media sample",
            startup_bytes.load(Ordering::Relaxed),
            expected_plaintext.len()
        );

        let range_bytes = Arc::new(AtomicUsize::new(0));
        let mut source = CountingReader {
            inner: Cursor::new(file.clone()),
            read_bytes: Arc::clone(&range_bytes),
        };
        let snapshot =
            index.index_for_range(&mut source, sample_offset as u64..file.len() as u64)?;
        assert!(!snapshot.is_lazy());
        assert_eq!(snapshot.encrypted_sample_count(), 1);
        let mut transform =
            CencStreamTransform::new(Arc::new(snapshot), Some(&KEY), sample_offset as u64)?;
        let mut actual = file[sample_offset..].to_vec();
        transform.transform_chunk(&mut actual)?;
        assert_eq!(actual, expected_plaintext);
        assert!(
            range_bytes.load(Ordering::Relaxed) < expected_plaintext.len() / 4,
            "range indexing read {} bytes from the media source",
            range_bytes.load(Ordering::Relaxed)
        );
        Ok(())
    }

    #[test]
    fn sidx_lazy_seek_skips_middle_fragments_and_can_seek_back()
    -> Result<(), Box<dyn std::error::Error>> {
        let (ciphertext, encryption) = encrypted_sample();

        let stbl = box_bytes(b"stbl", &stsd());
        let minf = box_bytes(b"minf", &stbl);
        let mdia = box_bytes(b"mdia", &minf);
        let mut trak_payload = tkhd();
        trak_payload.extend_from_slice(&mdia);
        let trak = box_bytes(b"trak", &trak_payload);

        let mut trex_payload = 1u32.to_be_bytes().to_vec();
        trex_payload.extend_from_slice(&1u32.to_be_bytes());
        trex_payload.extend_from_slice(&0u32.to_be_bytes());
        trex_payload.extend_from_slice(&0u32.to_be_bytes());
        trex_payload.extend_from_slice(&0u32.to_be_bytes());
        let mvex = box_bytes(b"mvex", &full_box(b"trex", 0, &trex_payload));
        let mut moov_payload = trak;
        moov_payload.extend_from_slice(&mvex);
        let moov = box_bytes(b"moov", &moov_payload);

        let tfhd = full_box(b"tfhd", 0x020000, &1u32.to_be_bytes());
        let make_moof = |data_offset: i32| {
            let mut trun_payload = 1u32.to_be_bytes().to_vec();
            trun_payload.extend_from_slice(&data_offset.to_be_bytes());
            trun_payload.extend_from_slice(&(ciphertext.len() as u32).to_be_bytes());
            let trun = full_box(b"trun", 0x000201, &trun_payload);
            let mut traf_payload = tfhd.clone();
            traf_payload.extend_from_slice(&trun);
            traf_payload.extend_from_slice(&senc(&encryption));
            box_bytes(b"moof", &box_bytes(b"traf", &traf_payload))
        };
        let seed_moof = make_moof(0);
        let data_offset = i32::try_from(seed_moof.len() + 8)?;
        let moof = make_moof(data_offset);
        let mdat = box_bytes(b"mdat", &ciphertext);
        let segment_size = u32::try_from(
            moof.len()
                .checked_add(mdat.len())
                .ok_or_else(|| std::io::Error::other("segment size overflow"))?,
        )?;

        let mut sidx_payload = vec![0, 0, 0, 0];
        sidx_payload.extend_from_slice(&1u32.to_be_bytes());
        sidx_payload.extend_from_slice(&1000u32.to_be_bytes());
        sidx_payload.extend_from_slice(&0u32.to_be_bytes());
        sidx_payload.extend_from_slice(&0u32.to_be_bytes());
        sidx_payload.extend_from_slice(&0u16.to_be_bytes());
        sidx_payload.extend_from_slice(&3u16.to_be_bytes());
        for _ in 0..3 {
            sidx_payload.extend_from_slice(&segment_size.to_be_bytes());
            sidx_payload.extend_from_slice(&1000u32.to_be_bytes());
            sidx_payload.extend_from_slice(&[0, 0, 0, 0]);
        }
        let sidx = box_bytes(b"sidx", &sidx_payload);

        let mut file = box_bytes(b"pssh", &[0, 0, 0, 0]);
        file.extend_from_slice(&moov);
        file.extend_from_slice(&sidx);
        let first_moof_offset = file.len();
        let mut sample_offsets = Vec::new();
        let mut moof_offsets = Vec::new();
        for _ in 0..3 {
            moof_offsets.push(file.len() as u64);
            file.extend_from_slice(&moof);
            sample_offsets.push(file.len() as u64 + 8);
            file.extend_from_slice(&mdat);
        }
        assert_eq!(file.len(), first_moof_offset + segment_size as usize * 3);

        let index = CencMp4Index::build_lazy(Cursor::new(file.clone()))?;
        assert!(index.is_lazy());
        let seek_starts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut source = SeekRecordingReader {
            inner: Cursor::new(file.clone()),
            seek_starts: Arc::clone(&seek_starts),
        };
        let tail_offset = sample_offsets[2];
        let tail_snapshot = index.index_for_range(
            &mut source,
            tail_offset..tail_offset + ciphertext.len() as u64,
        )?;
        assert_eq!(tail_snapshot.encrypted_sample_count(), 1);
        assert!(
            !seek_starts
                .lock()
                .map_err(|_| std::io::Error::other("seek trace lock poisoned"))?
                .contains(&moof_offsets[1]),
            "tail seek must not read the middle moof"
        );

        for sample_offset in [sample_offsets[2], sample_offsets[0]] {
            let snapshot = index.index_for_range(
                &mut source,
                sample_offset..sample_offset + ciphertext.len() as u64,
            )?;
            assert_eq!(snapshot.encrypted_sample_count(), 1);
            let mut transform =
                CencStreamTransform::new(Arc::new(snapshot), Some(&KEY), sample_offset)?;
            let mut actual =
                file[sample_offset as usize..sample_offset as usize + ciphertext.len()].to_vec();
            transform.transform_chunk(&mut actual)?;
            assert_eq!(actual.as_slice(), PLAIN);
        }

        // A bounded but misaligned sidx skips the first fragment and references
        // only the final two. build_lazy must reject the map and linearly index
        // from the first post-moov moof rather than pass the first ciphertext through.
        let mut misaligned_payload = vec![0, 0, 0, 0];
        misaligned_payload.extend_from_slice(&1u32.to_be_bytes());
        misaligned_payload.extend_from_slice(&1000u32.to_be_bytes());
        misaligned_payload.extend_from_slice(&0u32.to_be_bytes());
        misaligned_payload.extend_from_slice(&segment_size.to_be_bytes());
        misaligned_payload.extend_from_slice(&0u16.to_be_bytes());
        misaligned_payload.extend_from_slice(&2u16.to_be_bytes());
        for _ in 0..2 {
            misaligned_payload.extend_from_slice(&segment_size.to_be_bytes());
            misaligned_payload.extend_from_slice(&1000u32.to_be_bytes());
            misaligned_payload.extend_from_slice(&[0, 0, 0, 0]);
        }
        let misaligned_sidx = box_bytes(b"sidx", &misaligned_payload);
        let mut misaligned_file = box_bytes(b"pssh", &[0, 0, 0, 0]);
        misaligned_file.extend_from_slice(&moov);
        misaligned_file.extend_from_slice(&misaligned_sidx);
        let first_misaligned_sample = misaligned_file.len() as u64 + moof.len() as u64 + 8;
        for _ in 0..3 {
            misaligned_file.extend_from_slice(&moof);
            misaligned_file.extend_from_slice(&mdat);
        }

        let fallback_index = CencMp4Index::build_lazy(Cursor::new(misaligned_file.clone()))?;
        let mut fallback_source = Cursor::new(misaligned_file.clone());
        let first_snapshot = fallback_index.index_for_range(
            &mut fallback_source,
            first_misaligned_sample..first_misaligned_sample + ciphertext.len() as u64,
        )?;
        assert_eq!(first_snapshot.encrypted_sample_count(), 1);
        let mut first_transform = CencStreamTransform::new(
            Arc::new(first_snapshot),
            Some(&KEY),
            first_misaligned_sample,
        )?;
        let mut first_actual = misaligned_file
            [first_misaligned_sample as usize..first_misaligned_sample as usize + ciphertext.len()]
            .to_vec();
        first_transform.transform_chunk(&mut first_actual)?;
        assert_eq!(first_actual.as_slice(), PLAIN);
        Ok(())
    }

    #[test]
    fn decrypts_multiple_encrypted_subsamples_across_clear_gaps_and_random_seeks() {
        let (ciphertext, encryption) = encrypted_multi_subsample();
        let file = progressive_file(&ciphertext, &encryption);
        let sample_offset = file.len() - ciphertext.len();
        let mut expected = file.clone();
        expected[sample_offset..sample_offset + PLAIN.len()].copy_from_slice(PLAIN);
        replace_fourcc_once(&mut expected, b"encv", b"avc1");
        replace_fourcc_once(&mut expected, b"sinf", b"free");
        replace_fourcc_once(&mut expected, b"senc", b"free");
        replace_fourcc_once(&mut expected, b"pssh", b"free");

        let mut reader = CencMp4Reader::new(Cursor::new(file), &KEY).unwrap();
        let mut whole = Vec::new();
        reader.read_to_end(&mut whole).unwrap();
        assert_eq!(whole, expected);

        // Start in the first encrypted run and cross the clear gap into run two.
        let first_clear = CLEAR_BYTES;
        let first_encrypted = 9usize;
        let boundary = sample_offset + first_clear + first_encrypted;
        reader.seek(SeekFrom::Start((boundary - 2) as u64)).unwrap();
        let mut across = [0u8; 12];
        reader.read_exact(&mut across).unwrap();
        assert_eq!(
            &across,
            &PLAIN[first_clear + first_encrypted - 2
                ..first_clear + first_encrypted - 2 + across.len()]
        );

        // Read in tiny chunks so FourCC patches are exercised across read boundaries.
        reader.seek(SeekFrom::Start(0)).unwrap();
        let mut chunked = Vec::new();
        let mut small = [0u8; 3];
        loop {
            let count = reader.read(&mut small).unwrap();
            if count == 0 {
                break;
            }
            chunked.extend_from_slice(&small[..count]);
        }
        assert_eq!(chunked, expected);
    }

    #[test]
    fn supports_multi_trun_multi_offset_saio_without_senc_masks_moof_pssh_and_allows_non_seig_groups()
     {
        let (ciphertext, encryption) = encrypted_sample();
        let mut stbl_payload = stsd();
        stbl_payload.extend_from_slice(&full_box(b"sgpd", 0, b"roll\\0\\0\\0\\0"));
        let stbl = box_bytes(b"stbl", &stbl_payload);
        let minf = box_bytes(b"minf", &stbl);
        let mdia = box_bytes(b"mdia", &minf);
        let mut trak_payload = tkhd();
        trak_payload.extend_from_slice(&mdia);
        let trak = box_bytes(b"trak", &trak_payload);
        let mut trex_payload = 1u32.to_be_bytes().to_vec();
        trex_payload.extend_from_slice(&1u32.to_be_bytes());
        trex_payload.extend_from_slice(&[0u8; 12]);
        let mvex = box_bytes(b"mvex", &full_box(b"trex", 0, &trex_payload));
        let mut moov_payload = trak;
        moov_payload.extend_from_slice(&mvex);
        let moov = box_bytes(b"moov", &moov_payload);
        let mut aux_bytes = encryption.iv.clone();
        aux_bytes.extend_from_slice(&(encryption.subsamples.len() as u16).to_be_bytes());
        for entry in &encryption.subsamples {
            aux_bytes.extend_from_slice(&entry.clear_bytes.to_be_bytes());
            aux_bytes.extend_from_slice(&entry.encrypted_bytes.to_be_bytes());
        }
        let saiz = {
            let mut payload = vec![aux_bytes.len() as u8];
            payload.extend_from_slice(&2u32.to_be_bytes());
            full_box(b"saiz", 0, &payload)
        };
        let make_saio = |offsets: &[u32]| {
            let mut payload = (offsets.len() as u32).to_be_bytes().to_vec();
            for offset in offsets {
                payload.extend_from_slice(&offset.to_be_bytes());
            }
            full_box(b"saio", 0, &payload)
        };
        let tfhd = full_box(b"tfhd", 0x020000, &1u32.to_be_bytes());
        let moof_pssh = box_bytes(b"pssh", &[0, 0, 0, 0]);
        let build_moof = |data_offsets: [i32; 2], aux_offsets: [u32; 2]| {
            let make_trun = |data_offset: i32| {
                let mut trun_payload = 1u32.to_be_bytes().to_vec();
                trun_payload.extend_from_slice(&data_offset.to_be_bytes());
                trun_payload.extend_from_slice(&(ciphertext.len() as u32).to_be_bytes());
                full_box(b"trun", 0x000201, &trun_payload)
            };
            let mut traf_payload = tfhd.clone();
            traf_payload.extend_from_slice(&make_trun(data_offsets[0]));
            traf_payload.extend_from_slice(&make_trun(data_offsets[1]));
            traf_payload.extend_from_slice(&saiz);
            traf_payload.extend_from_slice(&make_saio(&aux_offsets));
            let mut moof_payload = moof_pssh.clone();
            moof_payload.extend_from_slice(&box_bytes(b"traf", &traf_payload));
            box_bytes(b"moof", &moof_payload)
        };
        let dummy = build_moof([0, 0], [0, 0]);
        let aux_offset_1 = u32::try_from(dummy.len() + 8).unwrap();
        let aux_offset_2 = aux_offset_1 + u32::try_from(aux_bytes.len()).unwrap();
        let first_data_offset = i32::try_from(dummy.len() + 8 + 2 * aux_bytes.len()).unwrap();
        let second_data_offset = first_data_offset + i32::try_from(ciphertext.len()).unwrap();
        let moof = build_moof(
            [first_data_offset, second_data_offset],
            [aux_offset_1, aux_offset_2],
        );
        let mut mdat_payload = aux_bytes.clone();
        mdat_payload.extend_from_slice(&aux_bytes);
        mdat_payload.extend_from_slice(&ciphertext);
        mdat_payload.extend_from_slice(&ciphertext);
        let mut file = moov;
        file.extend_from_slice(&moof);
        file.extend_from_slice(&box_bytes(b"mdat", &mdat_payload));
        let index =
            std::sync::Arc::new(super::CencMp4Index::build(Cursor::new(file.clone())).unwrap());
        let mut reader = CencMp4Reader::from_index(Cursor::new(file.clone()), index, &KEY);
        let mut output = Vec::new();
        reader.read_to_end(&mut output).unwrap();
        let sample_offset = file.len() - 2 * ciphertext.len();
        assert_eq!(
            &output[sample_offset..sample_offset + ciphertext.len()],
            PLAIN
        );
        assert_eq!(&output[sample_offset + ciphertext.len()..], PLAIN);
        assert!(!output.windows(4).any(|value| value == b"pssh"));
        assert!(!output.windows(4).any(|value| value == b"saiz"));
        assert!(!output.windows(4).any(|value| value == b"saio"));
        assert!(output.windows(4).any(|value| value == b"sgpd"));
        let seig = full_box(b"sgpd", 0, b"seig\\0\\0\\0\\0");
        let fake = box_bytes(b"stbl", &seig);
        let tree = crate::parse_box_tree(&fake, &crate::MediaLimits::default()).unwrap();
        assert!(super::reject_sample_group_overrides(&fake, &tree[0]).is_err());
    }

    #[test]
    fn index_is_reused_across_independent_range_readers() {
        let (ciphertext, encryption) = encrypted_sample();
        let file = progressive_file(&ciphertext, &encryption);
        let index =
            std::sync::Arc::new(super::CencMp4Index::build(Cursor::new(file.clone())).unwrap());
        let mut first = CencMp4Reader::from_index(
            Cursor::new(file.clone()),
            std::sync::Arc::clone(&index),
            &KEY,
        );
        let mut second = CencMp4Reader::from_index(Cursor::new(file.clone()), index, &KEY);
        let mut first_output = Vec::new();
        let mut second_output = Vec::new();
        first.read_to_end(&mut first_output).unwrap();
        second.read_to_end(&mut second_output).unwrap();
        assert_eq!(first_output, second_output);
        assert_eq!(first.encrypted_sample_count(), 1);
    }

    #[test]
    fn rejects_invalid_subsample_coverage() {
        let invalid = SampleEncryptionEntry {
            iv: IV.to_vec(),
            subsamples: vec![SubsampleEncryption {
                clear_bytes: 3,
                encrypted_bytes: 4,
            }],
        };
        assert!(super::validate_subsample_layout(PLAIN.len() as u64, &invalid).is_err());
    }
    #[test]
    fn clear_hevc_mp4_range_reader_normalizes_hvcc_and_sps_without_changing_length()
    -> Result<(), Box<dyn std::error::Error>> {
        let file = clear_hevc_file();
        let original_len = file.len();
        let original_mdat = file
            .windows(11)
            .position(|window| window == b"clear-media")
            .ok_or("clear media fixture missing")?;
        let hvcc = file
            .windows(4)
            .position(|window| window == b"hvcC")
            .ok_or("hvcC fixture missing")?;
        let hvcc_level = hvcc + 4 + 12;
        let index = std::sync::Arc::new(super::CencMp4Index::build_for_media(Cursor::new(
            file.clone(),
        ))?);
        assert!(!index.has_encrypted_samples());
        assert!(super::CencMp4Index::build(Cursor::new(file.clone())).is_err());

        let mut reader = CencMp4Reader::from_clear_index(Cursor::new(file.clone()), index)?;
        reader.seek(SeekFrom::Start((hvcc_level - 1) as u64))?;
        let mut split_patch = [0u8; 3];
        reader.read_exact(&mut split_patch)?;
        assert_eq!(split_patch[1], 150);

        reader.seek(SeekFrom::Start(0))?;
        let mut normalized = Vec::new();
        reader.read_to_end(&mut normalized)?;
        assert_eq!(normalized.len(), original_len);
        assert_eq!(
            &normalized[original_mdat..original_mdat + 11],
            b"clear-media"
        );
        assert_eq!(normalized[hvcc_level], 150);

        let sps_array = hvcc + 4 + 23;
        let sps_len = usize::from(u16::from_be_bytes([
            normalized[sps_array + 3],
            normalized[sps_array + 4],
        ]));
        let sps_start = sps_array + 5;
        let sps = &normalized[sps_start..sps_start + sps_len];
        let sps_level = test_rbsp_byte_offset(sps, 12).ok_or("SPS level offset missing")?;
        assert_eq!(sps[sps_level], 150);
        Ok(())
    }

    #[test]
    fn keyless_clear_index_rejects_clear_lead_encv_with_unprotected_tenc()
    -> Result<(), Box<dyn std::error::Error>> {
        let file = clear_lead_empty_sample_file();

        // encv+sinf is still a protected sample-entry declaration even though
        // tenc.default_IsProtected is zero and no samples are encrypted in the init segment.
        assert!(super::CencMp4Index::build_for_media(Cursor::new(file.clone())).is_err());

        // The clear-media constructor must reject the track before it can expose any
        // hvcC/VPS/SPS metadata patches from this clear-lead CENC representation.
        assert!(file.windows(4).any(|window| window == b"encv"));
        assert!(file.windows(4).any(|window| window == b"sinf"));
        Ok(())
    }

    #[test]
    fn keyless_clear_index_rejects_protected_zero_sample_tracks()
    -> Result<(), Box<dyn std::error::Error>> {
        let file = protected_empty_sample_file();
        let original = file.clone();

        assert!(super::CencMp4Index::build_for_media(Cursor::new(file.clone())).is_err());
        let defensive_index = std::sync::Arc::new(super::CencMp4Index {
            file_length: file.len() as u64,
            samples: Vec::new(),
            metadata_patches: Vec::new(),
            has_protected_tracks: true,
            lazy_fragments: None,
        });
        assert!(
            CencMp4Reader::from_clear_index(Cursor::new(file.clone()), defensive_index).is_err()
        );
        assert_eq!(
            file, original,
            "the keyless path must preserve original source bytes"
        );
        Ok(())
    }

    #[test]
    fn clear_lead_seig_fails_closed_even_when_a_key_is_available()
    -> Result<(), Box<dyn std::error::Error>> {
        let (ciphertext, encryption) = encrypted_sample();
        let mut file = fragmented_file(&ciphertext, &encryption);
        let tenc_type = file
            .windows(4)
            .position(|window| window == b"tenc")
            .ok_or("fixture tenc exists")?;
        file[tenc_type + 10] = 0;
        file[tenc_type + 11] = 0;

        let mut sgpd_payload = b"seig".to_vec();
        sgpd_payload.extend_from_slice(&1_u32.to_be_bytes());
        sgpd_payload.extend_from_slice(&[0, 0, 1, 8]);
        sgpd_payload.extend_from_slice(&[0x55; 16]);
        let sgpd = full_box(b"sgpd", 0, &sgpd_payload);
        let mut sbgp_payload = b"seig".to_vec();
        sbgp_payload.extend_from_slice(&1_u32.to_be_bytes());
        sbgp_payload.extend_from_slice(&1_u32.to_be_bytes());
        sbgp_payload.extend_from_slice(&1_u32.to_be_bytes());
        let sbgp = full_box(b"sbgp", 0, &sbgp_payload);
        let mut sample_groups = sgpd;
        sample_groups.extend_from_slice(&sbgp);

        let moof_type = file
            .windows(4)
            .position(|window| window == b"moof")
            .ok_or("fixture moof exists")?;
        let moof_start = moof_type - 4;
        let old_moof_size = u32::from_be_bytes(file[moof_start..moof_type].try_into()?) as usize;
        let traf_type = file
            .windows(4)
            .position(|window| window == b"traf")
            .ok_or("fixture traf exists")?;
        let traf_start = traf_type - 4;
        let old_traf_size = u32::from_be_bytes(file[traf_start..traf_type].try_into()?) as usize;
        let insertion = traf_start + old_traf_size;
        file.splice(insertion..insertion, sample_groups.iter().copied());
        let new_traf_size = u32::try_from(old_traf_size + sample_groups.len())?;
        file[traf_start..traf_start + 4].copy_from_slice(&new_traf_size.to_be_bytes());
        let new_moof_size = u32::try_from(old_moof_size + sample_groups.len())?;
        file[moof_start..moof_start + 4].copy_from_slice(&new_moof_size.to_be_bytes());

        assert!(matches!(
            CencMp4Index::build_lazy(Cursor::new(file)),
            Err(crate::MediaError::InvalidBox(_))
        ));
        Ok(())
    }

    #[test]
    fn public_cenc_read_apis_reject_unresolved_lazy_indexes()
    -> Result<(), Box<dyn std::error::Error>> {
        let (ciphertext, encryption) = encrypted_sample();
        let file = fragmented_file(&ciphertext, &encryption);
        let index = Arc::new(CencMp4Index::build_lazy(Cursor::new(file.clone()))?);
        assert!(index.is_lazy());
        assert!(matches!(
            CencStreamTransform::new(Arc::clone(&index), Some(&KEY), 0),
            Err(crate::MediaError::InvalidInput(_))
        ));
        let mut reader = CencMp4Reader::from_index(Cursor::new(file), index, &KEY);
        let mut output = [0_u8; 32];
        let error = reader
            .read(&mut output)
            .err()
            .ok_or("lazy index must not return bytes")?;
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        Ok(())
    }

    #[test]
    fn clear_fmp4_index_stops_after_first_mdat_without_scanning_every_fragment()
    -> Result<(), Box<dyn std::error::Error>> {
        let file = clear_hevc_file();
        let mdat_payload = file
            .windows(11)
            .position(|window| window == b"clear-media")
            .ok_or("clear media fixture missing")?;
        let mdat_start = mdat_payload - 8;
        let mut fragmented = file[..mdat_start].to_vec();
        for index in 0..128u8 {
            fragmented.extend_from_slice(&box_bytes(b"moof", &vec![0xa5; 4096]));
            fragmented.extend_from_slice(&box_bytes(b"mdat", &[index; 16]));
        }
        assert!(fragmented.len() > 512 * 1024);

        let read_bytes = Arc::new(AtomicUsize::new(0));
        let reader = CountingReader {
            inner: Cursor::new(fragmented),
            read_bytes: Arc::clone(&read_bytes),
        };
        let index = super::CencMp4Index::build_for_media(reader)?;
        assert!(!index.has_protected_tracks());
        assert!(!index.has_encrypted_samples());
        assert!(
            read_bytes.load(Ordering::Relaxed) < 128 * 1024,
            "clear-media indexing read too much data before its first metadata result: {} bytes",
            read_bytes.load(Ordering::Relaxed)
        );
        Ok(())
    }

    #[test]
    fn protected_hevc_cenc_reader_normalizes_codec_metadata_and_keeps_decryption()
    -> Result<(), Box<dyn std::error::Error>> {
        let (ciphertext, encryption) = encrypted_sample();
        let file = progressive_file_with_entry(&ciphertext, &encryption, hevc_visual_entry(true));
        let hvcc = file
            .windows(4)
            .position(|window| window == b"hvcC")
            .ok_or("hvcC fixture missing")?;
        let hvcc_level = hvcc + 4 + 12;
        let index = std::sync::Arc::new(super::CencMp4Index::build(Cursor::new(file.clone()))?);
        let mut reader = CencMp4Reader::from_index(Cursor::new(file.clone()), index, &KEY);
        let mut output = Vec::new();
        reader.read_to_end(&mut output)?;
        assert_eq!(output.len(), file.len());
        let sample_offset = file.len() - ciphertext.len();
        assert_eq!(&output[sample_offset..], PLAIN);
        assert_eq!(output[hvcc_level], 150);
        assert!(output.windows(4).any(|window| window == b"hvc1"));
        assert!(!output.windows(4).any(|window| window == b"encv"));
        assert!(!output.windows(4).any(|window| window == b"sinf"));
        Ok(())
    }

    #[test]
    fn hevc_nal_length_prefix_remains_clear_across_64k_reads()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut plaintext = vec![0x5a; 128 * 1024 + 97];
        let nal_length = u32::try_from(plaintext.len() - 4)?;
        plaintext[..4].copy_from_slice(&nal_length.to_be_bytes());
        let encryption = SampleEncryptionEntry {
            iv: IV.to_vec(),
            subsamples: vec![SubsampleEncryption {
                clear_bytes: 4,
                encrypted_bytes: u32::try_from(plaintext.len() - 4)?,
            }],
        };
        let mut ciphertext = plaintext.clone();
        CencCipher::new(&KEY, &IV)?.apply_at_iso23001_7(0, &mut ciphertext[4..])?;
        let file = progressive_file_with_entry(&ciphertext, &encryption, hevc_visual_entry(true));
        let index = Arc::new(CencMp4Index::build(Cursor::new(file.clone()))?);
        let mut reader = CencMp4Reader::from_index(Cursor::new(file.clone()), index, &KEY);
        let mut actual = Vec::with_capacity(file.len());
        let mut chunk = [0u8; 64 * 1024];
        loop {
            let count = reader.read(&mut chunk)?;
            if count == 0 {
                break;
            }
            actual.extend_from_slice(&chunk[..count]);
        }
        assert_eq!(actual.len(), file.len());
        let sample_start = file.len() - plaintext.len();
        assert_eq!(&actual[sample_start..], plaintext.as_slice());
        assert_eq!(
            &actual[sample_start..sample_start + 4],
            &nal_length.to_be_bytes()
        );
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod stream_transform_tests {
    use super::{CencMp4Index, CencStreamTransform, MetadataPatch};
    use std::sync::Arc;

    #[test]
    fn metadata_patch_is_applied_across_chunk_boundaries() {
        let index = Arc::new(CencMp4Index {
            file_length: 12,
            samples: Vec::new(),
            metadata_patches: vec![MetadataPatch {
                offset: 4,
                bytes: b"ABCD".to_vec(),
            }],
            has_protected_tracks: false,
            lazy_fragments: None,
        });
        let mut transform = CencStreamTransform::new(index, None, 0).unwrap();
        let mut first = b"01234".to_vec();
        transform.transform_chunk(&mut first).unwrap();
        assert_eq!(&first, b"0123A");
        let mut second = b"56789".to_vec();
        transform.transform_chunk(&mut second).unwrap();
        assert_eq!(&second, b"BCD89");
        assert_eq!(transform.position(), 10);
    }

    #[test]
    fn clear_chunks_advance_without_touching_adjacent_metadata_patches() {
        let index = Arc::new(CencMp4Index {
            file_length: 16,
            samples: Vec::new(),
            metadata_patches: vec![MetadataPatch {
                offset: 8,
                bytes: b"ABCD".to_vec(),
            }],
            has_protected_tracks: false,
            lazy_fragments: None,
        });
        let mut transform = CencStreamTransform::new(index, None, 0).unwrap();
        assert!(!transform.next_chunk_needs_transform(8));
        transform.advance_clear(8).unwrap();
        assert_eq!(transform.position(), 8);
        assert!(transform.next_chunk_needs_transform(1));
        assert!(transform.advance_clear(1).is_err());
        assert_eq!(transform.position(), 8);

        let mut patch = b"x".to_vec();
        transform.transform_chunk(&mut patch).unwrap();
        assert_eq!(&patch, b"A");
        assert_eq!(transform.position(), 9);
    }

    #[test]
    fn clear_chunk_advance_rejects_overflow_without_moving_position() {
        let index = Arc::new(CencMp4Index {
            file_length: u64::MAX,
            samples: Vec::new(),
            metadata_patches: Vec::new(),
            has_protected_tracks: false,
            lazy_fragments: None,
        });
        let mut transform = CencStreamTransform::new(index, None, u64::MAX - 1).unwrap();
        assert!(transform.advance_clear(2).is_err());
        assert_eq!(transform.position(), u64::MAX - 1);
    }

    #[test]
    fn protected_index_fails_closed_without_a_key() {
        let index = Arc::new(CencMp4Index {
            file_length: 8,
            samples: Vec::new(),
            metadata_patches: Vec::new(),
            has_protected_tracks: true,
            lazy_fragments: None,
        });
        assert!(CencStreamTransform::new(index, None, 0).is_err());
    }

    #[test]
    fn transformer_rejects_non_contiguous_overrun() {
        let index = Arc::new(CencMp4Index {
            file_length: 4,
            samples: Vec::new(),
            metadata_patches: Vec::new(),
            has_protected_tracks: false,
            lazy_fragments: None,
        });
        let mut transform = CencStreamTransform::new(index, None, 0).unwrap();
        assert!(
            transform
                .transform_chunk(b"12345".to_vec().as_mut_slice())
                .is_err()
        );
    }
}
