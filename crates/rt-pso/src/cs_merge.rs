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
//! operation, and no descriptor is picked by a value that may differ between two workgroups. Nor may one of the two wait
//! for what the other writes, which in one wave would never end: see [`Block`].

use crate::operands::{Ids, instructions};
use crate::spv::*;
use crate::words::table;

/// Invocations a workgroup may have after the merge: what the pair of waves holds, and what every Vulkan device takes.
const LANES: u32 = 128;
/// Under this many workgroups a dispatch does not fill the GPU, and merged ones only wait for each other: on Adreno 740 up
/// to about 200 were slower merged, from about 500 on they were not (peanuts-turnip's measurement and limit).
const LEAST_GROUPS: u64 = 384;

const EM_LOCAL_SIZE_ID: u32 = 38;
const DEC_BLOCK: u32 = 2;
const DEC_VOLATILE: u32 = 21;
const DEC_COHERENT: u32 = 23;
/// `VariablePointersStorageBuffer`, `VariablePointers`: a pointer may be picked by a value (`OpSelect`, `OpPhi`).
const CAP_VARIABLE_POINTERS: std::ops::RangeInclusive<u32> = 4441..=4442;
/// Memory operands `Volatile`, `MakePointerAvailable`, `MakePointerVisible`, `NonPrivatePointer`.
const SHARED_ACCESS: u32 = 0x39;
/// Image operands `MakeTexelAvailable`, `MakeTexelVisible`, `NonPrivateTexel`, `VolatileTexel`.
const SHARED_TEXEL: u32 = 0xf00;
const DIM_BUFFER: u32 = 5;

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
        | 77..=84 | 86 | 88 | 90 | 92 | 94..=101 // composites, images with a level of their own
        | 103 | 104 | 106 | 107 // what an image is like (105, the level it would be read at, needs derivatives)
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

/// Memory that another workgroup may write meanwhile: storage buffers, raw addresses and texel buffers.
const BUFFERS: u8 = 1;
/// The same of storage images.
const IMAGES: u8 = 2;

/// A block of a function. A loop that reads what the module also writes may wait for another workgroup. As two of the
/// game's workgroups that works, but once they share a wave the lanes that wait keep the others from going on, and the GPU
/// hangs. So such a module stays as it is.
///
/// Two buffers may be the same memory, as may a buffer and a raw address: any buffer that is read counts with any that is
/// written, and likewise images. A texture read does not count, though the texture may be the image that is written: it
/// comes from a cache that need not show a write before a barrier, so a shader that waits by it is not safe on the
/// console either.
#[derive(Default)]
struct Block {
    label: u32,
    function: u32,
    next: Vec<u32>,
    calls: Vec<u32>,
    /// [`BUFFERS`], [`IMAGES`]
    reads: u8,
}

/// Whether there is a loop, and what is read in one, by itself or in a function that it calls.
fn loops(blocks: &[Block], bound: usize) -> Result<(bool, u8), String> {
    let mut place = table::<u32>(bound).ok_or("out of memory")?;
    for (k, b) in blocks.iter().enumerate() {
        place[b.label as usize] = k as u32 + 1;
    }
    let mut next = vec![Vec::new(); blocks.len()];
    let mut before = vec![Vec::new(); blocks.len()];
    let mut heads = Vec::new();
    for (k, b) in blocks.iter().enumerate() {
        for &to in &b.next {
            let to = place.get(to as usize).map_or(0, |&p| p as usize);
            let to = to.checked_sub(1).ok_or("a branch to no block")?;
            next[k].push(to);
            before[to].push(k);
            // (every way round has a step to the same or an earlier place in the module)
            if to <= k && !heads.contains(&to) {
                heads.push(to);
            }
        }
    }
    let reached = |from: usize, ways: &[Vec<usize>]| {
        let mut seen = vec![false; blocks.len()];
        seen[from] = true;
        let mut open = vec![from];
        while let Some(at) = open.pop() {
            for &to in &ways[at] {
                if !std::mem::replace(&mut seen[to], true) {
                    open.push(to);
                }
            }
        }
        seen
    };
    let mut again = vec![false; blocks.len()];
    for &head in &heads {
        let (after, to) = (reached(head, &next), reached(head, &before));
        for (k, a) in again.iter_mut().enumerate() {
            *a |= after[k] && to[k];
        }
    }
    let mut called: Vec<u32> = Vec::new();
    loop {
        let had = called.len();
        for (b, again) in blocks.iter().zip(&again) {
            if *again || called.contains(&b.function) {
                for f in &b.calls {
                    if !called.contains(f) {
                        called.push(*f);
                    }
                }
            }
        }
        if called.len() == had {
            break;
        }
    }
    let reads = blocks.iter().zip(&again);
    let reads = reads.filter(|(b, again)| **again || called.contains(&b.function));
    let reads = reads.fold(0, |all, (b, _)| all | b.reads);
    Ok((again.contains(&true), reads))
}

/// Where the image operands of an operation begin.
fn texel_operands(op: u32) -> Option<usize> {
    match op {
        OP_IMAGE_WRITE => Some(4),
        OP_IMAGE_SAMPLE_EXPLICIT_LOD | OP_IMAGE_SAMPLE_PROJ_EXPLICIT_LOD => Some(5),
        OP_IMAGE_FETCH | OP_IMAGE_READ => Some(5),
        90 | 94 | OP_IMAGE_GATHER | OP_IMAGE_DREF_GATHER => Some(6), // (90, 94: with a depth reference)
        _ => None,
    }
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
    // the type of every result, and whether a pointer leads to memory of `BUFFERS`
    let mut type_of = table::<u32>(bound).ok_or("out of memory")?;
    let mut buffer = table::<bool>(bound).ok_or("out of memory")?;
    let mut block_types = table::<u32>(bound).ok_or("out of memory")?;
    let mut size = None;
    let (mut entries, mut shared, mut writes) = (0, false, 0);
    let mut interface: &[u32] = &[];
    let mut blocks: Vec<Block> = Vec::new();
    let mut function = 0;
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
        if ids.ty != 0 && ids.result != 0 {
            type_of[i[ids.result] as usize] = i[ids.ty];
        }
        let texel = texel_operands(op).and_then(|at| i.get(at));
        shared |= texel.is_some_and(|mask| mask & SHARED_TEXEL != 0);
        match (op, i) {
            (OP_CAPABILITY, &[_, cap]) if CAP_VARIABLE_POINTERS.contains(&cap) => {
                return Err("pointers picked by a value".into());
            }
            (OP_ENTRY_POINT, _) => {
                entries += 1;
                // (the name ends in the first word with a zero byte)
                let name = i[3..].iter().position(|x| x.to_le_bytes().contains(&0));
                interface = name.map_or(&[], |n| &i[4 + n..]);
            }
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
            (OP_DECORATE, &[_, id, dec @ (DEC_BLOCK | DEC_BUFFER_BLOCK)]) => {
                block_types[id as usize] = dec;
            }
            (OP_CONSTANT, &[_, _, id, v]) => is[id as usize] = Is::Constant(v),
            (OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY, &[_, id, of, ..]) => {
                is[id as usize] = Is::Array;
                block_types[id as usize] = block_types[of as usize];
            }
            (OP_TYPE_INT, &[_, id, bits, _]) => types[id as usize] = [OP_TYPE_INT, bits, 0],
            (OP_TYPE_VECTOR, &[_, id, of, n]) => types[id as usize] = [OP_TYPE_VECTOR, of, n],
            (OP_TYPE_IMAGE, &[_, id, _, dim, ..]) => types[id as usize] = [OP_TYPE_IMAGE, dim, 0],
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
            (OP_FUNCTION, &[_, _, id, ..]) => function = id,
            (OP_LABEL, &[_, label]) => blocks.push(Block {
                label,
                function,
                ..Block::default()
            }),
            _ => {}
        }
        if ids.result != 0 {
            let id = i[ids.result] as usize;
            if let [OP_TYPE_POINTER, class, to] = types[type_of[id] as usize] {
                buffer[id] = match (class, op) {
                    (SC_STORAGE_BUFFER | SC_PHYSICAL_STORAGE_BUFFER, _) => true,
                    (SC_UNIFORM, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) => {
                        buffer[i[3] as usize]
                    }
                    (SC_UNIFORM, _) => block_types[to as usize] != DEC_BLOCK,
                    _ => false,
                };
            }
        }
        let Some(block) = blocks.last_mut() else {
            continue;
        };
        // (an image of `DIM_BUFFER` is a view of a buffer)
        let kind = |image: u32| match types[type_of[image as usize] as usize] {
            [OP_TYPE_IMAGE, DIM_BUFFER, _] => BUFFERS,
            _ => IMAGES,
        };
        match (op, i) {
            (OP_LOAD, &[_, _, _, from, ref how @ ..]) => {
                shared |= how.first().is_some_and(|how| how & SHARED_ACCESS != 0);
                block.reads |= if buffer[from as usize] { BUFFERS } else { 0 };
            }
            (OP_STORE, &[_, to, _, ref how @ ..]) => {
                shared |= how.first().is_some_and(|how| how & SHARED_ACCESS != 0);
                writes |= if buffer[to as usize] { BUFFERS } else { 0 };
            }
            (OP_IMAGE_READ, &[_, _, _, image, ..]) => block.reads |= kind(image),
            (OP_IMAGE_WRITE, &[_, image, ..]) => writes |= kind(image),
            (OP_FUNCTION_CALL, &[_, _, _, f, ..]) => block.calls.push(f),
            (OP_BRANCH, &[_, to]) => block.next.push(to),
            (OP_BRANCH_CONDITIONAL, &[_, _, yes, no, ..]) => block.next.extend([yes, no]),
            (OP_SWITCH, &[_, _, other, ref cases @ ..]) => {
                block.next.push(other);
                block.next.extend(cases.iter().skip(1).step_by(2));
            }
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
    let (looped, read) = loops(&blocks, bound)?;
    if looped && shared {
        return Err("a loop beside memory other workgroups write".into());
    }
    if read & writes != 0 {
        return Err("a loop that reads memory the shader writes".into());
    }
    // the two built-ins as the rewrite reads them: variables of one type, three integers of 32 bits, that may be read
    let mut vector = 0;
    for (id, _) in (0u32..)
        .zip(&is)
        .filter(|(_, x)| matches!(x, Is::Variable(_)))
    {
        let [_, _, to] = types[type_of[id as usize] as usize];
        let [kind, int, count] = types[to as usize];
        if kind != OP_TYPE_VECTOR || count != 3 || types[int as usize] != [OP_TYPE_INT, 32, 0] {
            return Err("a built-in of another type".into());
        }
        if vector != 0 && vector != to {
            return Err("built-ins of two types".into());
        }
        if !interface.contains(&id) {
            return Err("a built-in missing in the interface".into());
        }
        vector = to;
    }
    let int = types[vector as usize][1];
    rewrite(w, &mut is, [vector, int], axis, n, long)
}

fn rewrite(
    w: &[u32],
    is: &mut [Is],
    [vector, int]: [u32; 2],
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
    let mut placed = false;
    let mut ids = Ids::default();
    o.extend_from_slice(&w[..5]);
    for i in instructions(&w[5..]) {
        let op = i[0] & 0xffff;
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
