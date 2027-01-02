// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pure, deterministic evaluator for declarative `[[device_rules]]` over [`PnDeviceFacts`].

use crate::device_facts::{
    PN_DEVICE_FEAT_AHB_ALIAS, PN_DEVICE_FEAT_DYNAMIC_RENDERING, PN_DEVICE_FEAT_FD_ALIAS,
    PN_DEVICE_FEAT_MESH_SHADER, PN_DEVICE_FEAT_NATIVE_BCN, PN_DEVICE_FEAT_PLACED_MAPS,
    PnDeviceFacts,
};
use crate::hal::{PnDeviceTier, PnGpuBackend};
use std::collections::BTreeMap;

/// Typed value written by a `[[device_rules]]` `set` entry.
#[derive(Clone, Debug, PartialEq)]
pub enum RuleValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

/// Predicate fields for `[[device_rules]].when`. An empty predicate matches every device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceRulePredicate {
    pub backends: Option<Vec<PnGpuBackend>>,
    pub gpu_vendor: Option<u32>,
    pub gpu_device: Option<u32>,
    pub gpu_device_mask: Option<(u32, u32)>,
    pub driver_ids: Option<Vec<u32>>,
    pub driver_version_min: Option<u32>,
    pub driver_version_max: Option<u32>,
    pub vk_api_min: Option<u32>,
    pub ram_gb_min: Option<u16>,
    pub ram_gb_max: Option<u16>,
    pub display_hz_min: Option<u16>,
    pub display_hz_max: Option<u16>,
    pub dual_screen: Option<bool>,
    pub tiers: Option<Vec<PnDeviceTier>>,
    pub feature_all: Vec<String>,
}

impl DeviceRulePredicate {
    /// Returns `true` when no predicate constraint is set (`when = {}`).
    pub fn is_empty(&self) -> bool {
        self.backends.is_none()
            && self.gpu_vendor.is_none()
            && self.gpu_device.is_none()
            && self.gpu_device_mask.is_none()
            && self.driver_ids.is_none()
            && self.driver_version_min.is_none()
            && self.driver_version_max.is_none()
            && self.vk_api_min.is_none()
            && self.ram_gb_min.is_none()
            && self.ram_gb_max.is_none()
            && self.display_hz_min.is_none()
            && self.display_hz_max.is_none()
            && self.dual_screen.is_none()
            && self.tiers.is_none()
            && self.feature_all.is_empty()
    }

    /// Evaluates whether `facts` satisfy every constraint in this predicate.
    ///
    /// Unknown facts (failed Vulkan probe) match only unconditional predicates.
    pub fn matches(&self, facts: &PnDeviceFacts) -> bool {
        if facts.is_unknown() {
            return self.is_empty();
        }
        if let Some(ref list) = self.backends {
            if !list.iter().any(|b| *b as u8 == facts.backend) {
                return false;
            }
        }
        if let Some(vendor) = self.gpu_vendor {
            if facts.gpu_vendor != vendor {
                return false;
            }
        }
        if let Some(device) = self.gpu_device {
            if facts.gpu_device != device {
                return false;
            }
        }
        if let Some((value, mask)) = self.gpu_device_mask {
            if mask == 0 || (value & !mask) != 0 || (facts.gpu_device & mask) != (value & mask) {
                return false;
            }
        }
        if let Some(ref ids) = self.driver_ids {
            if !ids.contains(&facts.driver_id) {
                return false;
            }
        }
        if let Some(min_v) = self.driver_version_min {
            if facts.driver_version < min_v {
                return false;
            }
        }
        if let Some(max_v) = self.driver_version_max {
            if facts.driver_version > max_v {
                return false;
            }
        }
        if let Some(min_api) = self.vk_api_min {
            if facts.vk_api < min_api {
                return false;
            }
        }
        if let Some(min_ram) = self.ram_gb_min {
            if facts.ram_gb < min_ram {
                return false;
            }
        }
        if let Some(max_ram) = self.ram_gb_max {
            if facts.ram_gb > max_ram {
                return false;
            }
        }
        if let Some(min_hz) = self.display_hz_min {
            if facts.display_hz < min_hz {
                return false;
            }
        }
        if let Some(max_hz) = self.display_hz_max {
            if facts.display_hz > max_hz {
                return false;
            }
        }
        if let Some(ds) = self.dual_screen {
            if facts.dual_screen != ds {
                return false;
            }
        }
        if let Some(ref list) = self.tiers {
            if !list.iter().any(|t| *t as u8 == facts.tier) {
                return false;
            }
        }
        for name in &self.feature_all {
            let bit = device_feature_bit(name);
            if bit == 0 || (facts.feature_flags & bit) == 0 {
                return false;
            }
        }
        true
    }
}

/// One validated `[[device_rules]]` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceRule {
    pub id: String,
    pub when: DeviceRulePredicate,
    pub recommend_driver: Option<String>,
    pub set: BTreeMap<String, RuleValue>,
    pub note: Option<String>,
}

/// Deterministic output of [`evaluate_device_rules`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedDefaults {
    pub values: BTreeMap<String, RuleValue>,
    pub source_rule: BTreeMap<String, String>,
    pub matched_rule_ids: Vec<String>,
    pub recommend_driver: Option<String>,
}

/// Maps a declarative `feature_all` token to its `PN_DEVICE_FEAT_*` bit.
pub fn device_feature_bit(name: &str) -> u16 {
    match name {
        "placed_maps" => PN_DEVICE_FEAT_PLACED_MAPS,
        "fd_alias" => PN_DEVICE_FEAT_FD_ALIAS,
        "native_bcn" => PN_DEVICE_FEAT_NATIVE_BCN,
        "mesh_shader" => PN_DEVICE_FEAT_MESH_SHADER,
        "dynamic_rendering" => PN_DEVICE_FEAT_DYNAMIC_RENDERING,
        "ahb_alias" => PN_DEVICE_FEAT_AHB_ALIAS,
        _ => 0,
    }
}

/// Parses and validates a `"<value>/<mask>"` `gpu_device_mask` string.
///
/// Requires `mask != 0` and `(value & !mask) == 0`.
pub fn parse_gpu_device_mask(spec: &str) -> Option<(u32, u32)> {
    let (v_raw, m_raw) = spec.split_once('/')?;
    let val = parse_u32_hex_or_dec(v_raw.trim())?;
    let mask = parse_u32_hex_or_dec(m_raw.trim())?;
    if mask == 0 || (val & !mask) != 0 {
        return None;
    }
    Some((val, mask))
}

fn parse_u32_hex_or_dec(s: &str) -> Option<u32> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u32>().ok()
    }
}

/// Evaluates `rules` in declaration order against `facts`; last matching rule wins per control id.
pub fn evaluate_device_rules(rules: &[DeviceRule], facts: &PnDeviceFacts) -> ResolvedDefaults {
    let mut out = ResolvedDefaults::default();
    for rule in rules {
        if !rule.when.matches(facts) {
            continue;
        }
        out.matched_rule_ids.push(rule.id.clone());
        if let Some(ref drv) = rule.recommend_driver {
            out.recommend_driver = Some(drv.clone());
        }
        for (control_id, val) in &rule.set {
            out.values.insert(control_id.clone(), val.clone());
            out.source_rule.insert(control_id.clone(), rule.id.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hal::VK_VENDOR_QUALCOMM;

    fn adreno_740_facts() -> PnDeviceFacts {
        PnDeviceFacts {
            backend: PnGpuBackend::TurnipAdreno as u8,
            tier: PnDeviceTier::HighEnd as u8,
            dual_screen: true,
            _pad0: 0,
            gpu_vendor: VK_VENDOR_QUALCOMM,
            gpu_device: 0x4305_0a01,
            driver_id: 18,
            driver_version: 240_100,
            vk_api: (1 << 22) | (3 << 12),
            ram_gb: 16,
            display_hz: 120,
            android_sdk: 34,
            feature_flags: PN_DEVICE_FEAT_PLACED_MAPS | PN_DEVICE_FEAT_DYNAMIC_RENDERING,
        }
    }

    #[test]
    fn gpu_device_mask_validation_is_strict() {
        assert_eq!(
            parse_gpu_device_mask("0x43000000/0xff000000"),
            Some((0x4300_0000, 0xff00_0000))
        );
        assert_eq!(parse_gpu_device_mask("0x43000000/0"), None);
        assert_eq!(parse_gpu_device_mask("0x43000001/0xff000000"), None);
        assert_eq!(parse_gpu_device_mask("0x43000000"), None);
    }

    #[test]
    fn last_matching_rule_wins_and_unknown_facts_match_only_empty() {
        let facts = adreno_740_facts();
        let rules = vec![
            DeviceRule {
                id: "base".into(),
                when: DeviceRulePredicate::default(),
                recommend_driver: None,
                set: BTreeMap::from([
                    ("fps".into(), RuleValue::Str("30".into())),
                    ("ao".into(), RuleValue::Str("off".into())),
                ]),
                note: None,
            },
            DeviceRule {
                id: "a7xx".into(),
                when: DeviceRulePredicate {
                    backends: Some(vec![PnGpuBackend::TurnipAdreno]),
                    gpu_vendor: Some(VK_VENDOR_QUALCOMM),
                    gpu_device_mask: parse_gpu_device_mask("0x43000000/0xff000000"),
                    driver_ids: Some(vec![18]),
                    driver_version_min: Some(200_000),
                    driver_version_max: Some(300_000),
                    vk_api_min: Some((1 << 22) | (3 << 12)),
                    ram_gb_min: Some(8),
                    ram_gb_max: Some(24),
                    display_hz_min: Some(60),
                    display_hz_max: Some(144),
                    dual_screen: Some(true),
                    tiers: Some(vec![PnDeviceTier::HighEnd]),
                    feature_all: vec!["placed_maps".into(), "dynamic_rendering".into()],
                    ..DeviceRulePredicate::default()
                },
                recommend_driver: Some("official_turnip".into()),
                set: BTreeMap::from([
                    ("fps".into(), RuleValue::Str("60".into())),
                    ("ao".into(), RuleValue::Str("balanced".into())),
                ]),
                note: Some("High-end Turnip".into()),
            },
            DeviceRule {
                id: "missing_mesh".into(),
                when: DeviceRulePredicate {
                    feature_all: vec!["mesh_shader".into()],
                    ..DeviceRulePredicate::default()
                },
                recommend_driver: Some("system".into()),
                set: BTreeMap::from([("fps".into(), RuleValue::Str("20".into()))]),
                note: None,
            },
        ];

        let resolved = evaluate_device_rules(&rules, &facts);
        assert_eq!(resolved.matched_rule_ids, vec!["base", "a7xx"]);
        assert_eq!(resolved.recommend_driver.as_deref(), Some("official_turnip"));
        assert_eq!(
            resolved.values.get("fps"),
            Some(&RuleValue::Str("60".into()))
        );
        assert_eq!(resolved.source_rule.get("fps").map(String::as_str), Some("a7xx"));

        let unknown = PnDeviceFacts {
            gpu_vendor: 0,
            backend: PnGpuBackend::GenericFallback as u8,
            ..PnDeviceFacts::default()
        };
        let fallback = evaluate_device_rules(&rules, &unknown);
        assert_eq!(fallback.matched_rule_ids, vec!["base"]);
        assert_eq!(fallback.recommend_driver, None);
        assert_eq!(
            fallback.values.get("fps"),
            Some(&RuleValue::Str("30".into()))
        );
    }
}
