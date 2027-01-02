// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Several small workgroups of a compute shader as one (`DM_VK_CS_MERGE`).
//!
//! An Adreno 740 gives every workgroup a pair of waves of its own, so an 8x8 one leaves half of the 128 lanes empty.
//! [`cs_merge`] makes the module's workgroup `n` times as long in one dimension, and each invocation works out which of
//! the game's workgroups it is in; the dispatch then has an `n`th of the groups there. The idea and most of the rules for
//! what may run so are those of peanuts-turnip's `0025-merge-small-workgroups.patch` (davdxpx, GPL-3.0-only), which does it
//! in the driver.
//!
//! The result stays the same because nothing in the module can tell: it has no barrier, shared memory, atomic or subgroup
//! operation, and no descriptor is picked by a value that may differ between two workgroups.

use crate::operands::{Ids, instructions};
use crate::spv::*;
use crate::words::table;

/// Invocations a workgroup may have after the merge: what the pair of waves holds, and what every Vulkan device takes.
const LANES: u32 = 128;
/// Under this many workgroups a dispatch does not fill the GPU, and merged ones only wait for each other: on Adreno 740 up
/// to about 200 were slower merged, from about 500 on they were not (peanuts-turnip's measurement and limit).
const LEAST_GROUPS: u64 = 384;

const EM_LOCAL_SIZE_ID: u32 = 38;
const DEC_VOLATILE: u32 = 21;
const DEC_COHERENT: u32 = 23;

/// How workgroups are merged: `n` of them side by side in dimension `axis`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Merge {
    pub axis: u8,
    pub n: u8,
}

impl Merge {
    /// For the `groups` of a dispatch with workgroups of `local` invocations; none where it does not help or fit.
    pub fn of(local: [u32; 3], groups: [u32; 3]) -> Option<Self> {
        let size = local
            .iter()
            .try_fold(1u32, |all, &l| all.checked_mul(l))
            .filter(|s| (1..=LANES / 2).contains(s))?;
        let all = groups
            .iter()
            .try_fold(1u64, |all, &g| all.checked_mul(g.into()))?;
        if all < LEAST_GROUPS {
            return None;
        }
        let n = 1 << (LANES / size).ilog2();
        (0..2)
            .find(|&a| local[a].is_power_of_two() && groups[a] % n == 0)
            .map(|a| Self {
                axis: a as u8,
                n: n as u8,
            })
    }

    /// As one number, 0: none.
    pub fn code(of: Option<Self>) -> u64 {
        of.map_or(0, |m| u64::from(m.axis) << 8 | u64::from(m.n))
    }

    pub fn from_code(code: u64) -> Option<Self> {
        let (axis, n) = ((code >> 8) as u8, code as u8);
        (n > 1).then_some(Self { axis, n })
    }
}

/// The operations a merged module may have, beside constants, types, decorations and debug information: they compute from
/// their operands, or read and write memory of the invocation's own accord. Everything else (barriers, atomics, subgroup
/// operations, derivatives, what is not known here) leaves the module as it is.
fn harmless(op: u32) -> bool {
    matches!(op,
        0..=8 | 10..=12 | 14..=17 | 19..=30 | 32 | 33 | 39 | 41..=46 | 48..=52 // debug, modes, types, constants
        | 54..=57 | 59 | 61 | 62 | 65 | 66 | 68 | 71..=75 // functions, memory
        | 77..=84 | 86 | 88 | 90 | 92 | 94..=101 | 103..=107 // composites, images with a level of their own
        | 109..=124 | 126..=152 | 154..=205 // conversions, arithmetic, bits, comparisons
        | 245..=255 | 317 | 330 | 331 | 332 | 400 | 401 // control flow, copies
        | 5380 | 5381)
}

/// What an ID is, as far as the rules ask.
#[derive(Clone, Copy, Default, PartialEq)]
enum Is {
    #[default]
    Other,
    Constant(u32),
    /// A descriptor array, or a pointer to its variable's type.
    Array,
    /// `WorkgroupId` or `LocalInvocationId`.
    Variable(u32),
    /// A pointer to one component of it.
    Part(u32, u32),
}

/// The module with its workgroup `m.n` times as long in dimension `m.axis`; the reason where it may not.
pub fn cs_merge(w: &[u32], m: Merge) -> Result<Vec<u32>, String> {
    let (axis, n) = (usize::from(m.axis), u32::from(m.n));
    if axis > 1
        || n < 2
        || !n.is_power_of_two()
        || w.len() < 5
        || w[0] != SPV_MAGIC
        || w[3] > 0x3f_ffff
    {
        return Err("no module, or no such merge".into());
    }
    let bound = w[3] as usize;
    let mut is = table::<Is>(bound).ok_or("out of memory")?;
    let mut types = table::<[u32; 3]>(bound).ok_or("out of memory")?;
    let mut size = None;
    let (mut entries, mut looped, mut shared) = (0, false, false);
    let mut ids = Ids::default();
    for i in instructions(&w[5..]) {
        let op = i.first().ok_or("malformed module")? & 0xffff;
        if !harmless(op) {
            return Err(format!("operation {op}"));
        }
        // (one whose operands are not all known could use an ID the rules below ask about)
        if !ids.read(i) {
            return Err(format!("unknown form of operation {op}"));
        }
        let mut named = ids
            .positions
            .iter()
            .map(|&p| p as usize)
            .chain([ids.result]);
        if !named.all(|p| p == 0 || (i[p] as usize) < bound) {
            return Err("malformed module".into());
        }
        match (op, i) {
            (OP_ENTRY_POINT, _) => entries += 1,
            (OP_EXECUTION_MODE, &[_, _, EM_LOCAL_SIZE, x, y, z]) => size = Some([x, y, z]),
            (OP_EXECUTION_MODE, &[_, _, mode, ..])
                if mode == EM_LOCAL_SIZE_ID || (5289..=5290).contains(&mode) =>
            {
                return Err(format!("execution mode {mode}"));
            }
            (OP_DECORATE, &[_, id, DEC_BUILTIN, b]) => match b {
                BI_WORKGROUP_ID | BI_LOCAL_INVOCATION_ID => is[id as usize] = Is::Variable(b),
                BI_GLOBAL_INVOCATION_ID => {} // (the same number either way)
                _ => return Err(format!("built-in {b}")),
            },
            (OP_MEMBER_DECORATE, &[_, _, _, DEC_BUILTIN, b]) => {
                return Err(format!("built-in {b}"));
            }
            (OP_DECORATE, &[_, _, DEC_COHERENT | DEC_VOLATILE])
            | (OP_MEMBER_DECORATE, &[_, _, _, DEC_COHERENT | DEC_VOLATILE]) => shared = true,
            (OP_CONSTANT, &[_, _, id, v]) => is[id as usize] = Is::Constant(v),
            (OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY, &[_, id, ..]) => is[id as usize] = Is::Array,
            (OP_TYPE_VECTOR, &[_, id, of, _]) => types[id as usize] = [OP_TYPE_VECTOR, of, 0],
            (OP_TYPE_POINTER, &[_, id, class, to]) => {
                types[id as usize] = [OP_TYPE_POINTER, class, to];
            }
            (OP_VARIABLE, &[_, ty, id, class, ..]) => {
                let to = types[ty as usize][2] as usize;
                match class {
                    SC_WORKGROUP | SC_TASK_PAYLOAD => return Err("shared memory".into()),
                    SC_UNIFORM_CONSTANT | SC_UNIFORM | SC_STORAGE_BUFFER if is[to] == Is::Array => {
                        is[id as usize] = Is::Array;
                    }
                    _ => {}
                }
            }
            (OP_LOOP_MERGE, _) => looped = true,
            _ => {}
        }
    }
    let size = size
        .filter(|_| entries == 1)
        .ok_or("no workgroup size of one entry point")?;
    let long = size[axis];
    let whole = size.iter().try_fold(n, |all, &l| all.checked_mul(l));
    if !long.is_power_of_two() || whole.is_none_or(|all| all > LANES) {
        return Err(format!("workgroups of {}x{}x{}", size[0], size[1], size[2]));
    }
    if looped && shared {
        return Err("a loop beside memory other workgroups write".into());
    }
    rewrite(w, &mut is, &types, axis, n, long)
}

fn rewrite(
    w: &[u32],
    is: &mut [Is],
    types: &[[u32; 3]],
    axis: usize,
    n: u32,
    long: u32,
) -> Result<Vec<u32>, String> {
    let bound = is.len();
    let variables = |of| (0..bound).find(|&i| is[i] == Is::Variable(of));
    let (group, own) = (
        variables(BI_WORKGROUP_ID),
        variables(BI_LOCAL_INVOCATION_ID),
    );
    let mut o = Vec::with_capacity(w.len() + 128);
    let mut next = w[3];
    let mut id = || {
        next += 1;
        next - 1
    };
    let consts = [id(), id(), id()];
    let [shift, mask, times] = consts;
    let (mut vector, mut int) = (0, 0);
    let mut placed = false;
    let mut ids = Ids::default();
    o.extend_from_slice(&w[..5]);
    for i in instructions(&w[5..]) {
        let op = i[0] & 0xffff;
        if op == OP_VARIABLE && own.is_some_and(|v| v == i[2] as usize) {
            vector = types[i[1] as usize][2];
            int = types[vector as usize][1];
        }
        if op == OP_FUNCTION && !placed {
            placed = true;
            if group.is_some() && own.is_none() {
                return Err("no LocalInvocationId to tell the workgroups by".into());
            }
            if own.is_some() {
                let of = [long.ilog2(), long - 1, n.ilog2()];
                for (c, v) in consts.into_iter().zip(of) {
                    o.extend([4 << 16 | OP_CONSTANT, int, c, v]);
                }
            }
        }
        match (op, i) {
            (OP_EXECUTION_MODE, &[_, _, EM_LOCAL_SIZE, ..]) => {
                let at = o.len() + 3 + axis;
                o.extend_from_slice(i);
                o[at] *= n;
                continue;
            }
            (
                OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN,
                &[_, _, at, base, first, ref more @ ..],
            ) => {
                match (is[base as usize], is[first as usize]) {
                    (Is::Variable(b), Is::Constant(c)) if more.is_empty() && c < 3 => {
                        is[at as usize] = Is::Part(b, c);
                    }
                    (Is::Variable(_) | Is::Part(..), _) => {
                        return Err("a built-in read by a variable index".into());
                    }
                    (Is::Array, Is::Other) => {
                        return Err("a descriptor picked by a variable index".into());
                    }
                    _ => {}
                }
                o.extend_from_slice(i);
                continue;
            }
            (OP_LOAD, &[_, ty, at, from, ..]) => {
                let (b, part) = match is[from as usize] {
                    Is::Variable(b) => (b, None),
                    Is::Part(b, c) if c as usize == axis => (b, Some(c)),
                    Is::Array => return Err("a descriptor array read whole".into()),
                    _ => {
                        o.extend_from_slice(i);
                        continue;
                    }
                };
                // the value the merged workgroup gives, then the one of the game's workgroup under the old ID
                let raw = id();
                o.extend_from_slice(i);
                let at_result = o.len() - i.len() + 2;
                o[at_result] = raw;
                let a = axis as u32;
                let (x, out) = if part.is_some() {
                    (raw, at)
                } else {
                    let (x, out) = (id(), id());
                    o.extend([5 << 16 | OP_COMPOSITE_EXTRACT, int, x, raw, a]);
                    (x, out)
                };
                if b == BI_LOCAL_INVOCATION_ID {
                    o.extend([5 << 16 | OP_BITWISE_AND, int, out, x, mask]);
                } else {
                    let [all, l, which, first] = [id(), id(), id(), id()];
                    let own = own.ok_or("no LocalInvocationId")? as u32;
                    o.extend([4 << 16 | OP_LOAD, vector, all, own]);
                    o.extend([5 << 16 | OP_COMPOSITE_EXTRACT, int, l, all, a]);
                    o.extend([5 << 16 | OP_SHIFT_RIGHT_LOGICAL, int, which, l, shift]);
                    o.extend([5 << 16 | OP_SHIFT_LEFT_LOGICAL, int, first, x, times]);
                    o.extend([5 << 16 | OP_BITWISE_OR, int, out, first, which]);
                }
                if part.is_none() {
                    o.extend([6 << 16 | OP_COMPOSITE_INSERT, ty, at, out, raw, a]);
                }
                continue;
            }
            (OP_NAME | OP_DECORATE | OP_ENTRY_POINT | OP_VARIABLE | OP_TYPE_POINTER, _)
            | (OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY | OP_TYPE_STRUCT | OP_MEMBER_NAME, _)
            | (OP_MEMBER_DECORATE, _) => {}
            _ => {
                // a pointer to a built-in or a descriptor array anywhere else could be read past the rules above
                let odd =
                    |x: u32| matches!(is[x as usize], Is::Variable(_) | Is::Part(..) | Is::Array);
                ids.read(i);
                if ids
                    .positions
                    .iter()
                    .any(|&p| p as usize != ids.ty && odd(i[p as usize]))
                {
                    return Err(format!(
                        "a built-in or a descriptor array given to operation {op}"
                    ));
                }
            }
        }
        o.extend_from_slice(i);
    }
    o[3] = next;
    Ok(o)
}
