// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Merged workgroups (`DM_VK_CS_MERGE`): every invocation of a merged dispatch is one of the game's, and what may tell the
//! difference is refused.

use rt_pso::cs_merge::{Merge, cs_merge};
use std::collections::{BTreeSet, HashMap};

const VOID: u32 = 1;
const UINT: u32 = 2;
const VEC3: u32 = 3;
const IN_VEC3: u32 = 4;
const IN_UINT: u32 = 5;
const ZERO: u32 = 6;
const ONE: u32 = 7;
const GROUP: u32 = 8;
const OWN: u32 = 9;
const GLOBAL: u32 = 10;
const MAIN: u32 = 11;
const FN: u32 = 12;
const LABEL: u32 = 13;
/// What the module reads: `WorkgroupId` whole and its y, `LocalInvocationId` whole and its x, `GlobalInvocationId`.
const READS: [u32; 5] = [20, 22, 23, 25, 26];
const BOUND: u32 = 60;

fn ins(op: u32, rest: &[u32]) -> Vec<u32> {
    [&[(rest.len() as u32 + 1) << 16 | op][..], rest].concat()
}

/// A compute shader with workgroups of `size`; `global` and `body` are added before its function and its end.
fn module(
    size: [u32; 3],
    annotations: &[Vec<u32>],
    global: &[Vec<u32>],
    body: &[Vec<u32>],
) -> Vec<u32> {
    let [x, y, z] = size;
    let head = [
        ins(17, &[1]),
        ins(14, &[0, 1]),
        ins(15, &[5, MAIN, 0x6e69_616d, 0, GROUP, OWN, GLOBAL]),
        ins(16, &[MAIN, 17, x, y, z]),
        ins(71, &[GROUP, 11, 26]),
        ins(71, &[OWN, 11, 27]),
        ins(71, &[GLOBAL, 11, 28]),
    ];
    let types = [
        ins(19, &[VOID]),
        ins(21, &[UINT, 32, 0]),
        ins(23, &[VEC3, UINT, 3]),
        ins(32, &[IN_VEC3, 1, VEC3]),
        ins(32, &[IN_UINT, 1, UINT]),
        ins(43, &[UINT, ZERO, 0]),
        ins(43, &[UINT, ONE, 1]),
        ins(59, &[IN_VEC3, GROUP, 1]),
        ins(59, &[IN_VEC3, OWN, 1]),
        ins(59, &[IN_VEC3, GLOBAL, 1]),
        ins(33, &[FN, VOID]),
    ];
    let code = [
        ins(54, &[VOID, MAIN, 0, FN]),
        ins(248, &[LABEL]),
        ins(61, &[VEC3, READS[0], GROUP]),
        ins(65, &[IN_UINT, 21, GROUP, ONE]),
        ins(61, &[UINT, READS[1], 21]),
        ins(61, &[VEC3, READS[2], OWN]),
        ins(65, &[IN_UINT, 24, OWN, ZERO]),
        ins(61, &[UINT, READS[3], 24]),
        ins(61, &[VEC3, READS[4], GLOBAL]),
    ];
    let end = [ins(253, &[]), ins(56, &[])];
    let parts: [&[Vec<u32>]; 7] = [&head, annotations, &types, global, &code, body, &end];
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, BOUND, 0];
    w.extend(parts.into_iter().flatten().flatten());
    w
}

fn plain(size: [u32; 3]) -> Vec<u32> {
    module(size, &[], &[], &[])
}

fn size_of(w: &[u32]) -> [u32; 3] {
    let mut i = 5;
    while w[i] & 0xffff != 16 {
        i += (w[i] >> 16) as usize;
    }
    [w[i + 3], w[i + 4], w[i + 5]]
}

/// What [`READS`] are in one invocation, by the operations a merge adds.
fn run(w: &[u32], group: [u32; 3], own: [u32; 3]) -> [[u32; 3]; 5] {
    let size = size_of(w);
    let global = [0, 1, 2].map(|k| group[k] * size[k] + own[k]);
    let mut v: HashMap<u32, [u32; 3]> = [(GROUP, group), (OWN, own), (GLOBAL, global)].into();
    let mut i = 5;
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        let of = |k: usize| v[&w[i + k]];
        let one = |x| [x, 0, 0];
        let made = match w[i] & 0xffff {
            43 => one(w[i + 3]),
            61 => of(3),
            65 => one(of(3)[of(4)[0] as usize]),
            81 => one(of(3)[w[i + 4] as usize]),
            82 => {
                let mut all = of(4);
                all[w[i + 5] as usize] = of(3)[0];
                all
            }
            194 => one(of(3)[0] >> of(4)[0]),
            196 => one(of(3)[0] << of(4)[0]),
            197 => one(of(3)[0] | of(4)[0]),
            199 => one(of(3)[0] & of(4)[0]),
            _ => {
                i += n;
                continue;
            }
        };
        assert!(v.insert(w[i + 2], made).is_none(), "an ID made twice");
        i += n;
    }
    assert!(v.keys().all(|&id| id < w[3]), "the bound covers every ID");
    READS.map(|id| v[&id])
}

/// Every invocation of a dispatch of `groups`.
fn dispatch(w: &[u32], groups: [u32; 3]) -> Vec<[[u32; 3]; 5]> {
    let size = size_of(w);
    let all = |to: [u32; 3]| {
        (0..to[2])
            .flat_map(move |z| (0..to[1]).flat_map(move |y| (0..to[0]).map(move |x| [x, y, z])))
    };
    all(groups)
        .flat_map(|g| all(size).map(move |own| (g, own)))
        .map(|(g, own)| run(w, g, own))
        .collect()
}

#[test]
fn a_merged_dispatch_has_the_same_invocations() {
    let shapes = [
        [8, 8, 1],
        [32, 1, 1],
        [16, 2, 2],
        [4, 4, 4],
        [1, 1, 1],
        [64, 1, 1],
        [2, 3, 1],
    ];
    for size in shapes {
        let w = plain(size);
        for axis in [0, 1] {
            for n in [2u8, 4, 8] {
                if !size[axis].is_power_of_two()
                    || size.iter().product::<u32>() * u32::from(n) > 128
                {
                    continue;
                }
                let m = Merge {
                    axis: axis as u8,
                    n,
                };
                let merged = cs_merge(&w, m).unwrap();
                let mut groups = [3, 3, 2];
                groups[axis] = 2;
                let mut whole = groups;
                whole[axis] *= u32::from(n);
                let (now, before) = (dispatch(&merged, groups), dispatch(&w, whole));
                assert_eq!(now.len(), before.len(), "{size:?} {m:?}");
                let set = |all: Vec<_>| all.into_iter().collect::<BTreeSet<_>>();
                let (now, before) = (set(now), set(before));
                assert_eq!(
                    before.len() as u32,
                    (size.iter().chain(&whole)).product::<u32>()
                );
                assert_eq!(now, before, "{size:?} {m:?}");
            }
        }
    }
}

#[test]
fn only_large_dispatches_of_small_workgroups_are_merged() {
    let m = |axis, n| Some(Merge { axis, n });
    let cases = [
        ([8, 8, 1], [32, 32, 1], m(0, 2)),
        ([8, 8, 1], [31, 32, 1], m(1, 2)),
        ([8, 8, 1], [31, 33, 1], None),
        ([8, 8, 1], [16, 24, 1], m(0, 2)),
        ([8, 8, 1], [16, 23, 1], None), // 368 workgroups
        ([32, 1, 1], [512, 1, 1], m(0, 4)),
        ([32, 1, 1], [514, 1, 1], None),
        ([3, 8, 1], [128, 128, 1], m(1, 4)), // (24 invocations, 5 fit, a power of two of them)
        ([16, 8, 1], [512, 512, 1], None),
        ([8, 8, 8], [512, 512, 1], None),
        ([0, 8, 1], [512, 512, 1], None),
        ([8, 8, 1], [0, 512, 1], None),
        ([8, 8, 1], [u32::MAX, u32::MAX, u32::MAX], None),
    ];
    for (local, groups, want) in cases {
        assert_eq!(Merge::of(local, groups), want, "{local:?} {groups:?}");
        assert_eq!(Merge::from_code(Merge::code(want)), want);
    }
}

#[test]
fn what_could_tell_the_difference_is_refused() {
    let m = Merge { axis: 0, n: 2 };
    let size = [8, 8, 1];
    let no = |w: &[u32], why: &str| {
        let said = cs_merge(w, m).unwrap_err();
        assert!(said.contains(why), "{said} is not {why}");
    };
    let body = |b: &[Vec<u32>]| module(size, &[], &[], b);
    assert!(cs_merge(&plain(size), m).is_ok());
    // a barrier, a memory barrier, an atomic, a subgroup operation, an implicit derivative, an unknown operation
    no(&body(&[ins(224, &[ONE, ONE, ZERO])]), "operation 224");
    no(&body(&[ins(225, &[ONE, ZERO])]), "operation 225");
    no(
        &body(&[ins(234, &[UINT, 40, 21, ONE, ZERO, ONE])]),
        "operation 234",
    );
    no(&body(&[ins(333, &[UINT, 40, ONE])]), "operation 333");
    no(&body(&[ins(87, &[UINT, 40, ONE, ONE])]), "operation 87");
    no(&body(&[ins(0x7ffe, &[ONE])]), "operation 32766");
    // shared memory, and built-ins that a larger workgroup changes
    let shared = [ins(32, &[40, 4, UINT]), ins(59, &[40, 41, 4])];
    no(&module(size, &[], &shared, &[]), "shared memory");
    for builtin in [24, 25, 29, 36, 38, 40, 41] {
        let w = module(size, &[ins(71, &[42, 11, builtin])], &[], &[]);
        no(&w, &format!("built-in {builtin}"));
    }
    // two workgroups may pick another descriptor of an array; by a constant they cannot
    let array = [
        ins(29, &[40, UINT]),
        ins(32, &[41, 2, 40]),
        ins(59, &[41, 42, 2]),
        ins(32, &[43, 2, UINT]),
    ];
    let pick = |by| module(size, &[], &array, &[ins(65, &[43, 44, 42, by])]);
    no(&pick(READS[1]), "descriptor picked by a variable");
    assert!(cs_merge(&pick(ONE), m).is_ok());
    // a loop that may wait for what another workgroup writes
    let looped = [ins(246, &[45, 46, 0])];
    let coherent = [ins(71, &[GROUP, 23])];
    assert!(cs_merge(&module(size, &[], &[], &looped), m).is_ok());
    no(
        &module(size, &coherent, &[], &looped),
        "a loop beside memory",
    );
    // the built-ins read in a way the rewrite does not follow
    no(
        &body(&[ins(65, &[IN_UINT, 44, OWN, READS[1]])]),
        "variable index",
    );
    no(
        &body(&[ins(83, &[IN_VEC3, 44, OWN])]),
        "given to operation 83",
    );
    // sizes that do not fit, two sizes of which none is a power of two, no module
    let of = |size, n| cs_merge(&plain(size), Merge { axis: 0, n });
    assert!(of([16, 8, 1], 2).is_err());
    assert!(of([3, 8, 1], 2).is_err());
    assert!(of([8, 8, 1], 3).is_err());
    assert!(cs_merge(&[], m).is_err());
    let mut cut = plain(size);
    cut[5] = 0;
    no(&cut, "malformed");
    // an ID past the bound
    no(&body(&[ins(61, &[UINT, 44, 5000])]), "malformed");
}
