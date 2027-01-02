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
    // (the level an image would be read at comes from implicit derivatives; its size does not)
    no(&body(&[ins(105, &[UINT, 40, ONE, ONE])]), "operation 105");
    for query in [103, 104, 106, 107] {
        let more: &[u32] = if query == 103 { &[ONE] } else { &[] };
        let w = body(&[ins(query, &[&[UINT, 40, ONE][..], more].concat())]);
        assert!(cs_merge(&w, m).is_ok(), "operation {query}");
    }
    // a pointer that a value picks could lead to another buffer in each of the two workgroups
    for cap in [4441, 4442] {
        no(&with_capability(&plain(size), cap), "pointers picked");
    }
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

/// `w` with one more capability.
fn with_capability(w: &[u32], cap: u32) -> Vec<u32> {
    [&w[..5], &[2 << 16 | 17, cap], &w[5..]].concat()
}

/// `w` with the first instruction of `op` whose operands begin with `start` replaced by `new`.
fn swapped(w: &[u32], op: u32, start: &[u32], new: &[u32]) -> Vec<u32> {
    let mut i = 5;
    while w[i] & 0xffff != op || !w[i + 1..].starts_with(start) {
        i += (w[i] >> 16) as usize;
    }
    [&w[..i], new, &w[i + (w[i] >> 16) as usize..]].concat()
}

/// The rewrite reads both built-ins as one type and wherever it needs them.
#[test]
fn built_ins_it_could_not_write_down_are_refused() {
    let m = Merge { axis: 0, n: 2 };
    let w = plain([8, 8, 1]);
    let no = |w: &[u32], why: &str| assert_eq!(cs_merge(w, m).unwrap_err(), why);
    let entry = |ids: &[u32]| {
        let new = ins(15, &[&[5, MAIN, 0x6e69_616d, 0], ids].concat());
        swapped(&w, 15, &[5, MAIN], &new)
    };
    assert!(cs_merge(&entry(&[GLOBAL, OWN, GROUP]), m).is_ok());
    no(
        &entry(&[GROUP, GLOBAL]),
        "a built-in missing in the interface",
    );
    no(&entry(&[]), "a built-in missing in the interface");
    // a longer name; and one whose only word is the variable's ID
    let named = [&[5, MAIN, 0x6e69_616d, 0x6e69_616d, 0][..], &[GROUP, OWN]].concat();
    assert!(cs_merge(&swapped(&w, 15, &[5, MAIN], &ins(15, &named)), m).is_ok());
    let hidden = [5, MAIN, OWN, GROUP];
    no(
        &swapped(&w, 15, &[5, MAIN], &ins(15, &hidden)),
        "a built-in missing in the interface",
    );
    // WorkgroupId as signed integers beside LocalInvocationId as unsigned ones; both signed is one type again
    let signed = |of: &[u32]| {
        let types = [
            ins(21, &[40, 32, 1]),
            ins(23, &[41, 40, 3]),
            ins(32, &[42, 1, 41]),
        ];
        let mut w = module([8, 8, 1], &[], &[], &[]);
        for &id in of {
            w = swapped(&w, 59, &[IN_VEC3, id], &ins(59, &[42, id, 1]));
        }
        // (before the first variable)
        let first = swapped(&w, 43, &[UINT, ZERO], &types.concat());
        let zero = ins(43, &[UINT, ZERO, 0]);
        let at = first.windows(3).position(|x| x == [42, 1, 41]).unwrap() + 3;
        [&first[..at], &zero, &first[at..]].concat()
    };
    no(&signed(&[GROUP]), "built-ins of two types");
    no(&signed(&[OWN]), "built-ins of two types");
    assert!(cs_merge(&signed(&[]), m).is_ok());
    assert!(cs_merge(&signed(&[GROUP, OWN]), m).is_ok());
    // two of the three numbers, 16 bits, and a group of decorations that gives a variable the built-in
    let of = |old: &[u32], new: Vec<u32>| swapped(&w, new[0] & 0xffff, old, &new);
    no(
        &of(&[VEC3], ins(23, &[VEC3, UINT, 2])),
        "a built-in of another type",
    );
    no(
        &of(&[UINT], ins(21, &[UINT, 16, 0])),
        "a built-in of another type",
    );
    no(
        &module(
            [8, 8, 1],
            &[ins(71, &[50, 11, 27]), ins(73, &[50])],
            &[],
            &[],
        ),
        "a built-in of another type",
    );
}

const BOOL: u32 = 27;
const YES: u32 = 28;
/// A storage buffer and another, a constant buffer and an old-style storage buffer, their pointers to a number.
const STORAGE: [u32; 2] = [29, 30];
const CONSTANT: u32 = 31;
const OLD: u32 = 32;
const TO_STORAGE: u32 = 33;
const TO_UNIFORM: u32 = 34;
/// A storage image and one that is a view of a buffer, as read from their variables.
const PICTURE: u32 = 35;
const TEXELS: u32 = 36;
const TEXTURE: u32 = 37;
/// A function that reads the first storage buffer.
const READER: u32 = 38;

/// A module with all of those: `before` its loop, `inside` it, `after` it.
fn looping(before: &[Vec<u32>], inside: &[Vec<u32>], after: &[Vec<u32>]) -> Vec<u32> {
    let global = [
        ins(20, &[BOOL]),
        ins(41, &[BOOL, YES]),
        ins(30, &[100, UINT]),
        ins(30, &[101, UINT]),
        ins(32, &[102, 12, 100]),
        ins(32, &[TO_STORAGE, 12, UINT]),
        ins(32, &[103, 2, 100]),
        ins(32, &[104, 2, 101]),
        ins(32, &[TO_UNIFORM, 2, UINT]),
        ins(59, &[102, STORAGE[0], 12]),
        ins(59, &[102, STORAGE[1], 12]),
        ins(59, &[103, CONSTANT, 2]),
        ins(59, &[104, OLD, 2]),
        ins(32, &[TO_ADDRESS, 5349, UINT]),
        ins(25, &[105, UINT, 1, 0, 0, 0, 2, 0]),
        ins(25, &[106, UINT, 5, 0, 0, 0, 2, 0]),
        ins(25, &[107, UINT, 1, 0, 0, 0, 1, 0]),
        ins(32, &[108, 0, 105]),
        ins(32, &[109, 0, 106]),
        ins(32, &[110, 0, 107]),
        ins(59, &[108, 111, 0]),
        ins(59, &[109, 112, 0]),
        ins(59, &[110, 113, 0]),
    ];
    let decorations = [ins(71, &[100, 2]), ins(71, &[101, 3])];
    let [head, inner, again, done] = [120, 121, 122, 123];
    let images = [
        ins(61, &[105, PICTURE, 111]),
        ins(61, &[106, TEXELS, 112]),
        ins(61, &[107, TEXTURE, 113]),
    ];
    let start = [
        ins(249, &[head]),
        ins(248, &[head]),
        ins(246, &[done, again, 0]),
        ins(249, &[inner]),
        ins(248, &[inner]),
    ];
    let end = [
        ins(250, &[YES, again, done]),
        ins(248, &[again]),
        ins(249, &[head]),
        ins(248, &[done]),
    ];
    let body = [&images[..], before, &start, inside, &end, after].concat();
    let mut w = module([8, 8, 1], &decorations, &global, &body);
    w[3] = 200;
    for i in [
        ins(54, &[VOID, READER, 0, FN]),
        ins(248, &[130]),
        ins(65, &[TO_STORAGE, 131, STORAGE[0], ZERO]),
        ins(61, &[UINT, 132, 131]),
        ins(253, &[]),
        ins(56, &[]),
    ] {
        w.extend(i);
    }
    w
}
const TO_ADDRESS: u32 = 39;

/// A loop may wait for what the other of two workgroups writes, which never comes once both are one.
#[test]
fn a_loop_that_could_wait_is_refused() {
    let ok = |w: &[u32]| cs_merge(w, Merge { axis: 0, n: 2 }).map(|_| ());
    let polls = Err("a loop that reads memory the shader writes".to_owned());
    let load = |class, var, id: u32| {
        [
            ins(65, &[class, id, var, ZERO]),
            ins(61, &[UINT, id + 1, id]),
        ]
    };
    let store = |class, var| [ins(65, &[class, 150, var, ZERO]), ins(62, &[150, ONE])];
    let read = load(TO_STORAGE, STORAGE[0], 140);
    let write = |k: usize| store(TO_STORAGE, STORAGE[k]);
    let picture = [ins(98, &[UINT, 145, PICTURE, ZERO])];
    let texels = [ins(98, &[UINT, 145, TEXELS, ZERO])];
    let to_picture = [ins(99, &[PICTURE, ZERO, ONE])];
    let to_texels = [ins(99, &[TEXELS, ZERO, ONE])];
    let old = load(TO_UNIFORM, OLD, 140);
    let constant = load(TO_UNIFORM, CONSTANT, 140);
    let raw = [
        ins(120, &[TO_ADDRESS, 146, ONE]),
        ins(61, &[UINT, 147, 146, 2, 4]),
    ];
    let to_raw = [
        ins(120, &[TO_ADDRESS, 148, ONE]),
        ins(62, &[148, ONE, 2, 4]),
    ];
    let call = [ins(57, &[VOID, 149, READER])];

    // what it reads itself is written after it, before it, or in it; as another buffer, which may be the same memory
    assert_eq!(ok(&looping(&[], &read, &write(0))), polls);
    assert_eq!(ok(&looping(&write(0), &read, &[])), polls);
    assert_eq!(
        ok(&looping(&[], &[&read[..], &write(0)].concat(), &[])),
        polls
    );
    assert_eq!(ok(&looping(&[], &read, &write(1))), polls);
    assert_eq!(ok(&looping(&[], &old, &store(TO_UNIFORM, OLD))), polls);
    assert_eq!(ok(&looping(&[], &old, &write(0))), polls);
    assert_eq!(ok(&looping(&[], &raw, &write(0))), polls);
    assert_eq!(ok(&looping(&[], &read, &to_raw)), polls);
    assert_eq!(ok(&looping(&[], &picture, &to_picture)), polls);
    assert_eq!(ok(&looping(&[], &texels, &to_texels)), polls);
    assert_eq!(ok(&looping(&[], &texels, &write(0))), polls);
    assert_eq!(ok(&looping(&[], &read, &to_texels)), polls);
    // in a function called there, however deep
    assert_eq!(ok(&looping(&[], &call, &write(0))), polls);
    let mut deep = looping(&[], &[ins(57, &[VOID, 149, 160])], &write(0));
    for i in [
        ins(54, &[VOID, 160, 0, FN]),
        ins(248, &[161]),
        ins(57, &[VOID, 162, READER]),
        ins(253, &[]),
        ins(56, &[]),
    ] {
        deep.extend(i);
    }
    assert_eq!(ok(&deep), polls);

    // nothing to wait for: no write, a read that is not repeated, constants, a texture, images beside buffers
    let fine = [
        looping(&[], &read, &[]),
        looping(&read, &[], &write(0)),
        looping(&[], &[], &[&read[..], &write(0)].concat()),
        looping(&call, &[], &write(0)),
        looping(&[], &write(0), &[]),
        looping(
            &[],
            &constant,
            &[&write(0)[..], &store(TO_UNIFORM, OLD)].concat(),
        ),
        looping(&[], &[ins(95, &[UINT, 145, TEXTURE, ZERO])], &to_picture),
        looping(&[], &read, &to_picture),
        looping(&[], &picture, &write(0)),
    ];
    for (k, w) in fine.iter().enumerate() {
        assert_eq!(ok(w), Ok(()), "{k}");
    }

    // memory that the module says others write, in the decoration or at the access: with a loop only
    let beside = Err("a loop beside memory other workgroups write".to_owned());
    let at = |how: u32| {
        let more: &[u32] = if how & 0x18 != 0 { &[how, ONE] } else { &[how] };
        [
            read[0].clone(),
            ins(61, &[&[UINT, 141, 140][..], more].concat()),
        ]
    };
    let kept = |how: u32| [write(0)[0].clone(), ins(62, &[150, ONE, how])];
    let picture = |how: &[u32]| [ins(98, &[&[UINT, 145, PICTURE, ZERO][..], how].concat())];
    for how in [1, 0x10 | 0x20, 0x20] {
        assert_eq!(ok(&looping(&[], &at(how), &[])), beside, "{how:#x}");
        assert_eq!(ok(&looping(&at(how), &[], &[])), beside, "{how:#x}");
    }
    assert_eq!(ok(&looping(&[], &[], &kept(1))), beside);
    assert_eq!(ok(&looping(&[], &picture(&[0x800]), &[])), beside);
    assert_eq!(ok(&looping(&[], &picture(&[0x600, ONE]), &[])), beside);
    let fetch = [ins(95, &[UINT, 145, TEXTURE, ZERO, 0x800])];
    assert_eq!(ok(&looping(&[], &fetch, &[])), beside);
    let write = [ins(99, &[PICTURE, ZERO, ONE, 0x800])];
    assert_eq!(ok(&looping(&[], &[], &write)), beside);
    assert_eq!(ok(&looping(&[], &at(4), &[])), Ok(()), "Nontemporal");
    for how in [21, 23] {
        let marked = [ins(71, &[GROUP, how])];
        let w = looping(&[], &[], &[]);
        let marked = [&w[..5 + 2 + 3], &marked[0], &w[5 + 2 + 3..]].concat();
        assert_eq!(ok(&marked), beside, "decoration {how}");
    }
    let once = |body: &[Vec<u32>]| {
        let w = looping(&[], &[], &[]);
        // (the loop's way back leads out of it)
        let w = swapped(&w, 249, &[120], &ins(249, &[120]));
        let back = w
            .windows(4)
            .rposition(|x| x == [2 << 16 | 248, 122, 2 << 16 | 249, 120]);
        let mut w = w.clone();
        w[back.unwrap() + 3] = 123;
        let at = w
            .windows(2)
            .position(|x| x == [2 << 16 | 248, 121])
            .unwrap()
            + 2;
        [&w[..at], &body.concat(), &w[at..]].concat()
    };
    assert_eq!(ok(&once(&at(1))), Ok(()), "without a loop none waits");

    // a branch to no block
    let w = swapped(&looping(&[], &[], &[]), 249, &[120], &ins(249, &[199]));
    assert_eq!(ok(&w), Err("a branch to no block".to_owned()));
}
