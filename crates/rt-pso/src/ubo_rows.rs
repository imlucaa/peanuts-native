// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_UBO_ROWS`: a uniform buffer read by a calculated address takes the whole row at once.
//!
//! The guest reads constant buffers by a byte address, and the translator makes each word of such a read a load of its
//! own: row `d >> 2`, component `d & 3` with `d = address >> 2`. A skinned character reads its bones like that, three rows
//! of four words each for every bone, and a driver sees twelve loads that each choose a component by the vertex. The
//! address is an index times the size of a structure plus a constant, though, and that size is a multiple of 16: which
//! component a word is, is known here. So the load becomes the row's `vec4` and an extract with a constant, and the driver
//! finds that four loads are the same one.
//!
//! The row stays the same for every address inside the buffer: sums are split only where no carry is lost (see [`Row`]). An
//! address that wraps below zero gives another row than before, and both lie outside every buffer. A read whose component
//! cannot be known is left as it is.

use crate::spv::*;
use std::collections::{HashMap, HashSet};

/// The Vulkan limit on a module's id bound.
const MAX_BOUND: u32 = 0x3f_ffff;
/// New ids a read takes at most: a cast, two sums and a shift, the pointer and the load.
const IDS_PER_READ: usize = 6;
/// How deep a sum or a chain of casts is followed.
const MAX_DEPTH: u32 = 32;

/// What is known of a 32-bit value: it is `value` in its lowest `bits` bits.
#[derive(Clone, Copy, Default)]
struct Low {
    bits: u32,
    value: u32,
}

impl Low {
    fn of(bits: u32, value: u32) -> Self {
        let mask = 1u32.checked_shl(bits).map_or(u32::MAX, |b| b - 1);
        Self {
            bits: bits.min(32),
            value: value & mask,
        }
    }

    /// Whether the value is a multiple of `1 << bits`.
    fn clear(self, bits: u32) -> bool {
        self.bits >= bits && self.value & ((1 << bits) - 1) == 0
    }
}

/// `((base + before) >> shift) + after`: the row an address leads to. `base` and `before` are multiples of `1 << shift`,
/// and the sum with `before` wraps as the shader's own does.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Row {
    base: u32,
    before: u32,
    shift: u32,
    after: u32,
}

struct Read {
    /// Where the load is.
    at: usize,
    var: u32,
    member: u32,
    row: Row,
    component: u32,
}

struct Module<'a> {
    w: &'a [u32],
    /// Where each id is made, 0: nowhere.
    def: Vec<usize>,
    /// Where the first function starts: types and constants go before it.
    functions: usize,
    /// Ids with a decoration, and structures that are uniform buffers.
    decorated: HashSet<u32>,
    blocks: HashSet<u32>,
    low: HashMap<u32, Low>,
}

impl<'a> Module<'a> {
    fn read(w: &'a [u32]) -> Option<Self> {
        if w.len() < 5 || w[0] != SPV_MAGIC || w[3] > MAX_BOUND {
            return None;
        }
        let mut m = Self {
            w,
            def: vec![0; w[3] as usize],
            functions: 0,
            decorated: HashSet::new(),
            blocks: HashSet::new(),
            low: HashMap::new(),
        };
        let mut i = 5;
        while i < w.len() {
            let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
            if len == 0 || len > w.len() - i {
                return None;
            }
            let a = &w[i + 1..i + len];
            let made = match op {
                OP_DECORATE if len >= 3 => {
                    m.decorated.insert(a[0]);
                    if a[1] == DEC_BLOCK {
                        m.blocks.insert(a[0]);
                    }
                    0
                }
                // what a group decorates is not followed
                OP_DECORATION_GROUP | OP_GROUP_DECORATE | OP_GROUP_MEMBER_DECORATE => return None,
                OP_FUNCTION if m.functions == 0 => {
                    m.functions = i;
                    0
                }
                OP_TYPE_INT | OP_TYPE_FLOAT | OP_TYPE_VECTOR | OP_TYPE_ARRAY | OP_TYPE_STRUCT
                | OP_TYPE_POINTER
                    if len >= 2 =>
                {
                    a[0]
                }
                OP_CONSTANT
                | OP_VARIABLE
                | OP_ACCESS_CHAIN
                | OP_IN_BOUNDS_ACCESS_CHAIN
                | OP_COPY_OBJECT
                | OP_BITCAST
                | OP_IADD
                | OP_I_MUL
                | OP_SHIFT_LEFT_LOGICAL
                | OP_SHIFT_RIGHT_LOGICAL
                | OP_BITWISE_AND
                    if len >= 4 =>
                {
                    a[1]
                }
                _ => 0,
            };
            if made != 0 {
                *m.def.get_mut(made as usize)? = i;
            }
            i += len;
        }
        (m.functions != 0).then_some(m)
    }

    /// Word `k` of the instruction that makes `id`, 0 where there is none.
    fn word(&self, id: u32, k: usize) -> u32 {
        match self.def.get(id as usize) {
            Some(&at) if at != 0 && k < (self.w[at] >> 16) as usize => self.w[at + k],
            _ => 0,
        }
    }

    fn op(&self, id: u32) -> u32 {
        self.word(id, 0) & 0xffff
    }

    fn is_i32(&self, ty: u32) -> bool {
        self.op(ty) == OP_TYPE_INT && self.word(ty, 2) == 32
    }

    /// The type of what an instruction in [`Self::def`] makes.
    fn is_i32_value(&self, id: u32) -> bool {
        self.op(id) >= OP_CONSTANT && self.is_i32(self.word(id, 1))
    }

    /// `id` behind casts between 32-bit integers.
    fn plain(&self, mut id: u32) -> u32 {
        for _ in 0..MAX_DEPTH {
            if !matches!(self.op(id), OP_BITCAST | OP_COPY_OBJECT)
                || !self.is_i32_value(id)
                || !self.is_i32_value(self.word(id, 3))
            {
                break;
            }
            id = self.word(id, 3);
        }
        id
    }

    fn number(&self, id: u32) -> Option<u32> {
        let id = self.plain(id);
        (self.op(id) == OP_CONSTANT && self.is_i32_value(id)).then(|| self.word(id, 3))
    }

    /// The two operands of an instruction `op` on 32-bit integers.
    fn operands(&self, id: u32, op: u32) -> Option<(u32, u32)> {
        let id = self.plain(id);
        (self.op(id) == op && self.is_i32_value(id)).then(|| (self.word(id, 3), self.word(id, 4)))
    }

    /// `x >> by` as (x).
    fn shifted(&self, id: u32, by: u32) -> Option<u32> {
        let (x, n) = self.operands(id, OP_SHIFT_RIGHT_LOGICAL)?;
        (self.number(n) == Some(by)).then_some(x)
    }

    /// A sum as what is calculated and what is constant.
    fn split(&self, id: u32) -> (u32, u32) {
        let (mut id, mut constant) = (self.plain(id), 0u32);
        for _ in 0..MAX_DEPTH {
            let Some((a, b)) = self.operands(id, OP_IADD) else {
                break;
            };
            let (rest, c) = match (self.number(a), self.number(b)) {
                (_, Some(c)) => (a, c),
                (Some(c), _) => (b, c),
                _ => break,
            };
            (id, constant) = (self.plain(rest), constant.wrapping_add(c));
        }
        (id, constant)
    }

    /// The low bits known of `id`.
    fn low(&mut self, id: u32, depth: u32) -> Low {
        let id = self.plain(id);
        if let Some(c) = self.number(id) {
            return Low::of(32, c);
        }
        if let Some(&l) = self.low.get(&id) {
            return l;
        }
        if depth == MAX_DEPTH {
            return Low::default();
        }
        let l = self.low_of(id, depth + 1);
        self.low.insert(id, l);
        l
    }

    fn low_of(&mut self, id: u32, depth: u32) -> Low {
        if let Some((a, b)) = self.operands(id, OP_IADD) {
            let (a, b) = (self.low(a, depth), self.low(b, depth));
            return Low::of(a.bits.min(b.bits), a.value.wrapping_add(b.value));
        }
        if let Some((a, b)) = self.operands(id, OP_I_MUL) {
            let (x, c) = match (self.number(a), self.number(b)) {
                (_, Some(c)) => (a, c),
                (Some(c), _) => (b, c),
                _ => return Low::default(),
            };
            let x = self.low(x, depth);
            return Low::of(x.bits + c.trailing_zeros(), x.value.wrapping_mul(c));
        }
        if let Some((a, b)) = self.operands(id, OP_SHIFT_LEFT_LOGICAL) {
            if let Some(n) = self.number(b).filter(|n| *n < 32) {
                let x = self.low(a, depth);
                return Low::of(x.bits + n, x.value << n);
            }
        }
        if let Some((a, b)) = self.operands(id, OP_SHIFT_RIGHT_LOGICAL) {
            if let Some(n) = self.number(b).filter(|n| *n < 32) {
                let x = self.low(a, depth);
                return Low::of(x.bits.saturating_sub(n), x.value >> n);
            }
        }
        Low::default()
    }

    /// The word address `d` of a read as its row and component, where the component is known.
    fn place(&mut self, d: u32) -> Option<(Row, u32)> {
        let (base, words) = self.split(d);
        if self.op(base) == OP_CONSTANT {
            return None;
        }
        // `d = (bytes >> 2) + words` with `bytes = start + c`, `start` a multiple of 16: the bytes below a row and the
        // words together say how many rows further it is
        if let Some(bytes) = self.shifted(base, 2) {
            let (start, c) = self.split(bytes);
            if c & 3 == 0 && self.op(start) != OP_CONSTANT && self.low(start, 0).clear(4) {
                let rest = ((c >> 2) & 3).wrapping_add(words);
                let row = Row {
                    base: start,
                    before: c & !15,
                    shift: 4,
                    after: (rest as i32 >> 2) as u32,
                };
                return Some((row, rest & 3));
            }
        }
        self.low(base, 0).clear(2).then(|| {
            let row = Row {
                base,
                before: words & !3,
                shift: 2,
                after: 0,
            };
            (row, words & 3)
        })
    }

    /// The type of the rows of member `member` of the uniform buffer `var`: an array of `vec4`.
    fn row_type(&self, var: u32, member: u32) -> Option<u32> {
        let ptr = self.word(var, 1);
        if self.op(var) != OP_VARIABLE
            || self.word(var, 3) != SC_UNIFORM
            || self.op(ptr) != OP_TYPE_POINTER
        {
            return None;
        }
        let block = self.word(ptr, 3);
        if self.op(block) != OP_TYPE_STRUCT || !self.blocks.contains(&block) {
            return None;
        }
        let rows = self.word(block, 2 + self.number(member)? as usize);
        let row = self.word(rows, 2);
        (self.op(rows) == OP_TYPE_ARRAY && self.op(row) == OP_TYPE_VECTOR && self.word(row, 3) == 4)
            .then_some(row)
    }

    /// The load at `at`, if it reads one component of a calculated row.
    fn find(&mut self, at: usize) -> Option<(Read, u32)> {
        let ins = &self.w[at..at + (self.w[at] >> 16) as usize];
        // (with memory operands: not a plain read)
        let [_, ty, _, p] = *ins else {
            return None;
        };
        let chain = *self.def.get(p as usize)?;
        if !matches!(self.op(p), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
            || self.w[chain] >> 16 != 7
            || self.decorated.contains(&p)
        {
            return None;
        }
        let [var, member, row, component] = [3, 4, 5, 6].map(|k| self.word(p, k));
        let row_type = self.row_type(var, member)?;
        if self.word(row_type, 2) != ty || self.number(component).is_some() {
            return None;
        }
        let d = self.shifted(row, 2)?;
        let (a, b) = self.operands(component, OP_BITWISE_AND)?;
        let masked = match (self.number(a), self.number(b)) {
            (_, Some(3)) => a,
            (Some(3), _) => b,
            _ => return None,
        };
        if self.plain(masked) != self.plain(d) {
            return None;
        }
        let (row, component) = self.place(d)?;
        let read = Read {
            at,
            var,
            member,
            row,
            component,
        };
        Some((read, row_type))
    }
}

/// The module being written.
struct Out {
    words: Vec<u32>,
    bound: u32,
    /// Types and constants of the module, and those added.
    known: HashMap<(u32, u32, u32), u32>,
    added: Vec<u32>,
}

impl Out {
    fn id(&mut self) -> u32 {
        self.bound += 1;
        self.bound - 1
    }

    fn put(&mut self, op: u32, ty: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        self.words
            .extend_from_slice(&[(operands.len() as u32 + 3) << 16 | op, ty, id]);
        self.words.extend_from_slice(operands);
        id
    }

    fn global(&mut self, key: (u32, u32, u32), ins: impl FnOnce(u32) -> [u32; 4]) -> u32 {
        if let Some(&id) = self.known.get(&key) {
            return id;
        }
        let id = self.id();
        self.added.extend_from_slice(&ins(id));
        self.known.insert(key, id);
        id
    }

    fn number(&mut self, uint: u32, c: u32) -> u32 {
        self.global((OP_CONSTANT, uint, c), |id| {
            [(4 << 16) | OP_CONSTANT, uint, id, c]
        })
    }

    fn pointer(&mut self, to: u32) -> u32 {
        self.global((OP_TYPE_POINTER, SC_UNIFORM, to), |id| {
            [(4 << 16) | OP_TYPE_POINTER, id, SC_UNIFORM, to]
        })
    }
}

/// The module with whole rows read where the component is known, and the number of such reads, or `None` when there is
/// none (or the words are not a module).
pub fn ubo_rows(w: &[u32]) -> Option<(Vec<u32>, usize)> {
    let mut m = Module::read(w)?;
    let (mut reads, mut uint, mut known) = (Vec::new(), 0, HashMap::new());
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        match w[i] & 0xffff {
            OP_TYPE_INT if len == 4 && w[i + 2] == 32 && w[i + 3] == 0 => uint = w[i + 1],
            OP_CONSTANT if len == 4 && i < m.functions => {
                known
                    .entry((OP_CONSTANT, w[i + 1], w[i + 3]))
                    .or_insert(w[i + 2]);
            }
            OP_TYPE_POINTER if len == 4 && !m.decorated.contains(&w[i + 1]) => {
                known
                    .entry((OP_TYPE_POINTER, w[i + 2], w[i + 3]))
                    .or_insert(w[i + 1]);
            }
            OP_LOAD => reads.extend(m.find(i)),
            _ => {}
        }
        i += len;
    }
    if uint == 0
        || reads.is_empty()
        || reads.len() > (MAX_BOUND - w[3]) as usize / (2 * IDS_PER_READ)
    {
        return None;
    }
    let mut out = Out {
        words: Vec::new(),
        bound: w[3],
        known,
        added: Vec::new(),
    };
    out.words
        .try_reserve_exact(w.len() + 36 * reads.len())
        .ok()?;
    let mut from = m.functions;
    for (r, row_type) in &reads {
        out.words.extend_from_slice(&w[from..r.at]);
        let mut x = r.row.base;
        if m.word(x, 1) != uint {
            x = out.put(OP_BITCAST, uint, &[x]);
        }
        if r.row.before != 0 {
            let c = out.number(uint, r.row.before);
            x = out.put(OP_IADD, uint, &[x, c]);
        }
        let shift = out.number(uint, r.row.shift);
        x = out.put(OP_SHIFT_RIGHT_LOGICAL, uint, &[x, shift]);
        if r.row.after != 0 {
            let c = out.number(uint, r.row.after);
            x = out.put(OP_IADD, uint, &[x, c]);
        }
        let to = out.pointer(*row_type);
        let p = out.put(OP_ACCESS_CHAIN, to, &[r.var, r.member, x]);
        let v = out.put(OP_LOAD, *row_type, &[p]);
        let (ty, id) = (w[r.at + 1], w[r.at + 2]);
        out.words
            .extend_from_slice(&[(5 << 16) | OP_COMPOSITE_EXTRACT, ty, id, v, r.component]);
        from = r.at + 4;
    }
    out.words.extend_from_slice(&w[from..]);
    let mut words = w[..m.functions].to_vec();
    words.extend_from_slice(&out.added);
    words.extend_from_slice(&out.words);
    words[3] = out.bound;
    Some((words, reads.len()))
}
