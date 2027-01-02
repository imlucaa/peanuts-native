// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_RAWLOAD_BASE`: a vertex shader's raw global loads checked once for all that go through one pointer.
//!
//! A vertex shader that reads memory through pointers of the game (a light probe grid, say) looks each address up in the
//! pool table, one after the other. The pointers come from constants, so there are few, and an address is one of them plus
//! `X * 16` plus a constant. This pass makes three functions of `main`:
//!
//! - the reads: a copy of `main` that finds the pools of all pointers together at the start, by the table's hints (a search
//!   only for what has none). The bytes left behind a pointer give the first `X` that is out of its pool, so one comparison
//!   covers every read of the same `X`, and a read is the pool's device address plus the offset.
//! - the old `main` as it was. It runs after the first one if a comparison failed, and writes every output again.
//! - the new entry point, which calls the two.
//!
//! Why the result is the same: the pools of the table are disjoint (`pn_mem_gs_export_chunks`), so an address inside an
//! entry's range is what the helper's own lookup finds, whichever way the entry was found. Any other address leads to the
//! old `main`. The reads go on with record 0 or the sink behind a failed check, so a value they got is only good for being
//! thrown away. A loop could wait for one forever: a `main` with a way back is left as it is. (The helpers have loops, but
//! the reads call none of them.)
//!
//! Outputs that no raw load has a part in are left out of the second run, but not where `main` reads them back, as the
//! translator's does with the position. That one is written twice, the same both times, and it is up to the driver to
//! see it: Turnip's position only variant keeps no load.
//!
//! The idea is that of Asterwake's shader builder (`direct_raw_loads`) and Alpine's fast copy (`replay_raw_loads`), which
//! do it when the library is built; this is a new implementation for the modules of any library.

use super::*;
use std::collections::BTreeMap;

mod block;
#[cfg(test)]
pub(in crate::module) use block::tests::compute_shader as compute_raw_load_shader;
pub(crate) use block::{Blocks, block_raw_loads};

const OP_U_MUL_EXTENDED: u32 = 151;
const OP_IS_TYPE_OR_CONST: std::ops::RangeInclusive<u32> = OP_TYPE_VOID..=OP_VARIABLE;
/// The stride of a record: a 16-byte word.
const RECORD: u32 = 16;
/// The furthest constant offset from a pointer's record: the reads of a failed check go to the sink, which has 8 KiB.
const MAX_REACH: u64 = 4096;
/// Fewer reads are not worth a second `main`.
const MIN_READS: usize = 8;
const TABLE_ENTRIES: u32 = 8192;

/// [`based_raw_loads`]'s module and what is in it.
pub(crate) struct Based {
    pub words: Vec<u32>,
    pub reads: usize,
    pub pointers: usize,
    pub checks: usize,
    /// Output variables the second `main` leaves alone.
    pub kept: usize,
}

enum Helper {
    Wide(WideHelper),
    /// `uvec4 F(lo, hi)`: this many words in a row, the rest 0.
    Run(u32),
}

impl Helper {
    /// How far behind the address the last byte is that has to be in the pool: a 16-byte read is made when its first byte
    /// is in it, a run when its last word is too.
    fn reach(&self) -> u64 {
        match self {
            Helper::Wide(_) => 0,
            Helper::Run(n) => 4 * u64::from(n - 1),
        }
    }
}

/// An address as `pointer + x * 16 + offset`, in 64 bits.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Address {
    pointer: (u32, u32),
    /// 0: none.
    x: u32,
    offset: u64,
}

struct Read {
    address: Address,
    check: usize,
}

struct Check {
    pointer: usize,
    x: u32,
    /// The last byte that must be in the pool, from `pointer + x * 16`.
    last: u64,
}

impl ModView<'_> {
    /// Behind casts between 32-bit types.
    fn plain(&self, mut id: u32) -> u32 {
        while matches!(self.op(id), OP_BITCAST | OP_COPY_OBJECT) && self.word(id, 3) != 0 {
            id = self.word(id, 3);
        }
        id
    }

    fn number(&self, id: u32) -> Option<u32> {
        let id = self.plain(id);
        match self.op(id) {
            OP_CONSTANT if self.is_i32(self.word(id, 1)) => Some(self.word(id, 3)),
            OP_CONSTANT_NULL if self.is_i32(self.word(id, 1)) => Some(0),
            _ => None,
        }
    }

    /// The variable a pointer leads to.
    fn root(&self, mut p: u32) -> u32 {
        while matches!(
            self.op(p),
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_COPY_OBJECT
        ) {
            p = self.word(p, 3);
        }
        p
    }

    fn sum(&self, id: u32) -> Option<(u32, u32)> {
        (self.op(id) == OP_IADD)
            .then(|| (self.plain(self.word(id, 3)), self.plain(self.word(id, 4))))
    }

    /// `sum < part ? 1 : 0`: the carry of a 32-bit sum, as (sum, part).
    fn carry(&self, id: u32) -> Option<(u32, u32)> {
        let less = self.plain(self.word(id, 3));
        (self.op(id) == OP_SELECT
            && self.number(self.word(id, 4)) == Some(1)
            && self.number(self.word(id, 5)) == Some(0)
            && self.op(less) == OP_U_LESS_THAN)
            .then(|| {
                (
                    self.plain(self.word(less, 3)),
                    self.plain(self.word(less, 4)),
                )
            })
    }

    /// `x * 16` as (x): the low word of the product.
    fn records(&self, a: u32, b: u32) -> Option<u32> {
        let (a, b) = (self.plain(a), self.plain(b));
        match (self.number(a), self.number(b)) {
            (_, Some(RECORD)) => Some(a),
            (Some(RECORD), _) => Some(b),
            _ => None,
        }
    }

    /// The high word of `x * 16` as (x).
    fn records_high(&self, id: u32) -> Option<u32> {
        let product = self.word(id, 3);
        (self.op(id) == OP_COMPOSITE_EXTRACT
            && self.word(id, 0) >> 16 == 5
            && self.word(id, 4) == 1
            && self.op(product) == OP_U_MUL_EXTENDED)
            .then(|| self.records(self.word(product, 3), self.word(product, 4)))?
    }
}

/// The address `(lo, hi)`, written as sums of 32-bit words with their carries. `same`: whether an id has one value in the
/// draw. `None`: not of the form.
fn address(m: &ModView<'_>, same: &[bool], lo: u32, hi: u32) -> Option<Address> {
    let same = |id: u32| same.get(id as usize).copied().unwrap_or(false);
    // the parts of the high word, but for zeros
    let (mut high, mut open) = (Vec::new(), vec![m.plain(hi)]);
    while let Some(x) = open.pop() {
        if let Some((a, b)) = m.sum(x) {
            open.extend([a, b]);
        } else if m.number(x) != Some(0) {
            high.push(x);
        }
        if high.len() + open.len() > 64 {
            return None;
        }
    }
    // The low word: a sum whose carry is a part of the high word is a 64-bit sum of its two parts
    let (mut x, mut offset, mut low) = (None, 0u64, None);
    let mut open = vec![m.plain(lo)];
    while let Some(part) = open.pop() {
        if let Some((a, b)) = m.sum(part) {
            if let Some(at) = high.iter().position(|&h| {
                m.carry(h)
                    .is_some_and(|(sum, of)| sum == part && (of == a || of == b))
            }) {
                high.swap_remove(at);
                open.extend([a, b]);
                continue;
            }
        }
        if let Some(c) = m.number(part) {
            offset += u64::from(c);
        } else if m.op(part) == OP_I_MUL {
            if let Some(of) = m.records(m.word(part, 3), m.word(part, 4)) {
                if let Some(at) = high.iter().position(|&h| m.records_high(h) == Some(of)) {
                    high.swap_remove(at);
                    if x.replace(of).is_some() {
                        return None;
                    }
                    continue;
                }
            }
            if low.replace(part).is_some() {
                return None;
            }
        } else if low.replace(part).is_some() {
            return None;
        }
    }
    let (Some(low), [high]) = (low, &high[..]) else {
        return None;
    };
    if !same(low) || !same(*high) {
        return None;
    }
    // x = root + constants. The check bounds the root by 2^28, so with a small constant that sum does not wrap
    let (mut root, mut plus) = (0, 0u32);
    if let Some(x) = x {
        root = x;
        while let Some((a, b)) = m.sum(root) {
            let (next, c) = match (m.number(a), m.number(b)) {
                (None, Some(c)) => (a, c),
                (Some(c), None) => (b, c),
                _ => break,
            };
            plus = plus.wrapping_add(c);
            root = next;
        }
        if u64::from(plus) * u64::from(RECORD) > MAX_REACH {
            (root, plus) = (x, 0);
        }
    }
    offset += u64::from(plus) * u64::from(RECORD);
    (offset <= MAX_REACH && offset % 4 == 0).then_some(Address {
        pointer: (low, *high),
        x: root,
        offset,
    })
}

/// How many words `uvec4 F(lo, hi)` (`cache_raw_loads` of the shader builder) reads, and its table. Strict: anything else
/// in the function makes it none.
fn run_helper(m: &ModView<'_>, ids: &mut Ids, start: usize, end: usize) -> Option<(u32, u32, u32)> {
    let (n, types, params, body) = fn_params_with_ids(m, start, end);
    if n != 2 || !m.is_uvec4(m.w[start + 1]) || !types.iter().all(|&t| m.is_i32(t)) {
        return None;
    }
    let (mut casts, mut loads, mut loops) = (0u32, 0u32, 0);
    let (mut table, mut table_ptr, mut zero) = (0, 0, 0);
    let mut steps = Vec::new();
    let mut i = body;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if !ids.read(ins) || is_side_effect_op(op) {
            return None;
        }
        match op {
            OP_CONVERT_U_TO_PTR => casts += 1,
            OP_LOOP_MERGE => loops += 1,
            OP_STORE if m.global_var_sc(ins[1]) != Some(SC_PRIVATE) => return None,
            OP_IADD => {
                let (a, b) = m.sum(ins[2])?;
                for (x, c) in [(a, m.number(b)), (b, m.number(a))] {
                    if x == params[0] {
                        if let Some(c) = c {
                            steps.push(c);
                        }
                    }
                }
            }
            OP_LOAD => {
                let from = m.root(ins[3]);
                if m.op(from) == OP_CONVERT_U_TO_PTR {
                    loads += 1;
                    if !m.is_i32(ins[1]) {
                        return None;
                    }
                }
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN
                if matches!(
                    m.global_var_sc(ins[3]),
                    Some(SC_UNIFORM | SC_STORAGE_BUFFER)
                ) =>
            {
                if ins.len() != 6 || table != 0 && table != ins[3] || m.number(ins[4]) != Some(0) {
                    return None;
                }
                (table_ptr, table, zero) = (ins[1], ins[3], ins[4]);
            }
            _ => {}
        }
        i += ins.len();
    }
    // every word but the first is the first's address plus 4, 8 or 12; the loop's one read serves each word in turn
    steps.sort_unstable();
    steps.dedup();
    let words = casts.checked_sub(1).filter(|n| (1..=4).contains(n))?;
    let expected = (1..words).map(|k| 4 * k);
    (loops >= 1 && loads == casts && table != 0 && steps.iter().copied().eq(expected))
        .then_some((words, table, table_ptr))
        .filter(|_| zero != 0)
}

/// Whether a load through an address in the function is volatile: the reads written here are not, and a loop that waits for
/// another workgroup's store would never see it.
fn reads_volatile(m: &ModView<'_>, start: usize, end: usize) -> bool {
    let mut i = start;
    while i < end {
        let ins = m.insn(i);
        if ins[0] & 0xffff == OP_LOAD
            && ins.len() > 4
            && ins[4] & 1 != 0
            && m.op(m.root(ins[3])) == OP_CONVERT_U_TO_PTR
        {
            return true;
        }
        i += ins.len();
    }
    false
}

/// Writes instructions with new ids.
struct Out {
    w: Vec<u32>,
    next: u32,
}

impl Out {
    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }
    fn put(&mut self, op: u32, operands: &[u32]) {
        self.w.push(hdr(operands.len() + 1, op));
        self.w.extend_from_slice(operands);
    }
    /// An instruction with a result of type `ty`.
    fn get(&mut self, op: u32, ty: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        self.w.push(hdr(operands.len() + 3, op));
        self.w.extend_from_slice(&[ty, id]);
        self.w.extend_from_slice(operands);
        id
    }
}

/// The ids the new code shares.
struct Shared {
    bool_: u32,
    u32_: u32,
    v2: u32,
    v4: u32,
    u64_: u32,
    table: u32,
    table_ptr: u32,
    /// Pointer types into a pool's records: the records, one of them, a word of one.
    records: u32,
    record: u32,
    word: u32,
    /// The pool looked up last: start, end, delta.
    kept: [u32; 6],
    failed: u32,
    numbers: BTreeMap<u32, u32>,
}

impl Shared {
    fn number(&mut self, o: &mut Out, c: u32) -> u32 {
        *self.numbers.entry(c).or_insert_with(|| o.id())
    }
    /// Word `at` of the table's entry `e`.
    fn table_word(&mut self, o: &mut Out, e: u32, at: u32) -> u32 {
        let (three, at, zero) = (self.number(o, 3), self.number(o, at), self.number(o, 0));
        let row = o.get(OP_SHIFT_LEFT_LOGICAL, self.u32_, &[e, three]);
        let index = o.get(OP_IADD, self.u32_, &[row, at]);
        let p = o.get(OP_ACCESS_CHAIN, self.table_ptr, &[self.table, zero, index]);
        o.get(OP_LOAD, self.u32_, &[p])
    }
    /// Whether the 64-bit `a` is below `b`, or also equal.
    fn below(&self, o: &mut Out, a: [u32; 2], b: [u32; 2], or_equal: bool) -> u32 {
        let low = if or_equal {
            OP_U_LESS_THAN_EQUAL
        } else {
            OP_U_LESS_THAN
        };
        let less = o.get(OP_U_LESS_THAN, self.bool_, &[a[1], b[1]]);
        let equal = o.get(OP_I_EQUAL, self.bool_, &[a[1], b[1]]);
        let low = o.get(low, self.bool_, &[a[0], b[0]]);
        let both = o.get(OP_LOGICAL_AND, self.bool_, &[equal, low]);
        o.get(OP_LOGICAL_OR, self.bool_, &[less, both])
    }
    fn within(&self, o: &mut Out, a: [u32; 2], from: [u32; 2], to: [u32; 2]) -> u32 {
        let from = self.below(o, from, a, true);
        let to = self.below(o, a, to, false);
        o.get(OP_LOGICAL_AND, self.bool_, &[from, to])
    }

    /// The six words of the table's entry `row`: start, end, delta.
    fn row(&mut self, o: &mut Out, row: u32) -> [u32; 6] {
        std::array::from_fn(|w| self.table_word(o, row, w as u32))
    }

    /// Whether entry `k` holds the address `a`, and the address's place in it (`uvec4`): its device address and how many
    /// bytes of the pool follow (at most 2^32 - 1); 0 bytes for an address the entry does not hold.
    fn place(&mut self, o: &mut Out, a: [u32; 2], k: [u32; 6]) -> (u32, u32) {
        let (u, b) = (self.u32_, self.bool_);
        let [n0, n1, all] = [0, 1, u32::MAX].map(|c| self.number(o, c));
        let holds = self.within(o, a, [k[0], k[1]], [k[2], k[3]]);
        let left = o.get(OP_I_SUB, u, &[k[2], a[0]]);
        let borrow = o.get(OP_U_LESS_THAN, b, &[k[2], a[0]]);
        let borrow = o.get(OP_SELECT, u, &[borrow, n1, n0]);
        let more = o.get(OP_I_SUB, u, &[k[3], a[1]]);
        let more = o.get(OP_I_NOT_EQUAL, b, &[more, borrow]);
        let left = o.get(OP_SELECT, u, &[more, all, left]);
        let left = o.get(OP_SELECT, u, &[holds, left, n0]);
        let to = o.get(OP_IADD, u, &[a[0], k[4]]);
        let carry = o.get(OP_U_LESS_THAN, b, &[to, a[0]]);
        let carry = o.get(OP_SELECT, u, &[carry, n1, n0]);
        let to_high = o.get(OP_IADD, u, &[a[1], k[5]]);
        let to_high = o.get(OP_IADD, u, &[to_high, carry]);
        let place = o.get(OP_COMPOSITE_CONSTRUCT, self.v4, &[to, to_high, left, n0]);
        (holds, place)
    }

    /// The entry the hints of an address's 2 MiB name: the one that holds all of them, else the one with the largest part. Only
    /// a guess, whose range the address is compared with.
    fn hinted(&mut self, o: &mut Out, a: [u32; 2]) -> u32 {
        let (u, b) = (self.u32_, self.bool_);
        let [n11, n13, n21] = [11, 13, 21].map(|c| self.number(o, c));
        let mask = self.number(o, TABLE_ENTRIES - 1);
        let high = o.get(OP_SHIFT_LEFT_LOGICAL, u, &[a[1], n11]);
        let low = o.get(OP_SHIFT_RIGHT_LOGICAL, u, &[a[0], n21]);
        let chunk = o.get(OP_BITWISE_OR, u, &[high, low]);
        let slot = o.get(OP_BITWISE_AND, u, &[chunk, mask]);
        let [whole, part] = [6, 7].map(|w| self.table_word(o, slot, w));
        let tag = o.get(OP_SHIFT_RIGHT_LOGICAL, u, &[whole, n13]);
        let ours = o.get(OP_I_EQUAL, b, &[tag, chunk]);
        let hint = o.get(OP_SELECT, u, &[ours, whole, part]);
        o.get(OP_BITWISE_AND, u, &[hint, mask])
    }

    /// `uvec4 search(lo, hi)`: [`Self::place`] in the entry looked up last, else in the last one that starts at or before
    /// the address.
    fn search_function(&mut self, o: &mut Out, id: u32, ty: u32) {
        let (u, b) = (self.u32_, self.bool_);
        o.put(OP_FUNCTION, &[self.v4, id, 0, ty]);
        let a = [o.id(), o.id()];
        for p in a {
            o.put(OP_FUNCTION_PARAMETER, &[u, p]);
        }
        let [entry, start, head, body, next, found, done] = [(); 7].map(|()| o.id());
        let [n0, n1, top] = [0, 1, TABLE_ENTRIES / 2].map(|c| self.number(o, c));
        o.put(OP_LABEL, &[entry]);
        let k = self.kept.map(|v| o.get(OP_LOAD, u, &[v]));
        let kept = self.within(o, a, [k[0], k[1]], [k[2], k[3]]);
        o.put(OP_SELECTION_MERGE, &[done, 0]);
        o.put(OP_BRANCH_CONDITIONAL, &[kept, done, start]);
        o.put(OP_LABEL, &[start]);
        o.put(OP_BRANCH, &[head]);

        o.put(OP_LABEL, &[head]);
        let [at, step, new_at, new_step] = [(); 4].map(|()| o.id());
        o.put(OP_PHI, &[u, at, n0, start, new_at, next]);
        o.put(OP_PHI, &[u, step, top, start, new_step, next]);
        let on = o.get(OP_I_NOT_EQUAL, b, &[step, n0]);
        o.put(OP_LOOP_MERGE, &[found, next, 2]); // (DontUnroll: rarely run)
        o.put(OP_BRANCH_CONDITIONAL, &[on, body, found]);
        o.put(OP_LABEL, &[body]);
        let to = o.get(OP_IADD, u, &[at, step]);
        let from = [self.table_word(o, to, 0), self.table_word(o, to, 1)];
        let before = self.below(o, from, a, true);
        o.put(OP_SELECT, &[u, new_at, before, to, at]);
        o.put(OP_SHIFT_RIGHT_LOGICAL, &[u, new_step, step, n1]);
        o.put(OP_BRANCH, &[next]);
        o.put(OP_LABEL, &[next]);
        o.put(OP_BRANCH, &[head]);

        o.put(OP_LABEL, &[found]);
        let row = self.row(o, at);
        for (v, x) in self.kept.into_iter().zip(row) {
            o.put(OP_STORE, &[v, x]);
        }
        o.put(OP_BRANCH, &[done]);
        o.put(OP_LABEL, &[done]);
        let k = self.kept.map(|v| o.get(OP_LOAD, u, &[v]));
        let (_, place) = self.place(o, a, k);
        o.put(OP_RETURN_VALUE, &[place]);
        o.put(OP_FUNCTION_END, &[]);
    }

    /// Where the pointers `all` are. The hints and then the entries are read together, a wait each; only what has no hint is
    /// searched. Ends in a new block; gives the places and that block.
    fn places(
        &mut self,
        o: &mut Out,
        all: &[[u32; 2]],
        search: u32,
        mut block: u32,
    ) -> (Vec<u32>, u32) {
        let hints: Vec<u32> = all.iter().map(|&a| self.hinted(o, a)).collect();
        let rows: Vec<_> = hints.into_iter().map(|h| self.row(o, h)).collect();
        let found: Vec<_> = (all.iter().zip(rows))
            .map(|(&a, k)| self.place(o, a, k))
            .collect();
        let every = (found.iter().map(|f| f.0))
            .reduce(|x, y| o.get(OP_LOGICAL_AND, self.bool_, &[x, y]))
            .unwrap_or_default();
        let [cold, done] = [(); 2].map(|()| o.id());
        let before = block;
        o.put(OP_SELECTION_MERGE, &[done, 0]);
        o.put(OP_BRANCH_CONDITIONAL, &[every, done, cold]);
        o.put(OP_LABEL, &[cold]);
        block = cold;
        let mut searched = Vec::with_capacity(all.len());
        for (a, &(holds, place)) in all.iter().zip(&found) {
            let [look, on] = [(); 2].map(|()| o.id());
            o.put(OP_SELECTION_MERGE, &[on, 0]);
            o.put(OP_BRANCH_CONDITIONAL, &[holds, on, look]);
            o.put(OP_LABEL, &[look]);
            let r = o.get(OP_FUNCTION_CALL, self.v4, &[search, a[0], a[1]]);
            o.put(OP_BRANCH, &[on]);
            o.put(OP_LABEL, &[on]);
            searched.push(o.get(OP_PHI, self.v4, &[place, block, r, look]));
            block = on;
        }
        o.put(OP_BRANCH, &[done]);
        o.put(OP_LABEL, &[done]);
        let places = (found.iter().zip(searched))
            .map(|(f, r)| o.get(OP_PHI, self.v4, &[f.1, before, r, block]))
            .collect();
        (places, done)
    }

    /// The check of every read of one `x`: the records' pointer, and `x`, or 0 where it leaves the pool.
    fn check(&mut self, o: &mut Out, pool: u32, sink: [u32; 2], x: u32, last: u64) -> (u32, u32) {
        let (u, b) = (self.u32_, self.bool_);
        let [to, to_high, left] = [0, 1, 2].map(|k| o.get(OP_COMPOSITE_EXTRACT, u, &[pool, k]));
        let [n0, n1, n4] = [0, 1, 4].map(|c| self.number(o, c));
        // `last` is at most MAX_REACH + 15
        let (last, past) = (self.number(o, last as u32), self.number(o, last as u32 + 1));
        let fits = o.get(OP_U_LESS_THAN, b, &[last, left]);
        let rest = o.get(OP_I_SUB, u, &[left, past]);
        let rest = o.get(OP_SHIFT_RIGHT_LOGICAL, u, &[rest, n4]);
        let end = o.get(OP_IADD, u, &[rest, n1]);
        let end = o.get(OP_SELECT, u, &[fits, end, n0]);
        let to = o.get(OP_SELECT, u, &[fits, to, sink[0]]);
        let to_high = o.get(OP_SELECT, u, &[fits, to_high, sink[1]]);
        let to = o.get(OP_COMPOSITE_CONSTRUCT, self.v2, &[to, to_high]);
        let to = o.get(OP_BITCAST, self.u64_, &[to]);
        let records = o.get(OP_CONVERT_U_TO_PTR, self.records, &[to]);
        let ok = o.get(OP_U_LESS_THAN, b, &[x, end]);
        let x = o.get(OP_SELECT, u, &[ok, x, n0]);
        let not = o.get(OP_LOGICAL_NOT, b, &[ok]);
        let failed = o.get(OP_LOAD, b, &[self.failed]);
        let failed = o.get(OP_LOGICAL_OR, b, &[failed, not]);
        o.put(OP_STORE, &[self.failed, failed]);
        (records, x)
    }

    /// Writes what the call `ty result = helper(..)` gives, read at `offset` from record `x` behind `records`.
    fn read(
        &mut self,
        o: &mut Out,
        helper: &Helper,
        (records, x, offset): (u32, u32, u64),
        ty: u32,
        result: u32,
    ) {
        // word k of the read
        let zero = self.number(o, 0);
        let at = |s: &mut Self, o: &mut Out, k: u32| {
            let at = offset as u32 + 4 * k;
            let index = s.number(o, at / RECORD);
            (o.get(OP_IADD, s.u32_, &[x, index]), at % RECORD / 4)
        };
        let one = |s: &mut Self, o: &mut Out, k: u32| {
            let (index, part) = at(s, o, k);
            let part = s.number(o, part);
            let p = o.get(OP_ACCESS_CHAIN, s.word, &[records, zero, index, part]);
            o.get(OP_LOAD, s.u32_, &[p, 2, 4]) // Aligned 4
        };
        match helper {
            Helper::Wide(h) => {
                let v: [u32; 4] = if offset % u64::from(RECORD) == 0 {
                    let (index, _) = at(self, o, 0);
                    let p = o.get(OP_ACCESS_CHAIN, self.record, &[records, zero, index]);
                    let v = o.get(OP_LOAD, self.v4, &[p, 2, 4]);
                    std::array::from_fn(|k| o.get(OP_COMPOSITE_EXTRACT, self.u32_, &[v, k as u32]))
                } else {
                    std::array::from_fn(|k| one(self, o, k as u32))
                };
                for t in &h.stores[..h.n_stores] {
                    let p = o.get(OP_ACCESS_CHAIN, t.ptr_ty, &[h.priv_arr, t.idx_const]);
                    o.put(OP_STORE, &[p, v[t.comp as usize]]);
                }
                let op = if h.ret_ty == self.u32_ {
                    OP_COPY_OBJECT
                } else {
                    OP_BITCAST
                };
                o.put(op, &[ty, result, v[h.ret_comp as usize]]);
            }
            Helper::Run(n) => {
                let v: [u32; 4] = std::array::from_fn(|k| {
                    if (k as u32) < *n {
                        one(self, o, k as u32)
                    } else {
                        zero
                    }
                });
                o.put(
                    OP_COMPOSITE_CONSTRUCT,
                    &[ty, result, v[0], v[1], v[2], v[3]],
                );
            }
        }
    }
}

/// `main` and what it does, as far as the pass has to know.
struct Main {
    start: usize,
    end: usize,
    /// Behind the variables of the first block.
    first: usize,
    /// An id of `main` has one value in the draw.
    same: Vec<bool>,
    /// Output variables whose stores no raw load has a part in.
    kept: Vec<u32>,
    /// Private variables it writes.
    writes: Vec<u32>,
}

/// Reads `main`, which must only compute, call `helpers` and store to Output, Private and Function variables, so that running
/// it twice gives what running it once does. `theirs`: Private variables only the helpers may touch; `rest`: the variable
/// where the wide helper leaves its other words.
fn read_main(
    m: &ModView<'_>,
    ids: &mut Ids,
    (start, end): (usize, usize),
    helpers: &BTreeMap<u32, Helper>,
    theirs: &[u32],
    rest: u32,
) -> Option<Main> {
    let bound = m.def_at.len();
    let mut same = crate::words::table::<bool>(bound)?;
    let mut raw = crate::words::table::<bool>(bound)?;
    let mut raw_vars = vec![rest];
    let (mut outputs, mut not_kept, mut writes) = (Vec::new(), Vec::new(), Vec::new());
    let (mut blocks, mut first) = (0, 0);
    let mut i = start + m.insn(start).len();
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if !ids.read(ins) {
            return None;
        }
        let operands = || {
            ids.positions
                .iter()
                .map(|&k| k as usize)
                .filter(|&k| k != ids.result && k != ids.ty)
                .map(|k| ins[k])
        };
        if op != OP_FUNCTION_CALL && operands().any(|x| theirs.contains(&x)) {
            return None;
        }
        // memory is only touched by what the match below knows
        let own = |x: u32| {
            let var = m.root(x);
            m.op(var) == OP_VARIABLE
                && matches!(m.word(var, 3), SC_OUTPUT | SC_PRIVATE | SC_FUNCTION)
        };
        if !matches!(
            op,
            OP_LOAD | OP_STORE | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_COPY_OBJECT
        ) && operands().any(own)
        {
            return None;
        }
        let known = |x: u32| {
            same.get(x as usize).copied().unwrap_or(false)
                || m.def_at.get(x as usize).is_some_and(|&at| at < m.first_fn)
        };
        let mut is_same = ids.result != 0 && operands().all(known);
        let mut is_raw = operands().any(|x| raw.get(x as usize).copied().unwrap_or(false));
        match op {
            OP_LABEL => {
                blocks += 1;
                is_same = false;
            }
            OP_PHI => is_same = false,
            OP_BRANCH | OP_BRANCH_CONDITIONAL => {
                // Every loop has a branch to its own or an earlier block, whether or not it has an OpLoopMerge
                let to = ins.get(if op == OP_BRANCH { 1..2 } else { 2..4 })?;
                let ahead = |&l: &u32| m.def_at.get(l as usize).is_some_and(|&at| at > i);
                if !to.iter().all(ahead) {
                    return None;
                }
            }
            OP_FUNCTION_CALL => {
                if !helpers.contains_key(&ins[3]) || ins.len() != 6 {
                    return None;
                }
                (is_same, is_raw) = (false, true);
            }
            _ if is_side_effect_op(op) => return None,
            OP_VARIABLE => {
                is_same = false;
                if ins.len() > 4
                    && m.def_at
                        .get(ins[4] as usize)
                        .is_none_or(|&at| at > m.first_fn)
                {
                    return None;
                }
            }
            OP_LOAD => {
                let var = m.root(ins[3]);
                let class = (m.op(var) == OP_VARIABLE).then(|| m.word(var, 3))?;
                is_same &= matches!(
                    class,
                    SC_UNIFORM | SC_STORAGE_BUFFER | SC_PUSH_CONSTANT | SC_UNIFORM_CONSTANT
                );
                is_same &= ins.len() < 5 || ins[4] & 1 == 0; // (not volatile)
                is_raw |= raw_vars.contains(&var);
                if class == SC_OUTPUT {
                    not_kept.push(var);
                }
            }
            OP_STORE => {
                let var = m.root(ins[1]);
                let class = (m.op(var) == OP_VARIABLE).then(|| m.word(var, 3))?;
                match class {
                    SC_OUTPUT => {
                        if m.word(var, 0) >> 16 > 4 {
                            return None; // (it starts with a value, which the first main would write over)
                        }
                        outputs.push(var);
                        if is_raw {
                            not_kept.push(var);
                        }
                    }
                    SC_PRIVATE | SC_FUNCTION => {
                        if is_raw {
                            raw_vars.push(var);
                        }
                        if class == SC_PRIVATE {
                            writes.push(var);
                        }
                    }
                    _ => return None,
                }
            }
            _ => {}
        }
        if ids.result != 0 {
            let r = ins[ids.result] as usize;
            *same.get_mut(r)? = is_same;
            *raw.get_mut(r)? = is_raw;
        }
        i += ins.len();
        if blocks == 1 && matches!(op, OP_LABEL | OP_VARIABLE) {
            first = i;
        }
    }
    for list in [&mut outputs, &mut writes] {
        list.sort_unstable();
        list.dedup();
    }
    // (with branches a store also hangs on the conditions around it)
    outputs.retain(|v| blocks == 1 && !not_kept.contains(v));
    for (x, same) in (0..).zip(same.iter_mut()) {
        *same |= m
            .def_at
            .get(x)
            .is_some_and(|&at| at != 0 && at < m.first_fn);
    }
    Some(Main {
        start,
        end,
        first,
        same,
        kept: outputs,
        writes,
    })
}

/// What a rewritten module gets before its functions.
struct Added {
    globals: Out,
    variables: Out,
    array: u32,
    block: u32,
    /// The type of [`Shared::search_function`].
    search_type: u32,
}

impl Added {
    /// The types and variables the new code of `m` needs. `None`: `m` lacks one the helpers of a translator use.
    fn new(m: &ModView<'_>, table: u32, table_ptr: u32, o: &mut Out) -> Option<(Self, Shared)> {
        let find = |op: u32, operands: &[u32]| {
            let mut i = 5;
            while i < m.first_fn {
                let ins = m.insn(i);
                if ins[0] & 0xffff == op && ins[2..] == *operands {
                    return Some(ins[1]);
                }
                i += ins.len();
            }
            None
        };
        let u32_ = m.pointee(table_ptr, m.global_var_sc(table)?);
        if !m.is_u32(u32_) {
            return None;
        }
        let mut bool_ = 0;
        let mut i = 5;
        while i < m.first_fn {
            if m.w[i] & 0xffff == OP_TYPE_BOOL {
                bool_ = m.w[i + 1];
            }
            i += m.insn(i).len();
        }
        let (v2, v4, u64_) = (
            find(OP_TYPE_VECTOR, &[u32_, 2])?,
            find(OP_TYPE_VECTOR, &[u32_, 4])?,
            find(OP_TYPE_INT, &[64, 0])?,
        );
        if bool_ == 0 {
            return None;
        }
        let mut globals = Out {
            w: Vec::new(),
            next: 0,
        };
        let [array, block, records, record, word, private] = [(); 6].map(|()| o.id());
        globals.put(OP_TYPE_RUNTIME_ARRAY, &[array, v4]);
        globals.put(OP_TYPE_STRUCT, &[block, array]);
        for (id, class, of) in [
            (records, SC_PHYSICAL_STORAGE_BUFFER, block),
            (record, SC_PHYSICAL_STORAGE_BUFFER, v4),
            (word, SC_PHYSICAL_STORAGE_BUFFER, u32_),
            (private, SC_PRIVATE, u32_),
        ] {
            globals.put(OP_TYPE_POINTER, &[id, class, of]);
        }
        let search_type = find(OP_TYPE_FUNCTION, &[v4, u32_, u32_]).unwrap_or_else(|| {
            let id = o.id();
            globals.put(OP_TYPE_FUNCTION, &[id, v4, u32_, u32_]);
            id
        });
        let mut s = Shared {
            bool_,
            u32_,
            v2,
            v4,
            u64_,
            table,
            table_ptr,
            records,
            record,
            word,
            kept: [(); 6].map(|()| o.id()),
            failed: 0,
            numbers: BTreeMap::new(),
        };
        // an empty pool at first: no address is in it
        let zero = s.number(o, 0);
        let mut variables = Out {
            w: Vec::new(),
            next: 0,
        };
        for v in s.kept {
            variables.put(OP_VARIABLE, &[private, v, SC_PRIVATE, zero]);
        }
        let added = Added {
            globals,
            variables,
            array,
            block,
            search_type,
        };
        Some((added, s))
    }

    /// Writes all of `m` before its functions. `entry`: the entry point and the function that takes its place; `copies`
    /// gives the ids made from one, which are decorated as it is; `more`: Private variables beside the shared ones.
    fn head(
        &self,
        m: &ModView<'_>,
        s: &Shared,
        (entry, entry_fn): (u32, u32),
        copies: impl Fn(u32, &mut Vec<u32>),
        more: &[u32],
        w: &mut Vec<u32>,
    ) {
        w.extend_from_slice(&m.w[..5]);
        let (mut typed, mut of) = (false, Vec::new());
        let mut i = 5;
        while i < m.first_fn {
            let ins = m.insn(i);
            let op = ins[0] & 0xffff;
            if !typed && OP_IS_TYPE_OR_CONST.contains(&op) {
                typed = true;
                for of in [
                    &[self.array, DEC_ARRAY_STRIDE, RECORD][..],
                    &[self.block, DEC_BLOCK],
                ] {
                    w.push(hdr(of.len() + 1, OP_DECORATE));
                    w.extend_from_slice(of);
                }
                let member = [self.block, 0];
                w.extend_from_slice(&[hdr(5, OP_MEMBER_DECORATE), member[0], 0, DEC_OFFSET, 0]);
                w.extend_from_slice(&[hdr(4, OP_MEMBER_DECORATE), member[0], 0, DEC_NON_WRITABLE]);
            }
            let at = w.len();
            w.extend_from_slice(ins);
            match op {
                OP_ENTRY_POINT => {
                    w[at + 2] = entry_fn;
                    if m.w[1] >= SPIRV_VERSION_1_4 {
                        w.extend_from_slice(&s.kept);
                        w.extend_from_slice(more);
                        w[at] = hdr(ins.len() + s.kept.len() + more.len(), op);
                    }
                }
                OP_EXECUTION_MODE | OP_EXECUTION_MODE_ID if ins[1] == entry => w[at + 1] = entry_fn,
                OP_DECORATE | OP_DECORATE_ID | OP_DECORATE_STRING => {
                    // the copies are decorated as what they were made from
                    of.clear();
                    copies(ins[1], &mut of);
                    for &copy in &of {
                        let at = w.len();
                        w.extend_from_slice(ins);
                        w[at + 1] = copy;
                    }
                }
                _ => {}
            }
            i += ins.len();
        }
        w.extend_from_slice(&self.globals.w);
        for (&c, &id) in &s.numbers {
            w.extend_from_slice(&[hdr(4, OP_CONSTANT), s.u32_, id, c]);
        }
        w.extend_from_slice(&self.variables.w);
    }
}

/// A module, its functions and the raw load helpers among them.
struct Scan<'a> {
    m: ModView<'a>,
    ids: Ids,
    entry: u32,
    fns: Vec<(usize, usize)>,
    helpers: BTreeMap<u32, Helper>,
    table: u32,
    table_ptr: u32,
    /// Where the wide helper leaves its other words; 0: no wide helper.
    rest: u32,
    /// Private variables only the helpers write.
    theirs: Vec<u32>,
}

/// Reads the module `words`, whose one entry point is of one of the `models`. `None`: no raw load helper, or not of the form.
fn scan<'a>(words: &'a [u32], models: &[u32]) -> Option<Scan<'a>> {
    if words.len() < 5 || words[0] != SPV_MAGIC || words[3] == 0 || words[3] > 0x0040_0000 {
        return None;
    }
    let mut m = ModView {
        w: words,
        first_fn: words.len(),
        def_at: crate::words::table::<usize>(words[3] as usize)?,
    };
    let mut ids = Ids::default();
    let (mut entry, mut casts, mut switches) = (None, false, false);
    let (mut fns, mut open) = (Vec::new(), None);
    let mut i = 5;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        if len == 0 || i + len > words.len() {
            return None;
        }
        let ins = &words[i..i + len];
        match ins[0] & 0xffff {
            OP_ENTRY_POINT if len >= 4 => {
                if !models.contains(&ins[1]) || entry.replace(ins[2]).is_some() {
                    return None;
                }
            }
            OP_GROUP_DECORATE | OP_GROUP_MEMBER_DECORATE => return None,
            OP_FUNCTION if len == 5 => {
                m.first_fn = m.first_fn.min(i);
                open = Some(i);
            }
            OP_FUNCTION_END => fns.push((open.take()?, i)),
            OP_CONVERT_U_TO_PTR => casts = true,
            OP_SWITCH => switches = true,
            _ => {}
        }
        let r = result_id(&mut ids, ins);
        if r != 0 {
            *m.def_at.get_mut(r as usize)? = i;
        }
        i += len;
    }
    let entry = entry?;
    if !casts || switches {
        return None;
    }

    // the helpers, which all read one table
    let mut helpers = BTreeMap::new();
    let (mut table, mut table_ptr, mut rest) = (0, 0, 0);
    let mut theirs = Vec::new();
    for &(start, end) in &fns {
        if words[start + 2] == entry || reads_volatile(&m, start, end) {
            continue;
        }
        let (helper, its_table, its_ptr) = if let Some(h) = analyse_helper(&m, &mut ids, start, end)
        {
            if rest != 0 && rest != h.priv_arr {
                return None;
            }
            rest = h.priv_arr;
            let of = (h.table_var, h.table_ptr_ty);
            (Helper::Wide(h), of.0, of.1)
        } else if let Some((n, t, p)) = run_helper(&m, &mut ids, start, end) {
            (Helper::Run(n), t, p)
        } else {
            continue;
        };
        if table != 0 && table != its_table {
            return None;
        }
        (table, table_ptr) = (its_table, its_ptr);
        helpers.insert(words[start + 2], helper);
        let mut i = start;
        while i < end {
            let ins = m.insn(i);
            if ins[0] & 0xffff == OP_STORE {
                let var = m.root(ins[1]);
                if m.global_var_sc(var) == Some(SC_PRIVATE) && var != rest {
                    theirs.push(var);
                }
            }
            i += ins.len();
        }
    }
    if table == 0 {
        return None;
    }
    Some(Scan {
        m,
        ids,
        entry,
        fns,
        helpers,
        table,
        table_ptr,
        rest,
        theirs,
    })
}

/// The vertex module `words` with its raw global loads checked a pointer at a time; `None`: nothing to do, or not of the
/// form, which leaves the module as it is.
pub(crate) fn based_raw_loads(words: &[u32]) -> Option<Based> {
    let Scan {
        m,
        mut ids,
        entry,
        fns,
        helpers,
        table,
        table_ptr,
        rest,
        theirs,
    } = scan(words, &[MODEL_VERTEX])?;
    let span = *fns.iter().find(|f| words[f.0 + 2] == entry)?;
    let main = read_main(&m, &mut ids, span, &helpers, &theirs, rest)?;

    // the reads, by pointer and x
    let (mut pointers, mut checks, mut reads) = (Vec::new(), Vec::<Check>::new(), BTreeMap::new());
    let mut i = main.start;
    while i < main.end {
        let ins = m.insn(i);
        if ins[0] & 0xffff == OP_FUNCTION_CALL {
            let (lo, hi) = (ins[4], ins[5]);
            let same = |x: u32| main.same.get(x as usize).copied().unwrap_or(false);
            let address = address(&m, &main.same, lo, hi).or_else(|| {
                (same(lo) && same(hi)).then(|| Address {
                    pointer: (m.plain(lo), m.plain(hi)),
                    x: 0,
                    offset: 0,
                })
            })?;
            let last = address.offset + helpers[&ins[3]].reach();
            let pointer = pointers
                .iter()
                .position(|&p| p == address.pointer)
                .unwrap_or_else(|| {
                    pointers.push(address.pointer);
                    pointers.len() - 1
                });
            let check = checks
                .iter()
                .position(|c| c.pointer == pointer && c.x == address.x)
                .unwrap_or_else(|| {
                    checks.push(Check {
                        pointer,
                        x: address.x,
                        last,
                    });
                    checks.len() - 1
                });
            checks[check].last = checks[check].last.max(last);
            reads.insert(i, Read { address, check });
        }
        i += ins.len();
    }
    if reads.len() < MIN_READS || reads.len() < 2 * checks.len() {
        return None;
    }

    // ---------- The new module ----------
    let mut o = Out {
        w: Vec::with_capacity(words.len() * 5 / 2),
        next: words[3],
    };
    let (mut added, mut s) = Added::new(&m, table, table_ptr, &mut o)?;
    let bool_ = s.bool_;
    let [private_bool, no] = [(); 2].map(|()| o.id());
    s.failed = o.id();
    let globals = &mut added.globals;
    globals.put(OP_TYPE_POINTER, &[private_bool, SC_PRIVATE, bool_]);
    globals.put(OP_CONSTANT_FALSE, &[bool_, no]);
    let failed = [private_bool, s.failed, SC_PRIVATE, no];
    added.variables.put(OP_VARIABLE, &failed);

    // the entry point: the reads, then the old main if one of them was not in its pointer's pool
    let [search_fn, reads_fn, entry_fn] = [(); 3].map(|()| o.id());
    s.search_function(&mut o, search_fn, added.search_type);
    let (void, main_type) = (words[main.start + 1], words[main.start + 4]);
    o.put(OP_FUNCTION, &[void, entry_fn, 0, main_type]);
    let [begin, again, done] = [(); 3].map(|()| o.id());
    o.put(OP_LABEL, &[begin]);
    o.get(OP_FUNCTION_CALL, void, &[reads_fn]);
    let failed = o.get(OP_LOAD, bool_, &[s.failed]);
    o.put(OP_SELECTION_MERGE, &[done, 0]);
    o.put(OP_BRANCH_CONDITIONAL, &[failed, again, done]);
    o.put(OP_LABEL, &[again]);
    for &v in main.writes.iter().chain((rest != 0).then_some(&rest)) {
        if m.word(v, 0) >> 16 > 4 {
            let first = m.word(v, 4);
            if !matches!(m.op(first), OP_CONSTANT_TRUE..=OP_SPEC_CONSTANT_OP) {
                return None;
            }
            o.put(OP_STORE, &[v, first]); // (as the first instruction of the shader finds it)
        }
    }
    o.get(OP_FUNCTION_CALL, void, &[entry]);
    o.put(OP_BRANCH, &[done]);
    o.put(OP_LABEL, &[done]);
    o.put(OP_RETURN, &[]);
    o.put(OP_FUNCTION_END, &[]);

    let (copies, early) = reads_function(
        &m,
        &mut ids,
        &main,
        &helpers,
        &reads,
        &pointers,
        &checks,
        &mut s,
        &mut o,
        (reads_fn, search_fn),
    )?;

    // ---------- Around the functions ----------
    let mut w = Vec::with_capacity(words.len() + o.w.len() + 512);
    let decorated = |x: u32, of: &mut Vec<u32>| {
        let copies = [copies.get(x as usize), early.get(&x)];
        of.extend(copies.into_iter().flatten().filter(|&&c| c != 0));
    };
    added.head(&m, &s, (entry, entry_fn), decorated, &[s.failed], &mut w);
    // The old main, without the outputs that are the same either way
    w.extend_from_slice(&words[m.first_fn..main.start]);
    i = main.start;
    while i < main.end {
        let ins = m.insn(i);
        if ins[0] & 0xffff != OP_STORE || !main.kept.contains(&m.root(ins[1])) {
            w.extend_from_slice(ins);
        }
        i += ins.len();
    }
    w.extend_from_slice(&words[main.end..]);
    w.extend_from_slice(&o.w);
    w[3] = o.next;
    Some(Based {
        words: w,
        reads: reads.len(),
        pointers: pointers.len(),
        checks: checks.len(),
        kept: main.kept.len(),
    })
}

/// Gives the same wherever it stands in the function.
fn is_early_op(op: u32) -> bool {
    matches!(
        op,
        OP_LOAD
            | OP_ACCESS_CHAIN
            | OP_IN_BOUNDS_ACCESS_CHAIN
            | OP_COPY_OBJECT
            | OP_COMPOSITE_CONSTRUCT
            | OP_COMPOSITE_EXTRACT
            | OP_BITCAST
            | OP_IADD
            | OP_I_SUB
            | OP_I_MUL
            | OP_U_MUL_EXTENDED
            | OP_SELECT
            | OP_I_EQUAL
            | OP_I_NOT_EQUAL
            | OP_U_LESS_THAN
            | OP_U_LESS_THAN_EQUAL
            | OP_U_GREATER_THAN
            | OP_LOGICAL_AND
            | OP_LOGICAL_OR
            | OP_LOGICAL_NOT
            | OP_SHIFT_LEFT_LOGICAL
            | OP_SHIFT_RIGHT_LOGICAL
            | OP_BITWISE_AND
            | OP_BITWISE_OR
    )
}

impl ModView<'_> {
    /// Writes a copy of what `x`, a value that is the same for the draw, is made of; `x`'s id there. `None`: too much.
    fn early(
        &self,
        ids: &mut Ids,
        main: &Main,
        o: &mut Out,
        done: &mut BTreeMap<u32, u32>,
        x: u32,
    ) -> Option<u32> {
        if let Some(&id) = done.get(&x) {
            return Some(id);
        }
        let at = *self.def_at.get(x as usize)?;
        if at < self.first_fn {
            return Some(x);
        }
        if done.len() > 256 || !main.same[x as usize] {
            return None;
        }
        let mut ins = self.insn(at).to_vec();
        if !ids.read(&ins) || !is_early_op(ins[0] & 0xffff) {
            return None;
        }
        let result = ids.result;
        let parts: Vec<usize> = (ids.positions.iter().map(|&k| k as usize))
            .filter(|&k| k != result && k != ids.ty)
            .collect();
        done.insert(x, 0); // (counts it on the way down)
        for k in parts {
            ins[k] = self.early(ids, main, o, done, ins[k])?;
        }
        ins[result] = o.id();
        o.w.extend_from_slice(&ins);
        done.insert(x, ins[result]);
        Some(ins[result])
    }
}

/// Writes the copy of `main` whose raw loads read from the pointers' pools; what each of `main`'s ids is there, and the
/// ids that were copied a second time, for the lookups.
#[allow(clippy::too_many_arguments)]
fn reads_function(
    m: &ModView<'_>,
    ids: &mut Ids,
    main: &Main,
    helpers: &BTreeMap<u32, Helper>,
    reads: &BTreeMap<usize, Read>,
    pointers: &[(u32, u32)],
    checks: &[Check],
    s: &mut Shared,
    o: &mut Out,
    (id, search_fn): (u32, u32),
) -> Option<(Vec<u32>, BTreeMap<u32, u32>)> {
    let mut copy = crate::words::table::<u32>(m.def_at.len())?;
    let mut i = main.start + m.insn(main.start).len();
    while i < main.end {
        let r = result_id(ids, m.insn(i));
        if r != 0 {
            copy[r as usize] = o.id();
        }
        i += m.insn(i).len();
    }
    let new = |x: u32| match copy.get(x as usize) {
        Some(&c) if c != 0 => c,
        _ => x,
    };
    // Behind the instruction that makes a value, or behind the variables for one from outside of main
    let behind = |x: u32| {
        let mut at = m.def_at.get(x as usize).copied().unwrap_or(0);
        if at < main.first {
            return main.first;
        }
        at += m.insn(at).len();
        while m.w[at] & 0xffff == OP_PHI {
            at += m.insn(at).len();
        }
        at
    };
    // where the checks go
    let mut todo: Vec<(usize, usize)> = (0..checks.len())
        .map(|k| {
            (
                if checks[k].x == 0 {
                    main.first
                } else {
                    behind(checks[k].x)
                },
                k,
            )
        })
        .collect();
    todo.sort_unstable();
    let mut todo = todo.into_iter().peekable();
    if m.w[main.first] & 0xffff == OP_PHI || reads.keys().any(|&at| at < main.first) {
        return None;
    }

    let as_u32 = |s: &Shared, o: &mut Out, x: u32| {
        if m.word(x, 1) == s.u32_ {
            new(x)
        } else {
            o.get(OP_BITCAST, s.u32_, &[new(x)])
        }
    };
    let (mut places, mut early) = (Vec::new(), BTreeMap::new());
    let mut checked = vec![(0, 0); checks.len()];
    let mut sink = [0; 2];
    // the block main starts in, and the one its first instructions end up in
    let (first_block, mut last_block) = (m.w[main.start + m.insn(main.start).len() + 1], 0);
    let head = m.insn(main.start);
    o.put(OP_FUNCTION, &[head[1], id, head[3], head[4]]);
    i = main.start + head.len();
    while i < main.end {
        if i == main.first {
            let zero = s.number(o, 0);
            sink = [6, 7].map(|w| s.table_word(o, zero, w));
            let mut all = Vec::with_capacity(pointers.len());
            for &(lo, hi) in pointers {
                let mut at = [lo, hi];
                for x in &mut at {
                    let typed = m.word(*x, 1) == s.u32_;
                    *x = m.early(ids, main, o, &mut early, *x)?;
                    if !typed {
                        *x = o.get(OP_BITCAST, s.u32_, &[*x]);
                    }
                }
                all.push(at);
            }
            (places, last_block) = s.places(o, &all, search_fn, new(first_block));
        }
        while let Some((_, k)) = todo.next_if(|t| t.0 == i) {
            let c = &checks[k];
            let x = if c.x == 0 {
                s.number(o, 0)
            } else {
                as_u32(s, o, c.x)
            };
            checked[k] = s.check(o, places[c.pointer], sink, x, c.last);
        }
        let ins = m.insn(i);
        if let Some(read) = reads.get(&i) {
            let (records, x) = checked[read.check];
            let from = (records, x, read.address.offset);
            s.read(o, &helpers[&ins[3]], from, ins[1], new(ins[2]));
        } else {
            ids.read(ins);
            let result = ids.result;
            let at = o.w.len();
            o.w.extend_from_slice(ins);
            let ids = ids.positions.iter().map(|&k| k as usize);
            for k in ids.chain((result != 0).then_some(result)) {
                // (a phi's edge from the first block comes from where that block now ends)
                o.w[at + k] = if ins[k] == first_block && ins[0] & 0xffff == OP_PHI {
                    last_block
                } else {
                    new(ins[k])
                };
            }
        }
        i += ins.len();
    }
    o.put(OP_FUNCTION_END, &[]);
    todo.next().is_none().then_some((copy, early))
}

#[cfg(test)]
pub(super) mod tests;
