// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Section-framed `profile.bin` v2 (`PNKPROF\x02`) encoder, validator, and decoder.
//!
//! Keeps full backward compatibility with the 8888-byte legacy v1 `Profile` (`0x504e5052`)
//! and signals legacy intermediate caches (`PNKPROF\x01`) for silent on-device recompile.

use std::ffi::CStr;
use std::fs;
use std::path::Path;

/// Legacy v1 `Profile.magic` (`b"RPNP"` little-endian).
pub const PROFILE_V1_MAGIC: u32 = 0x504e_5052;
/// Legacy v1 fixed binary size in bytes.
pub const PROFILE_V1_SIZE: usize = 8888;
/// Legacy intermediate cache magic (`PNKPROF\x01`).
pub const PROFILE_V1_CACHE_MAGIC: [u8; 8] = *b"PNKPROF\x01";
/// Framed v2 container magic (`PNKPROF\x02`, `0x02464F52504B4E50` LE).
pub const PROFILE_V2_MAGIC: [u8; 8] = *b"PNKPROF\x02";
/// Container format version stored at header offset `0x08`.
pub const PROFILE_V2_VERSION: u32 = 2;
/// Fixed header size before the section entry table.
pub const PROFILE_V2_HEADER_SIZE: usize = 32;
/// Fixed size of each `SectionEntry` record.
pub const SECTION_ENTRY_SIZE: usize = 16;
/// Maximum allowed `profile.bin` v2 file size (4 MiB).
pub const MAX_PROFILE_V2_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of sections in a v2 container.
pub const MAX_SECTIONS: usize = 16;
/// Hard limit on declared `[[controls]]` entries.
pub const MAX_KIT_CONTROLS: u16 = 32;
/// Hard limit on declared `[[device_rules]]` entries.
pub const MAX_DEVICE_RULES: u16 = 64;

/// Header flag: `CONTROLS_TABLE` section present.
pub const FLAG_HAS_CONTROLS: u32 = 1 << 0;
/// Header flag: `DEVICE_RULES` section present.
pub const FLAG_HAS_DEVICE_RULES: u32 = 1 << 1;
/// Header flag: `BASE_PROFILE_V1` section present.
pub const FLAG_HAS_V1_BASE: u32 = 1 << 2;
const KNOWN_FLAGS_MASK: u32 = FLAG_HAS_CONTROLS | FLAG_HAS_DEVICE_RULES | FLAG_HAS_V1_BASE;

/// Section tag: exact 8888-byte legacy v1 `Profile` struct.
pub const TAG_BASE_PROFILE_V1: u16 = 0x0001;
/// Section tag: validated `[[controls]]` table.
pub const TAG_CONTROLS_TABLE: u16 = 0x0002;
/// Section tag: validated `[[device_rules]]` table.
pub const TAG_DEVICE_RULES: u16 = 0x0003;
/// Section tag: pre-validated defaults map.
pub const TAG_KIT_DEFAULTS_MAP: u16 = 0x0004;
/// Unknown section tags at or above this threshold are safely skipped.
pub const TAG_OPTIONAL_MIN: u16 = 0x8000;

/// Header classification based on the leading 8 bytes of a profile file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileMagicKind {
    V1Legacy,
    V1CacheRecompile,
    V2Framed,
    Unknown,
}

/// Framed table section payload (`u16 count`, `u16 meta`, `u32 payload_len`, UTF-8 bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramedTableSection {
    pub count: u16,
    pub meta: u16,
    pub payload: String,
}

/// Input/output model for encoding and decoding a `PNKPROF\x02` container.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileV2Data {
    pub base_v1: Option<Vec<u8>>,
    pub controls: Option<FramedTableSection>,
    pub device_rules: Option<FramedTableSection>,
    pub defaults_map: Option<String>,
    pub extra_optional: Vec<(u16, u16, Vec<u8>)>,
}

/// Classifies a profile blob strictly from its first 8 bytes.
pub fn classify_profile_magic(bytes: &[u8]) -> ProfileMagicKind {
    if bytes.len() >= 8 {
        if bytes[..8] == PROFILE_V2_MAGIC {
            return ProfileMagicKind::V2Framed;
        }
        if bytes[..8] == PROFILE_V1_CACHE_MAGIC {
            return ProfileMagicKind::V1CacheRecompile;
        }
    }
    if bytes.len() >= 4 {
        let m = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if m == PROFILE_V1_MAGIC {
            return ProfileMagicKind::V1Legacy;
        }
    }
    ProfileMagicKind::Unknown
}

/// IEEE 802.3 CRC-32 matching `zlib.crc32` / `pnk-profile`.
pub fn crc32_ieee(chunks: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for chunk in chunks {
        for &byte in *chunk {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
    }
    !crc
}

fn pad4(len: usize) -> usize {
    (4 - (len % 4)) % 4
}

fn push_table_section(out: &mut Vec<u8>, s: &FramedTableSection) -> Result<(), &'static str> {
    if s.payload.as_bytes().contains(&0) {
        return Err("profile v2: table payload contains embedded NUL");
    }
    out.extend_from_slice(&s.count.to_le_bytes());
    out.extend_from_slice(&s.meta.to_le_bytes());
    let len = u32::try_from(s.payload.len()).map_err(|_| "profile v2: payload too large")?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.payload.as_bytes());
    Ok(())
}

fn decode_table_section(bytes: &[u8], max_count: u16) -> Result<FramedTableSection, &'static str> {
    if bytes.len() < 8 {
        return Err("profile v2: truncated table section header");
    }
    let count = u16::from_le_bytes([bytes[0], bytes[1]]);
    let meta = u16::from_le_bytes([bytes[2], bytes[3]]);
    let pool_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if count > max_count {
        return Err("profile v2: table entry count exceeds hard limit");
    }
    let end = 8usize
        .checked_add(pool_len)
        .ok_or("profile v2: table length overflow")?;
    if end > bytes.len() {
        return Err("profile v2: table string pool past section end");
    }
    let raw = &bytes[8..end];
    if raw.contains(&0) {
        return Err("profile v2: table string pool contains embedded NUL");
    }
    let payload = std::str::from_utf8(raw)
        .map_err(|_| "profile v2: invalid UTF-8 in table section")?
        .to_owned();
    Ok(FramedTableSection {
        count,
        meta,
        payload,
    })
}

/// Encodes `data` into a CRC-32-verified, 4-byte-aligned `PNKPROF\x02` container.
pub fn encode_profile_v2(data: &ProfileV2Data) -> Result<Vec<u8>, &'static str> {
    let mut sections: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    let mut flags = 0u32;

    if let Some(ref base) = data.base_v1 {
        if base.len() != PROFILE_V1_SIZE {
            return Err("profile v2: BASE_PROFILE_V1 must be exactly 8888 bytes");
        }
        sections.push((TAG_BASE_PROFILE_V1, 1, base.clone()));
        flags |= FLAG_HAS_V1_BASE;
    }
    if let Some(ref ctl) = data.controls {
        if ctl.count > MAX_KIT_CONTROLS || ctl.meta > 2 {
            return Err("profile v2: invalid controls table count or trust tier");
        }
        let mut buf = Vec::with_capacity(8 + ctl.payload.len());
        push_table_section(&mut buf, ctl)?;
        sections.push((TAG_CONTROLS_TABLE, 1, buf));
        flags |= FLAG_HAS_CONTROLS;
    }
    if let Some(ref rules) = data.device_rules {
        if rules.count > MAX_DEVICE_RULES || rules.meta != 0 {
            return Err("profile v2: invalid device rules count or reserved field");
        }
        let mut buf = Vec::with_capacity(8 + rules.payload.len());
        push_table_section(&mut buf, rules)?;
        sections.push((TAG_DEVICE_RULES, 1, buf));
        flags |= FLAG_HAS_DEVICE_RULES;
    }
    if let Some(ref defaults) = data.defaults_map {
        if defaults.as_bytes().contains(&0) {
            return Err("profile v2: defaults map contains embedded NUL");
        }
        sections.push((TAG_KIT_DEFAULTS_MAP, 1, defaults.as_bytes().to_vec()));
    }
    for (tag, version, payload) in &data.extra_optional {
        if *tag < TAG_OPTIONAL_MIN {
            return Err("profile v2: extra section tag must be >= 0x8000");
        }
        sections.push((*tag, *version, payload.clone()));
    }
    if sections.is_empty() || sections.len() > MAX_SECTIONS {
        return Err("profile v2: section count must be in 1..=16");
    }

    let header_end = PROFILE_V2_HEADER_SIZE + sections.len() * SECTION_ENTRY_SIZE;
    let mut out = vec![0u8; header_end];
    let mut table = Vec::with_capacity(sections.len());

    for (tag, version, payload) in &sections {
        let offset = out.len();
        let crc = crc32_ieee(&[payload.as_slice()]);
        out.extend_from_slice(payload);
        out.resize(out.len() + pad4(payload.len()), 0);
        table.push((offset, payload.len(), *tag, *version, crc));
    }
    if out.len() > MAX_PROFILE_V2_BYTES {
        return Err("profile v2: container exceeds 4 MiB limit");
    }

    let total_len = out.len() as u32;
    out[0..8].copy_from_slice(&PROFILE_V2_MAGIC);
    out[8..12].copy_from_slice(&PROFILE_V2_VERSION.to_le_bytes());
    out[12..16].copy_from_slice(&flags.to_le_bytes());
    out[16..20].copy_from_slice(&total_len.to_le_bytes());
    out[24..28].copy_from_slice(&(sections.len() as u32).to_le_bytes());
    out[28..32].copy_from_slice(&0u32.to_le_bytes());

    for (i, (offset, len, tag, version, crc)) in table.into_iter().enumerate() {
        let pos = PROFILE_V2_HEADER_SIZE + i * SECTION_ENTRY_SIZE;
        out[pos..pos + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        out[pos + 4..pos + 8].copy_from_slice(&(len as u32).to_le_bytes());
        out[pos + 8..pos + 10].copy_from_slice(&tag.to_le_bytes());
        out[pos + 10..pos + 12].copy_from_slice(&version.to_le_bytes());
        out[pos + 12..pos + 16].copy_from_slice(&crc.to_le_bytes());
    }

    let hcrc = crc32_ieee(&[&out[0..20], &out[24..]]);
    out[20..24].copy_from_slice(&hcrc.to_le_bytes());
    Ok(out)
}

/// Validates and decodes a `PNKPROF\x02` container without partial reads.
pub fn decode_profile_v2(bytes: &[u8]) -> Result<ProfileV2Data, &'static str> {
    if bytes.len() < PROFILE_V2_HEADER_SIZE {
        return Err("profile v2: truncated header");
    }
    if bytes.len() > MAX_PROFILE_V2_BYTES {
        return Err("profile v2: exceeds 4 MiB limit");
    }
    if bytes[0..8] != PROFILE_V2_MAGIC {
        return Err("profile v2: bad magic");
    }
    let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if version != PROFILE_V2_VERSION {
        return Err("profile v2: unsupported version");
    }
    let flags = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    if (flags & !KNOWN_FLAGS_MASK) != 0 {
        return Err("profile v2: non-zero reserved flags");
    }
    let total_size = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
    if total_size != bytes.len() {
        return Err("profile v2: total_size mismatch");
    }
    let stored_hcrc = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let computed_hcrc = crc32_ieee(&[&bytes[0..20], &bytes[24..]]);
    if stored_hcrc != computed_hcrc {
        return Err("profile v2: header CRC-32 mismatch");
    }
    let section_count = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as usize;
    let reserved = u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]);
    if reserved != 0 || section_count == 0 || section_count > MAX_SECTIONS {
        return Err("profile v2: invalid section count or reserved header field");
    }

    let header_end = PROFILE_V2_HEADER_SIZE + section_count * SECTION_ENTRY_SIZE;
    if header_end > bytes.len() {
        return Err("profile v2: truncated section table");
    }

    let mut entries = Vec::with_capacity(section_count);
    let mut ranges = Vec::with_capacity(section_count);
    for i in 0..section_count {
        let pos = PROFILE_V2_HEADER_SIZE + i * SECTION_ENTRY_SIZE;
        let offset = u32::from_le_bytes([
            bytes[pos],
            bytes[pos + 1],
            bytes[pos + 2],
            bytes[pos + 3],
        ]) as usize;
        let length = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let tag = u16::from_le_bytes([bytes[pos + 8], bytes[pos + 9]]);
        let sec_ver = u16::from_le_bytes([bytes[pos + 10], bytes[pos + 11]]);
        let sec_crc = u32::from_le_bytes([
            bytes[pos + 12],
            bytes[pos + 13],
            bytes[pos + 14],
            bytes[pos + 15],
        ]);
        if offset % 4 != 0 || offset < header_end {
            return Err("profile v2: unaligned or out-of-bounds section offset");
        }
        let end = offset
            .checked_add(length)
            .ok_or("profile v2: section length overflow")?;
        if end > bytes.len() {
            return Err("profile v2: section extends past end of file");
        }
        ranges.push((offset, end));
        entries.push((offset, end, tag, sec_ver, sec_crc));
    }

    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err("profile v2: overlapping sections");
        }
    }

    let mut out = ProfileV2Data::default();
    for (offset, end, tag, sec_ver, sec_crc) in entries {
        let slice = &bytes[offset..end];
        if crc32_ieee(&[slice]) != sec_crc {
            return Err("profile v2: section CRC-32 mismatch");
        }
        match tag {
            TAG_BASE_PROFILE_V1 => {
                if slice.len() != PROFILE_V1_SIZE {
                    return Err("profile v2: BASE_PROFILE_V1 has wrong length");
                }
                out.base_v1 = Some(slice.to_vec());
            }
            TAG_CONTROLS_TABLE => {
                let tbl = decode_table_section(slice, MAX_KIT_CONTROLS)?;
                if tbl.meta > 2 {
                    return Err("profile v2: invalid trust tier in CONTROLS_TABLE");
                }
                out.controls = Some(tbl);
            }
            TAG_DEVICE_RULES => {
                let tbl = decode_table_section(slice, MAX_DEVICE_RULES)?;
                if tbl.meta != 0 {
                    return Err("profile v2: non-zero reserved field in DEVICE_RULES");
                }
                out.device_rules = Some(tbl);
            }
            TAG_KIT_DEFAULTS_MAP => {
                if slice.contains(&0) {
                    return Err("profile v2: KIT_DEFAULTS_MAP contains embedded NUL");
                }
                let s = std::str::from_utf8(slice)
                    .map_err(|_| "profile v2: invalid UTF-8 in KIT_DEFAULTS_MAP")?;
                out.defaults_map = Some(s.to_owned());
            }
            t if t >= TAG_OPTIONAL_MIN => {
                out.extra_optional.push((t, sec_ver, slice.to_vec()));
            }
            _ => {
                return Err("profile v2: unknown required section tag");
            }
        }
    }

    if (flags & FLAG_HAS_V1_BASE != 0) && out.base_v1.is_none() {
        return Err("profile v2: FLAG_HAS_V1_BASE set without section");
    }
    if (flags & FLAG_HAS_CONTROLS != 0) && out.controls.is_none() {
        return Err("profile v2: FLAG_HAS_CONTROLS set without section");
    }
    if (flags & FLAG_HAS_DEVICE_RULES != 0) && out.device_rules.is_none() {
        return Err("profile v2: FLAG_HAS_DEVICE_RULES set without section");
    }
    Ok(out)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Reads a `profile.bin` (v1, v1 cache, or v2 framed) and returns a JSON summary for JNI callers.
pub fn load_profile_v2_json(path: &Path) -> Result<String, &'static str> {
    use std::io::Read as _;
    let file = fs::File::open(path).map_err(|_| "profile: cannot open profile.bin")?;
    let limit = MAX_PROFILE_V2_BYTES as u64 + 1;
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| "profile: cannot read profile.bin")?;
    if bytes.len() > MAX_PROFILE_V2_BYTES {
        return Err("profile v2: exceeds 4 MiB limit");
    }
    match classify_profile_magic(&bytes) {
        ProfileMagicKind::V1Legacy => {
            if bytes.len() != PROFILE_V1_SIZE {
                return Err("profile: v1 size mismatch");
            }
            Ok(
                "{\"ok\":true,\"format\":\"v1\",\"trust_tier\":0,\
                 \"controls_count\":0,\"device_rules_count\":0}"
                    .to_owned(),
            )
        }
        ProfileMagicKind::V1CacheRecompile => Ok(
            "{\"ok\":true,\"format\":\"v1_cache\",\"recompile\":true,\
             \"trust_tier\":0,\"controls_count\":0,\"device_rules_count\":0}"
                .to_owned(),
        ),
        ProfileMagicKind::V2Framed => {
            let data = decode_profile_v2(&bytes)?;
            let trust_tier = data.controls.as_ref().map_or(0, |c| c.meta);
            let controls_count = data.controls.as_ref().map_or(0, |c| c.count);
            let rules_count = data.device_rules.as_ref().map_or(0, |r| r.count);
            let ctl_json = data
                .controls
                .as_ref()
                .map_or("null", |c| c.payload.as_str());
            let rules_json = data
                .device_rules
                .as_ref()
                .map_or("null", |r| r.payload.as_str());
            let defaults_json = data.defaults_map.as_deref().unwrap_or("null");
            Ok(format!(
                "{{\"ok\":true,\"format\":\"v2\",\"trust_tier\":{trust_tier},\
                 \"controls_count\":{controls_count},\"device_rules_count\":{rules_count},\
                 \"controls_payload\":{ctl_p},\"device_rules_payload\":{rul_p},\
                 \"defaults_payload\":{def_p}}}",
                ctl_p = json_escape(ctl_json),
                rul_p = json_escape(rules_json),
                def_p = json_escape(defaults_json),
            ))
        }
        ProfileMagicKind::Unknown => Err("profile: unrecognized magic"),
    }
}

pub(crate) fn c_err(msg: &str) -> &'static CStr {
    match msg {
        "profile v2: truncated header" => c"profile v2: truncated header",
        "profile v2: exceeds 4 MiB limit" => c"profile v2: exceeds 4 MiB limit",
        "profile v2: bad magic" => c"profile v2: bad magic",
        "profile v2: unsupported version" => c"profile v2: unsupported version",
        "profile v2: non-zero reserved flags" => c"profile v2: non-zero reserved flags",
        "profile v2: total_size mismatch" => c"profile v2: total_size mismatch",
        "profile v2: header CRC-32 mismatch" => c"profile v2: header CRC-32 mismatch",
        "profile v2: section CRC-32 mismatch" => c"profile v2: section CRC-32 mismatch",
        "profile v2: overlapping sections" => c"profile v2: overlapping sections",
        "profile v2: unknown required section tag" => c"profile v2: unknown required section tag",
        _ => c"profile v2: invalid container",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_v1() -> Vec<u8> {
        let mut b = vec![0u8; PROFILE_V1_SIZE];
        b[0..4].copy_from_slice(&PROFILE_V1_MAGIC.to_le_bytes());
        b
    }

    #[test]
    fn crc32_matches_standard_vector() {
        assert_eq!(crc32_ieee(&[b"123456789"]), 0xcbf4_3926);
    }

    #[test]
    fn round_trips_all_sections_and_skips_unknown_optional_tag() {
        let data = ProfileV2Data {
            base_v1: Some(sample_v1()),
            controls: Some(FramedTableSection {
                count: 2,
                meta: 1,
                payload: "[{\"id\":\"ao\"}]".into(),
            }),
            device_rules: Some(FramedTableSection {
                count: 1,
                meta: 0,
                payload: "[{\"id\":\"r1\"}]".into(),
            }),
            defaults_map: Some("{\"ao\":\"balanced\"}".into()),
            extra_optional: vec![(0x8001, 1, b"future".to_vec())],
        };
        let encoded = encode_profile_v2(&data).unwrap();
        assert_eq!(classify_profile_magic(&encoded), ProfileMagicKind::V2Framed);
        let decoded = decode_profile_v2(&encoded).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn rejects_bad_crc_reserved_flags_overlap_and_unknown_core_tag() {
        let data = ProfileV2Data {
            base_v1: Some(sample_v1()),
            controls: Some(FramedTableSection {
                count: 1,
                meta: 0,
                payload: "[]".into(),
            }),
            ..ProfileV2Data::default()
        };
        let encoded = encode_profile_v2(&data).unwrap();

        let mut flipped = encoded.clone();
        *flipped.last_mut().unwrap() ^= 1;
        assert!(decode_profile_v2(&flipped).is_err());

        let mut bad_flags = encoded.clone();
        bad_flags[12..16].copy_from_slice(&(1u32 << 31).to_le_bytes());
        let hcrc = crc32_ieee(&[&bad_flags[0..20], &bad_flags[24..]]);
        bad_flags[20..24].copy_from_slice(&hcrc.to_le_bytes());
        assert!(decode_profile_v2(&bad_flags).is_err());

        let mut core_tag = encoded.clone();
        let tag_pos = PROFILE_V2_HEADER_SIZE + 8;
        core_tag[tag_pos..tag_pos + 2].copy_from_slice(&0x0099u16.to_le_bytes());
        let hcrc2 = crc32_ieee(&[&core_tag[0..20], &core_tag[24..]]);
        core_tag[20..24].copy_from_slice(&hcrc2.to_le_bytes());
        assert!(decode_profile_v2(&core_tag).is_err());

        let mut overlap = encoded;
        let second_off = PROFILE_V2_HEADER_SIZE + SECTION_ENTRY_SIZE;
        let first_off = u32::from_le_bytes([
            overlap[PROFILE_V2_HEADER_SIZE],
            overlap[PROFILE_V2_HEADER_SIZE + 1],
            overlap[PROFILE_V2_HEADER_SIZE + 2],
            overlap[PROFILE_V2_HEADER_SIZE + 3],
        ]);
        overlap[second_off..second_off + 4].copy_from_slice(&first_off.to_le_bytes());
        let hcrc3 = crc32_ieee(&[&overlap[0..20], &overlap[24..]]);
        overlap[20..24].copy_from_slice(&hcrc3.to_le_bytes());
        assert!(decode_profile_v2(&overlap).is_err());
    }

    #[test]
    fn classifies_v1_legacy_and_v1_cache_magics() {
        assert_eq!(
            classify_profile_magic(&sample_v1()),
            ProfileMagicKind::V1Legacy
        );
        assert_eq!(
            classify_profile_magic(b"PNKPROF\x01rest"),
            ProfileMagicKind::V1CacheRecompile
        );
        assert_eq!(classify_profile_magic(b"NOPE1234"), ProfileMagicKind::Unknown);
    }
}
