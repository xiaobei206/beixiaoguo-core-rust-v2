//! Bounded HEVC hvcC level normalization for MP4 metadata.
//!
//! This parser independently implements the required public H.265 / ISO BMFF
//! syntax. It does not copy or rewrite media samples, box sizes, or offsets.
//! Only an over-declared level is lowered; already lower levels are untouched.

const MAX_HVCC_ARRAYS: usize = 64;
const MAX_HVCC_NALS: usize = 4096;
const FALLBACK_DPB_FRAMES: u32 = 8;
const MAX_DPB_FRAMES: u32 = 16;
const CONSERVATIVE_FPS: u64 = 60;
const MAX_DPB_PIC_BUF: u64 = 6;

#[derive(Clone, Copy)]
struct LevelLimit {
    idc: u8,
    max_luma_picture: u64,
    max_luma_rate: u64,
}

const LEVEL_LIMITS: [LevelLimit; 13] = [
    LevelLimit {
        idc: 30,
        max_luma_picture: 36_864,
        max_luma_rate: 552_960,
    },
    LevelLimit {
        idc: 60,
        max_luma_picture: 122_880,
        max_luma_rate: 3_686_400,
    },
    LevelLimit {
        idc: 63,
        max_luma_picture: 245_760,
        max_luma_rate: 7_372_800,
    },
    LevelLimit {
        idc: 90,
        max_luma_picture: 552_960,
        max_luma_rate: 16_588_800,
    },
    LevelLimit {
        idc: 93,
        max_luma_picture: 983_040,
        max_luma_rate: 33_177_600,
    },
    LevelLimit {
        idc: 120,
        max_luma_picture: 2_228_224,
        max_luma_rate: 66_846_720,
    },
    LevelLimit {
        idc: 123,
        max_luma_picture: 2_228_224,
        max_luma_rate: 133_693_440,
    },
    LevelLimit {
        idc: 150,
        max_luma_picture: 8_912_896,
        max_luma_rate: 267_386_880,
    },
    LevelLimit {
        idc: 153,
        max_luma_picture: 8_912_896,
        max_luma_rate: 534_773_760,
    },
    LevelLimit {
        idc: 156,
        max_luma_picture: 8_912_896,
        max_luma_rate: 1_069_547_520,
    },
    LevelLimit {
        idc: 180,
        max_luma_picture: 35_651_584,
        max_luma_rate: 1_069_547_520,
    },
    LevelLimit {
        idc: 183,
        max_luma_picture: 35_651_584,
        max_luma_rate: 2_139_095_040,
    },
    LevelLimit {
        idc: 186,
        max_luma_picture: 35_651_584,
        max_luma_rate: 4_278_190_080,
    },
];

/// Returns byte patches relative to the hvcC payload. If hvcC is malformed,
/// no patch is made. A missing or malformed VPS falls back to eight DPB frames.
fn valid_hevc_nal_header(nal: &[u8], expected_type: u8) -> bool {
    nal.len() >= 2
        && nal[0] & 0x80 == 0
        && ((nal[0] >> 1) & 0x3f) == expected_type
        && (nal[1] & 0x07) != 0
}

pub(crate) fn level_patches(payload: &[u8]) -> Option<Vec<(usize, u8)>> {
    if payload.len() < 23 || payload[0] != 1 {
        return None;
    }

    let current_level = payload[12];
    let high_tier = payload[1] & 0x20 != 0;
    let array_count = usize::from(payload[22]);
    if array_count > MAX_HVCC_ARRAYS {
        return None;
    }

    let mut cursor = 23usize;
    let mut total_nals = 0usize;
    let mut vps_count = 0usize;
    let mut malformed_vps = false;
    let mut required_dpb = 1u32;
    let mut sps_width = 0u32;
    let mut sps_height = 0u32;
    let mut has_sps = false;
    let mut parameter_set_offsets = Vec::new();

    for _ in 0..array_count {
        let array_header = *payload.get(cursor)?;
        cursor = cursor.checked_add(1)?;
        if array_header & 0x40 != 0 {
            return None;
        }
        let nal_type = array_header & 0x3f;
        let count_end = cursor.checked_add(2)?;
        let count_bytes = payload.get(cursor..count_end)?;
        let nal_count = usize::from(u16::from_be_bytes([count_bytes[0], count_bytes[1]]));
        cursor = count_end;
        total_nals = total_nals.checked_add(nal_count)?;
        if total_nals > MAX_HVCC_NALS {
            return None;
        }

        for _ in 0..nal_count {
            let length_end = cursor.checked_add(2)?;
            let length_bytes = payload.get(cursor..length_end)?;
            let nal_length = usize::from(u16::from_be_bytes([length_bytes[0], length_bytes[1]]));
            cursor = length_end;
            if nal_length < 2 {
                return None;
            }
            let nal_start = cursor;
            let nal_end = nal_start.checked_add(nal_length)?;
            let nal = payload.get(nal_start..nal_end)?;

            match nal_type {
                32 => {
                    vps_count = vps_count.checked_add(1)?;
                    match parse_vps_max_dpb(nal) {
                        Some(frames) => {
                            required_dpb = required_dpb.max(frames);
                            let offset = rbsp_byte_offset(nal, 15)?;
                            parameter_set_offsets.push(nal_start.checked_add(offset)?);
                        }
                        None => {
                            malformed_vps = true;
                        }
                    }
                }
                33 => {
                    let metadata = parse_sps_metadata(nal)?;
                    sps_width = sps_width.max(metadata.width);
                    sps_height = sps_height.max(metadata.height);
                    required_dpb = required_dpb.max(metadata.max_dpb_frames);
                    has_sps = true;
                    let offset = rbsp_byte_offset(nal, 12)?;
                    parameter_set_offsets.push(nal_start.checked_add(offset)?);
                }
                _ => {}
            }
            cursor = nal_end;
        }
    }

    if cursor != payload.len() || !has_sps || sps_width == 0 || sps_height == 0 {
        return None;
    }
    if vps_count == 0 || malformed_vps {
        required_dpb = required_dpb.max(FALLBACK_DPB_FRAMES);
    }
    required_dpb = required_dpb.clamp(1, MAX_DPB_FRAMES);

    let target_level = select_level(
        u64::from(sps_width),
        u64::from(sps_height),
        required_dpb,
        high_tier,
    )?;
    if current_level <= target_level {
        return None;
    }

    let mut patches = Vec::with_capacity(parameter_set_offsets.len() + 1);
    patches.push((12, target_level));
    for offset in parameter_set_offsets {
        if payload.get(offset).is_some_and(|byte| *byte > target_level) {
            patches.push((offset, target_level));
        }
    }
    Some(patches)
}

fn select_level(width: u64, height: u64, required_dpb: u32, high_tier: bool) -> Option<u8> {
    let picture_size = width.checked_mul(height)?;
    let picture_rate = picture_size.checked_mul(CONSERVATIVE_FPS)?;
    let max_dimension_sq = width.checked_mul(width)?.max(height.checked_mul(height)?);

    LEVEL_LIMITS.iter().find_map(|level| {
        if high_tier && level.idc < 120 {
            return None;
        }
        if picture_size > level.max_luma_picture
            || picture_rate > level.max_luma_rate
            || max_dimension_sq > level.max_luma_picture.checked_mul(8)?
        {
            return None;
        }

        // ITU-T H.265 Annex A MaxDpbSize scaling for the current picture size.
        let max_dpb = if picture_size <= (level.max_luma_picture >> 2) {
            4 * MAX_DPB_PIC_BUF
        } else if picture_size <= (level.max_luma_picture >> 1) {
            2 * MAX_DPB_PIC_BUF
        } else if picture_size <= ((3 * level.max_luma_picture) >> 2) {
            (4 * MAX_DPB_PIC_BUF) / 3
        } else {
            MAX_DPB_PIC_BUF
        };
        (u64::from(required_dpb) <= max_dpb.min(u64::from(MAX_DPB_FRAMES))).then_some(level.idc)
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SpsMetadata {
    width: u32,
    height: u32,
    max_dpb_frames: u32,
}

fn parse_sps_metadata(nal: &[u8]) -> Option<SpsMetadata> {
    if !valid_hevc_nal_header(nal, 33) {
        return None;
    }
    let rbsp = remove_emulation_prevention(&nal[2..])?;
    let mut bits = BitReader::new(&rbsp);

    bits.skip(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus_one = usize::try_from(bits.read_bits(3)?).ok()?;
    if max_sub_layers_minus_one > 6 {
        return None;
    }
    bits.skip(1)?; // sps_temporal_id_nesting_flag
    skip_profile_tier_level(&mut bits, max_sub_layers_minus_one)?;

    if bits.read_ue()? > 15 {
        return None;
    }
    let chroma_format_idc = bits.read_ue()?;
    if chroma_format_idc > 3 {
        return None;
    }
    if chroma_format_idc == 3 {
        bits.skip(1)?; // separate_colour_plane_flag
    }
    let width = bits.read_ue()?;
    let height = bits.read_ue()?;
    if width == 0 || height == 0 {
        return None;
    }
    if bits.read_bit()? {
        for _ in 0..4 {
            bits.read_ue()?; // conformance_window offsets
        }
    }

    if bits.read_ue()? > 8 || bits.read_ue()? > 8 || bits.read_ue()? > 12 {
        return None;
    }
    let ordering_info_present = bits.read_bit()?;
    let first_layer = if ordering_info_present {
        0
    } else {
        max_sub_layers_minus_one
    };
    let mut max_dpb_frames = 1u32;
    for _ in first_layer..=max_sub_layers_minus_one {
        let frames = bits.read_ue()?.checked_add(1)?;
        if frames > MAX_DPB_FRAMES {
            return None;
        }
        let reorder_frames = bits.read_ue()?;
        if reorder_frames >= frames {
            return None;
        }
        bits.read_ue()?; // sps_max_latency_increase_plus1
        max_dpb_frames = max_dpb_frames.max(frames);
    }

    Some(SpsMetadata {
        width,
        height,
        max_dpb_frames,
    })
}

fn skip_profile_tier_level(
    bits: &mut BitReader<'_>,
    max_sub_layers_minus_one: usize,
) -> Option<()> {
    bits.skip(96)?; // general profile_tier_level including general_level_idc
    let mut sub_layer_flags = [(false, false); 7];
    for flag in sub_layer_flags.iter_mut().take(max_sub_layers_minus_one) {
        *flag = (bits.read_bit()?, bits.read_bit()?);
    }
    if max_sub_layers_minus_one > 0 {
        bits.skip((8 - max_sub_layers_minus_one).checked_mul(2)?)?;
    }
    for (profile_present, level_present) in sub_layer_flags.iter().take(max_sub_layers_minus_one) {
        if *profile_present {
            bits.skip(88)?;
        }
        if *level_present {
            bits.skip(8)?;
        }
    }
    Some(())
}

fn parse_vps_max_dpb(nal: &[u8]) -> Option<u32> {
    if nal.len() < 2 || nal[0] & 0x80 != 0 || (nal[0] >> 1) & 0x3f != 32 || nal[1] & 0x07 == 0 {
        return None;
    }
    let rbsp = remove_emulation_prevention(&nal[2..])?;
    let mut bits = BitReader::new(&rbsp);
    bits.skip(12)?;
    let max_sub_layers_minus_one = usize::try_from(bits.read_bits(3)?).ok()?;
    if max_sub_layers_minus_one > 6 {
        return None;
    }
    // temporal nesting + reserved bits + profile_tier_level general fields.
    bits.skip(17 + 96)?;

    let mut sub_layer_flags = [(false, false); 7];
    for flag in sub_layer_flags.iter_mut().take(max_sub_layers_minus_one) {
        *flag = (bits.read_bit()?, bits.read_bit()?);
    }
    if max_sub_layers_minus_one > 0 {
        bits.skip((8 - max_sub_layers_minus_one).checked_mul(2)?)?;
    }
    for (profile_present, level_present) in sub_layer_flags.iter().take(max_sub_layers_minus_one) {
        if *profile_present {
            bits.skip(88)?;
        }
        if *level_present {
            bits.skip(8)?;
        }
    }

    let ordering_present = bits.read_bit()?;
    let first_layer = if ordering_present {
        0
    } else {
        max_sub_layers_minus_one
    };
    let mut max_frames = 1u32;
    for _ in first_layer..=max_sub_layers_minus_one {
        let frames = bits.read_ue()?.checked_add(1)?;
        if frames > MAX_DPB_FRAMES {
            return None;
        }
        max_frames = max_frames.max(frames);
        bits.read_ue()?;
        bits.read_ue()?;
    }
    Some(max_frames)
}

fn remove_emulation_prevention(ebsp: &[u8]) -> Option<Vec<u8>> {
    let mut rbsp = Vec::with_capacity(ebsp.len());
    let mut zero_count = 0usize;
    let mut cursor = 0usize;
    while cursor < ebsp.len() {
        let byte = ebsp[cursor];
        if zero_count == 2 && byte == 3 {
            let next = *ebsp.get(cursor.checked_add(1)?)?;
            if next > 3 {
                return None;
            }
            zero_count = 0;
            cursor = cursor.checked_add(1)?;
            continue;
        }
        rbsp.push(byte);
        zero_count = if byte == 0 {
            zero_count.saturating_add(1)
        } else {
            0
        };
        cursor = cursor.checked_add(1)?;
    }
    Some(rbsp)
}

fn rbsp_byte_offset(nal: &[u8], target: usize) -> Option<usize> {
    if nal.len() < 3 {
        return None;
    }
    let mut rbsp_index = 0usize;
    let mut zero_count = 0usize;
    for (offset, byte) in nal.iter().enumerate().skip(2) {
        if zero_count == 2 && *byte == 3 {
            let next = *nal.get(offset.checked_add(1)?)?;
            if next > 3 {
                return None;
            }
            zero_count = 0;
            continue;
        }
        if rbsp_index == target {
            return Some(offset);
        }
        zero_count = if *byte == 0 {
            zero_count.saturating_add(1)
        } else {
            0
        };
        rbsp_index = rbsp_index.checked_add(1)?;
    }
    None
}

struct BitReader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn read_bit(&mut self) -> Option<bool> {
        let byte = *self.bytes.get(self.position / 8)?;
        let shift = 7usize.checked_sub(self.position % 8)?;
        self.position = self.position.checked_add(1)?;
        Some(((byte >> shift) & 1) != 0)
    }

    fn read_bits(&mut self, count: usize) -> Option<u64> {
        if count > 64 {
            return None;
        }
        let mut value = 0u64;
        for _ in 0..count {
            value = value.checked_shl(1)? | u64::from(self.read_bit()?);
        }
        Some(value)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        let end = self.position.checked_add(count)?;
        if end > self.bytes.len().checked_mul(8)? {
            return None;
        }
        self.position = end;
        Some(())
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut leading_zero_bits = 0u32;
        loop {
            if self.read_bit()? {
                break;
            }
            leading_zero_bits = leading_zero_bits.checked_add(1)?;
            if leading_zero_bits > 31 {
                return None;
            }
        }
        let suffix = self.read_bits(usize::try_from(leading_zero_bits).ok()?)?;
        let base = (1u64.checked_shl(leading_zero_bits)?).checked_sub(1)?;
        u32::try_from(base.checked_add(suffix)?).ok()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{level_patches, parse_sps_metadata, parse_vps_max_dpb, select_level};

    struct BitWriter {
        bits: Vec<bool>,
    }
    impl BitWriter {
        fn new() -> Self {
            Self { bits: Vec::new() }
        }
        fn write_bits(&mut self, value: u64, count: usize) {
            for shift in (0..count).rev() {
                let bit = shift < u64::BITS as usize && ((value >> shift) & 1) != 0;
                self.bits.push(bit);
            }
        }
        fn write_ue(&mut self, value: u32) {
            let code_num = u64::from(value) + 1;
            let width = usize::try_from(u64::BITS - code_num.leading_zeros()).unwrap();
            for _ in 1..width {
                self.bits.push(false);
            }
            self.write_bits(code_num, width);
        }
        fn finish(mut self) -> Vec<u8> {
            self.bits.push(true);
            while self.bits.len() % 8 != 0 {
                self.bits.push(false);
            }
            self.bits
                .chunks(8)
                .map(|chunk| {
                    chunk
                        .iter()
                        .fold(0u8, |value, bit| (value << 1) | u8::from(*bit))
                })
                .collect()
        }
    }

    fn to_ebsp(rbsp: &[u8]) -> Vec<u8> {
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

    fn test_vps(dpb_frames: u32) -> Vec<u8> {
        let mut bits = BitWriter::new();
        bits.write_bits(0, 12);
        bits.write_bits(0, 3);
        bits.write_bits(0, 17);
        bits.write_bits(0, 88);
        bits.write_bits(186, 8);
        bits.bits.push(true);
        bits.write_ue(dpb_frames - 1);
        bits.write_ue(0);
        bits.write_ue(0);
        let mut nal = vec![0x40, 0x01];
        nal.extend_from_slice(&to_ebsp(&bits.finish()));
        nal
    }

    fn test_sps_with_fields(level: u8, width: u32, height: u32, dpb_frames: u32) -> Vec<u8> {
        let mut bits = BitWriter::new();
        bits.write_bits(0, 4);
        bits.write_bits(0, 3);
        bits.bits.push(true);
        bits.write_bits(0, 88);
        bits.write_bits(u64::from(level), 8);
        bits.write_ue(0); // sps_seq_parameter_set_id
        bits.write_ue(1); // chroma_format_idc
        bits.write_ue(width);
        bits.write_ue(height);
        bits.bits.push(false); // conformance_window_flag
        bits.write_ue(0); // bit_depth_luma_minus8
        bits.write_ue(0); // bit_depth_chroma_minus8
        bits.write_ue(0); // log2_max_pic_order_cnt_lsb_minus4
        bits.bits.push(true); // sps_sub_layer_ordering_info_present_flag
        bits.write_ue(dpb_frames - 1);
        bits.write_ue(0); // sps_max_num_reorder_pics
        bits.write_ue(0); // sps_max_latency_increase_plus1
        let rbsp = bits.finish();
        let mut nal = vec![0x42, 0x01];
        nal.extend_from_slice(&to_ebsp(&rbsp));
        nal
    }

    fn test_sps(level: u8) -> Vec<u8> {
        test_sps_with_fields(level, 1920, 1080, 1)
    }

    fn test_hvcc(dpb: Option<u32>) -> Vec<u8> {
        test_hvcc_with_sps(dpb, 186, 1920, 1080, 1)
    }

    fn test_hvcc_with_sps(
        dpb: Option<u32>,
        sps_level: u8,
        width: u32,
        height: u32,
        sps_dpb_frames: u32,
    ) -> Vec<u8> {
        let mut payload = vec![0u8; 23];
        payload[0] = 1;
        payload[12] = 186;
        payload[22] = if dpb.is_some() { 2 } else { 1 };
        if let Some(frames) = dpb {
            let vps = test_vps(frames);
            payload.extend_from_slice(&[0xa0, 0, 1]);
            payload.extend_from_slice(&(u16::try_from(vps.len()).unwrap()).to_be_bytes());
            payload.extend_from_slice(&vps);
        }
        let sps = test_sps_with_fields(sps_level, width, height, sps_dpb_frames);
        payload.extend_from_slice(&[0xa1, 0, 1]);
        payload.extend_from_slice(&(u16::try_from(sps.len()).unwrap()).to_be_bytes());
        payload.extend_from_slice(&sps);
        payload
    }

    #[test]
    fn selects_lowest_level_that_honors_picture_rate_and_dpb() {
        assert_eq!(select_level(1920, 1080, 6, false), Some(123));
        assert_eq!(select_level(1920, 1080, 8, false), Some(150));
        assert_eq!(select_level(1280, 720, 7, false), Some(120));
    }

    #[test]
    fn parses_vps_dpb_and_rejects_truncated_vps() {
        assert_eq!(parse_vps_max_dpb(&test_vps(6)), Some(6));
        assert_eq!(parse_vps_max_dpb(&test_vps(8)), Some(8));
        assert_eq!(parse_vps_max_dpb(&[0x40, 0x01]), None);
    }

    #[test]
    fn sps_coded_dimensions_and_dpb_drive_level_selection_without_vps() {
        let sps = test_sps_with_fields(186, 1000, 500, 10);
        assert_eq!(
            parse_sps_metadata(&sps),
            Some(super::SpsMetadata {
                width: 1000,
                height: 500,
                max_dpb_frames: 10,
            })
        );
        assert_eq!(select_level(1000, 500, 8, false), Some(93));
        assert_eq!(select_level(1000, 500, 10, false), Some(120));

        let payload = test_hvcc_with_sps(None, 186, 1000, 500, 10);
        assert!(level_patches(&payload).unwrap().contains(&(12, 120)));
        assert!(parse_sps_metadata(&test_sps_with_fields(186, 1000, 500, 17)).is_none());
    }

    #[test]
    fn rewrites_hvcc_and_parameter_set_levels() {
        let mut payload = test_hvcc(Some(8));
        let patches = level_patches(&payload).unwrap();
        assert_eq!(patches.len(), 3);
        for (offset, value) in patches {
            payload[offset] = value;
        }
        assert_eq!(payload[12], 150);
    }

    #[test]
    fn absent_or_malformed_vps_uses_eight_frame_requirement() {
        let mut payload = test_hvcc(None);
        let patches = level_patches(&payload).unwrap();
        for (offset, value) in patches {
            payload[offset] = value;
        }
        assert_eq!(payload[12], 150);

        let mut malformed = test_hvcc(Some(8));
        malformed[28] = 0;
        let patches = level_patches(&malformed).unwrap();
        for (offset, value) in patches {
            malformed[offset] = value;
        }
        assert_eq!(malformed[12], 150);
    }

    #[test]
    fn truncated_vps_falls_back_and_low_sps_is_never_raised() {
        let mut payload = vec![0u8; 23];
        payload[0] = 1;
        payload[12] = 186;
        payload[22] = 2;
        let truncated_vps = [0x40u8, 0x01, 0x00, 0x00];
        payload.extend_from_slice(&[0xa0, 0, 1]);
        payload.extend_from_slice(&(truncated_vps.len() as u16).to_be_bytes());
        payload.extend_from_slice(&truncated_vps);
        let sps = test_sps(0);
        payload.extend_from_slice(&[0xa1, 0, 1]);
        payload.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        payload.extend_from_slice(&sps);

        let patches = level_patches(&payload).unwrap();
        assert_eq!(patches, vec![(12, 150)]);
    }

    #[test]
    fn rejects_invalid_sps_nal_header() {
        let mut payload = test_hvcc(None);
        payload[28] |= 0x80;
        assert!(level_patches(&payload).is_none());
    }

    #[test]
    fn keeps_existing_lower_level_and_refuses_truncated_records() {
        let mut payload = test_hvcc(Some(8));
        payload[12] = 150;
        assert!(level_patches(&payload).is_none());
        assert!(level_patches(&payload[..12]).is_none());
    }
}
