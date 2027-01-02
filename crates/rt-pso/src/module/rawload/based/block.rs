// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_RAWLOAD_BLOCK`: a compute module's raw global loads checked together, a stretch of a block at a time.
//!
//! The task and mesh shaders that run as compute, and the game's own compute shaders, read a record grid of the game the
//! way its vertex shaders do: some 70 loads one after the other, through a handful of pointers. Each load compares its
//! address with the pool looked up last and has a branch for the case that it is not in there, so the driver has to wait
//! for each load before the next.
//!
//! [`based_raw_loads`](super::based_raw_loads) reads first and runs `main` again when a check failed. That is not possible
//! here: these modules have loops, atomics and stores. So this pass asks before it reads. A stretch runs from a load to
//! the last one whose pointer and `X` are known where the stretch starts. In front of it all of them are checked, and the
//! stretch is there twice behind the answer: with every load straight from its pool, and as it was. One of the two runs, so
//! nothing happens twice, and an address outside its pointer's pool is left to the helpers.
//!
//! Why both give the same: the pools of the table are disjoint (`pn_mem_gs_export_chunks`), so an address inside an
//! entry's range is what the helper's own lookup finds, whichever way the entry was found.
//!
//! A stretch ends before anything that is more than arithmetic, a read or a store of the invocation's own or the
//! workgroup's memory: another call, an atomic, a barrier, a subgroup operation (which would miss the invocations that took
//! the other way), a store to a buffer (which a pointer read from a buffer may not be moved across).

use super::*;
use std::collections::BTreeSet;

/// Fewer reads in a block are not worth a lookup.
const MIN_READS: usize = 8;
/// Fewer reads between two fences are not worth being there twice.
const MIN_IN_STRETCH: usize = 3;

/// [`block_raw_loads`]'s module and what is in it.
pub(crate) struct Blocks {
    pub words: Vec<u32>,
    pub reads: usize,
    pub pointers: usize,
    pub checks: usize,
    pub stretches: usize,
}

struct Stretch {
    from: usize,
    to: usize,
    reads: BTreeMap<usize, Read>,
    checks: Vec<Check>,
}

/// A block with its stretches.
struct Plan {
    /// Behind its label.
    start: usize,
    end: usize,
    pointers: Vec<(u32, u32)>,
    stretches: Vec<Stretch>,
    /// The label of what follows the last stretch.
    tail: u32,
}

/// What a stretch may hold: nothing another invocation takes part in, and no way out of the block.
fn is_inner_op(op: u32) -> bool {
    matches!(
        op,
        OP_LINE
            | OP_NO_LINE
            | OP_UNDEF
            | OP_EXT_INST
            | OP_LOAD
            | OP_STORE
            | OP_ACCESS_CHAIN
            | OP_IN_BOUNDS_ACCESS_CHAIN
            | OP_VECTOR_EXTRACT_DYNAMIC..=OP_TRANSPOSE
            | OP_IMAGE_SAMPLE_EXPLICIT_LOD
            | OP_IMAGE_FETCH
            | OP_CONVERT_F_TO_U..=OP_BITCAST
            | OP_S_NEGATE..=OP_S_MUL_EXTENDED
            | OP_ANY..=OP_F_UNORD_GREATER_THAN_EQUAL
            | OP_SHIFT_RIGHT_LOGICAL..=OP_BIT_COUNT
    )
}

/// The parts of the plan that hang on where in the block a value is known.
struct Known<'a, 'b> {
    m: &'a ModView<'b>,
    start: usize,
    end: usize,
    /// From where on a value of the block can be computed.
    from: BTreeMap<u32, usize>,
}

impl Known<'_, '_> {
    /// From where on `x` can be computed; 0: all of the block.
    fn of(&mut self, ids: &mut Ids, x: u32, depth: usize) -> usize {
        let at = self.m.def_at.get(x as usize).copied().unwrap_or(0);
        if at < self.start || at >= self.end {
            return 0;
        }
        if let Some(&from) = self.from.get(&x) {
            return from;
        }
        let ins = self.m.insn(at);
        let behind = at + ins.len();
        let mut from = behind;
        if depth < 64 && ids.read(ins) && is_early_op(ins[0] & 0xffff) {
            let known = if ins[0] & 0xffff == OP_LOAD {
                let var = self.m.root(ins[3]);
                let plain = ins.len() < 5 || ins[4] & 1 == 0; // (not volatile)
                match self.m.global_var_sc(var) {
                    // (one of a buffer the module may write to only ever moves to where its stretch starts, and no
                    // stretch holds a store to a buffer or a wait for others)
                    Some(SC_UNIFORM | SC_PUSH_CONSTANT | SC_INPUT | SC_STORAGE_BUFFER) if plain => {
                        Some(0)
                    }
                    _ => None,
                }
            } else {
                Some(0)
            };
            if let Some(mut known) = known {
                for x in operands(ids, ins) {
                    known = known.max(self.of(ids, x, depth + 1));
                }
                from = known.min(behind);
            }
        }
        self.from.insert(x, from);
        from
    }
}

/// The ids `ins`, which `ids` has read, uses but for its type.
fn operands(ids: &Ids, ins: &[u32]) -> Vec<u32> {
    let at = ids.positions.iter().map(|&k| k as usize);
    at.filter(|&k| k != ids.ty && k != ids.result)
        .map(|k| ins[k])
        .collect()
}

/// `lo` and `hi` without a constant that was added in 64 bits.
fn plus_constant(m: &ModView<'_>, lo: u32, hi: u32) -> Option<Address> {
    let (sum, hi) = (m.plain(lo), m.plain(hi));
    let (a, b) = m.sum(sum)?;
    let (low, c) = match (m.number(a), m.number(b)) {
        (None, Some(c)) => (a, c),
        (Some(c), None) => (b, c),
        _ => return None,
    };
    let (p, q) = m.sum(hi)?;
    let carry = |x: u32| {
        m.carry(x)
            .is_some_and(|(of, part)| of == sum && part == low)
    };
    let high = [(p, q), (q, p)].into_iter().find(|&(_, x)| carry(x))?.0;
    (u64::from(c) <= MAX_REACH && c % 4 == 0).then_some(Address {
        pointer: (low, high),
        x: 0,
        offset: u64::from(c),
    })
}

/// The stretches of the block `start..end`, whose last instruction is at `end`.
fn plan(
    m: &ModView<'_>,
    ids: &mut Ids,
    helpers: &BTreeMap<u32, Helper>,
    any: &[bool],
    (start, end): (usize, usize),
) -> Option<Plan> {
    let mut known = Known {
        m,
        start,
        end,
        from: BTreeMap::new(),
    };
    let mut plan = Plan {
        start,
        end,
        pointers: Vec::new(),
        stretches: Vec::new(),
        tail: 0,
    };
    let mut open = false;
    let mut i = start;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        let next = i + ins.len();
        if let Some(helper) = (op == OP_FUNCTION_CALL && ins.len() == 6)
            .then(|| helpers.get(&ins[3]))
            .flatten()
        {
            let (lo, hi) = (ins[4], ins[5]);
            let address = address(m, any, lo, hi)
                .or_else(|| plus_constant(m, lo, hi))
                .unwrap_or(Address {
                    pointer: (m.plain(lo), m.plain(hi)),
                    x: 0,
                    offset: 0,
                });
            let last = address.offset + helper.reach();
            let from = [address.pointer.0, address.pointer.1, address.x]
                .into_iter()
                .map(|x| known.of(ids, x, 0))
                .max()?;
            if !open || plan.stretches.last().is_none_or(|s| from > s.from) {
                plan.stretches.push(Stretch {
                    from: i,
                    to: next,
                    reads: BTreeMap::new(),
                    checks: Vec::new(),
                });
                open = true;
            }
            let pointer = (plan.pointers.iter())
                .position(|&p| p == address.pointer)
                .unwrap_or_else(|| {
                    plan.pointers.push(address.pointer);
                    plan.pointers.len() - 1
                });
            let s = plan.stretches.last_mut()?;
            let check = (s.checks.iter())
                .position(|c| c.pointer == pointer && c.x == address.x)
                .unwrap_or_else(|| {
                    s.checks.push(Check {
                        pointer,
                        x: address.x,
                        last,
                    });
                    s.checks.len() - 1
                });
            s.checks[check].last = s.checks[check].last.max(last);
            s.reads.insert(i, Read { address, check });
            s.to = next;
        } else if op == OP_SAMPLED_IMAGE {
            return None; // (has to be in the block of its use)
        } else if !is_inner_op(op) || op == OP_STORE && !is_own_store(m, ins) {
            open = false;
        }
        i = next;
    }
    // (what is left alone still goes through the helpers)
    plan.stretches.retain(|s| s.reads.len() >= MIN_IN_STRETCH);
    let mut pointers: Vec<usize> = (plan.stretches.iter())
        .flat_map(|s| s.checks.iter().map(|c| c.pointer))
        .collect();
    pointers.sort_unstable();
    pointers.dedup();
    let reads: usize = plan.stretches.iter().map(|s| s.reads.len()).sum();
    (reads >= MIN_READS && reads >= 2 * pointers.len()).then_some(plan)
}

/// A store to a variable of the invocation or its workgroup.
fn is_own_store(m: &ModView<'_>, ins: &[u32]) -> bool {
    let var = m.root(ins[1]);
    m.op(var) == OP_VARIABLE
        && matches!(
            m.word(var, 3),
            SC_PRIVATE | SC_FUNCTION | SC_WORKGROUP | SC_OUTPUT
        )
}

/// How a value of a stretch gets behind it.
enum Behind {
    Phi,
    /// A pointer or an image, which cannot go through a phi: made again.
    Again,
}

/// Which of the values a stretch makes are among the `used`, in their order. `more` gets what making them again uses.
fn left(
    m: &ModView<'_>,
    ids: &mut Ids,
    s: &Stretch,
    mut used: BTreeSet<u32>,
    more: &mut BTreeSet<u32>,
) -> Option<Vec<(u32, Behind)>> {
    let mut left = Vec::new();
    let mut ats = Vec::new();
    let mut i = s.from;
    while i < s.to {
        ats.push(i);
        i += m.insn(i).len();
    }
    for i in ats.into_iter().rev() {
        let ins = m.insn(i);
        let r = result_id(ids, ins);
        if r == 0 || !used.contains(&r) {
            continue;
        }
        let ty = m.op(ins[ids.ty]);
        if matches!(
            ty,
            OP_TYPE_POINTER | OP_TYPE_IMAGE | OP_TYPE_SAMPLER | OP_TYPE_SAMPLED_IMAGE
        ) {
            let op = ins[0] & 0xffff;
            let again = matches!(op, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
                || op == OP_LOAD && m.global_var_sc(m.root(ins[3])) == Some(SC_UNIFORM_CONSTANT);
            if !again {
                return None;
            }
            let of = operands(ids, ins);
            used.extend(&of);
            more.extend(of);
            left.push((r, Behind::Again));
        } else {
            left.push((r, Behind::Phi));
        }
    }
    left.reverse();
    Some(left)
}

/// Writes one function with stretches.
struct Writer<'a, 'b> {
    m: &'a ModView<'b>,
    helpers: &'a BTreeMap<u32, Helper>,
    search_fn: u32,
    /// What stands for an id behind the stretch that makes it.
    renamed: BTreeMap<u32, u32>,
    /// The copies of ids, for their decorations.
    copies: BTreeMap<u32, Vec<u32>>,
}

impl Writer<'_, '_> {
    fn name(&self, x: u32) -> u32 {
        self.renamed.get(&x).copied().unwrap_or(x)
    }

    /// Writes `ins` with the ids it uses as `name` gives them, and with another `result`.
    fn put(
        &self,
        ids: &mut Ids,
        o: &mut Out,
        ins: &[u32],
        result: Option<u32>,
        name: impl Fn(u32) -> u32,
    ) {
        ids.read(ins);
        let at = o.w.len();
        o.w.extend_from_slice(ins);
        for &k in &ids.positions {
            o.w[at + k as usize] = name(ins[k as usize]);
        }
        if let Some(result) = result.filter(|_| ids.result != 0) {
            o.w[at + ids.result] = result;
        }
    }

    /// `x` as it can be used at `at`: itself, or a copy of what it is made of.
    fn early(
        &mut self,
        ids: &mut Ids,
        o: &mut Out,
        done: &mut BTreeMap<u32, u32>,
        x: u32,
        at: usize,
    ) -> u32 {
        if self.m.def_at.get(x as usize).is_none_or(|&d| d < at) {
            return self.name(x);
        }
        if let Some(&id) = done.get(&x) {
            return id;
        }
        let ins = self.m.insn(self.m.def_at[x as usize]);
        ids.read(ins);
        for y in operands(ids, ins) {
            let id = self.early(ids, o, done, y, at);
            done.insert(y, id);
        }
        let id = o.id();
        self.put(ids, o, ins, Some(id), |y| {
            done.get(&y).copied().unwrap_or(y)
        });
        self.copies.entry(x).or_default().push(id);
        done.insert(x, id);
        id
    }

    /// Writes a block's stretches and all between them; the block is `label`.
    fn block(
        &mut self,
        ids: &mut Ids,
        s: &mut Shared,
        o: &mut Out,
        plan: &Plan,
        left: &[Vec<(u32, Behind)>],
        label: u32,
    ) {
        let m = self.m;
        // the pointers looked up: the pool's records and how many bytes follow
        let mut places: Vec<Option<(u32, u32)>> = vec![None; plan.pointers.len()];
        let mut block = label;
        let mut i = plan.start;
        for (n, (t, left)) in plan.stretches.iter().zip(left).enumerate() {
            while i < t.from {
                let ins = m.insn(i);
                self.put(ids, o, ins, None, |x| self.name(x));
                i += ins.len();
            }
            // The values a check needs, where the stretch starts
            let mut done = BTreeMap::new();
            let as_u32 = |s: &Shared, o: &mut Out, x: u32, id: u32| {
                if m.word(x, 1) == s.u32_ {
                    id
                } else {
                    o.get(OP_BITCAST, s.u32_, &[id])
                }
            };
            let (mut which, mut all) = (Vec::new(), Vec::new());
            for (k, &(lo, hi)) in plan.pointers.iter().enumerate() {
                if places[k].is_none() && t.checks.iter().any(|c| c.pointer == k) {
                    let at = [lo, hi].map(|x| {
                        let id = self.early(ids, o, &mut done, x, t.from);
                        as_u32(s, o, x, id)
                    });
                    which.push(k);
                    all.push(at);
                }
            }
            if !all.is_empty() {
                let (found, _) = s.places(o, &all, self.search_fn, block);
                for (k, place) in which.into_iter().zip(found) {
                    let [to, to_high, left] =
                        [0, 1, 2].map(|w| o.get(OP_COMPOSITE_EXTRACT, s.u32_, &[place, w]));
                    let to = o.get(OP_COMPOSITE_CONSTRUCT, s.v2, &[to, to_high]);
                    let to = o.get(OP_BITCAST, s.u64_, &[to]);
                    let records = o.get(OP_CONVERT_U_TO_PTR, s.records, &[to]);
                    places[k] = Some((records, left));
                }
            }
            let mut checked = Vec::with_capacity(t.checks.len());
            let mut every = 0;
            for c in &t.checks {
                let (records, left) = places[c.pointer].unwrap_or_default();
                let (x, ok) = if c.x == 0 {
                    (s.number(o, 0), s.inside(o, left, None, c.last))
                } else {
                    let id = self.early(ids, o, &mut done, c.x, t.from);
                    let x = as_u32(s, o, c.x, id);
                    (x, s.inside(o, left, Some(x), c.last))
                };
                every = if every == 0 {
                    ok
                } else {
                    o.get(OP_LOGICAL_AND, s.bool_, &[every, ok])
                };
                checked.push((records, x));
            }
            // What a check loaded is not loaded again: another workgroup may have written there since, and the check would be
            // of another pointer than the read
            let loaded = |ins: &[u32]| {
                (ins[0] & 0xffff == OP_LOAD)
                    .then(|| done.get(&ins[2]).copied())
                    .flatten()
            };
            let [straight, looked_up] = [(); 2].map(|()| o.id());
            let behind = if n + 1 == plan.stretches.len() {
                plan.tail
            } else {
                o.id()
            };
            o.put(OP_SELECTION_MERGE, &[behind, 0]);
            o.put(OP_BRANCH_CONDITIONAL, &[every, straight, looked_up]);

            // with every load straight from its pool
            o.put(OP_LABEL, &[straight]);
            let mut copy = BTreeMap::new();
            while i < t.to {
                let ins = m.insn(i);
                let name = |x: u32| copy.get(&x).copied().unwrap_or_else(|| self.name(x));
                let r = result_id(ids, ins);
                let result = if r == 0 { 0 } else { o.id() };
                if let Some(read) = t.reads.get(&i) {
                    let (records, x) = checked[read.check];
                    let from = (records, x, read.address.offset);
                    s.read(o, &self.helpers[&ins[3]], from, ins[1], result);
                } else if let Some(early) = loaded(ins) {
                    o.put(OP_COPY_OBJECT, &[ins[1], result, early]);
                } else {
                    self.put(ids, o, ins, Some(result), name);
                }
                if r != 0 {
                    copy.insert(r, result);
                }
                i += ins.len();
            }
            o.put(OP_BRANCH, &[behind]);

            // as it was
            o.put(OP_LABEL, &[looked_up]);
            i = t.from;
            while i < t.to {
                let ins = m.insn(i);
                let own = |x: u32| {
                    if copy.contains_key(&x) {
                        x
                    } else {
                        self.name(x)
                    }
                };
                if let Some(early) = loaded(ins) {
                    o.put(OP_COPY_OBJECT, &[ins[1], ins[2], early]);
                } else {
                    self.put(ids, o, ins, None, own);
                }
                i += ins.len();
            }
            o.put(OP_BRANCH, &[behind]);
            o.put(OP_LABEL, &[behind]);
            block = behind;
            for (x, _) in left.iter().filter(|l| matches!(l.1, Behind::Phi)) {
                let (ty, id) = (m.word(*x, 1), self.name(*x));
                o.put(OP_PHI, &[ty, id, copy[x], straight, *x, looked_up]);
            }
            for (x, _) in left.iter().filter(|l| matches!(l.1, Behind::Again)) {
                let ins = m.insn(m.def_at[*x as usize]);
                let id = self.name(*x);
                self.put(ids, o, ins, Some(id), |x| self.name(x));
                self.copies.entry(*x).or_default().push(id);
            }
            for (x, id) in copy {
                self.copies.entry(x).or_default().push(id);
            }
        }
        while i < plan.end {
            let ins = m.insn(i);
            self.put(ids, o, ins, None, |x| self.name(x));
            i += ins.len();
        }
    }
}

impl Shared {
    /// Whether the byte `last` of record `x` is among the `left` bytes that follow a pointer in its pool.
    fn inside(&mut self, o: &mut Out, left: u32, x: Option<u32>, last: u64) -> u32 {
        let (u, b) = (self.u32_, self.bool_);
        // `last` is at most MAX_REACH + 15
        let past = self.number(o, last as u32 + 1);
        let last = self.number(o, last as u32);
        let fits = o.get(OP_U_LESS_THAN, b, &[last, left]);
        let Some(x) = x else {
            return fits;
        };
        let n4 = self.number(o, 4);
        let rest = o.get(OP_I_SUB, u, &[left, past]);
        let rest = o.get(OP_SHIFT_RIGHT_LOGICAL, u, &[rest, n4]);
        let ok = o.get(OP_U_LESS_THAN_EQUAL, b, &[x, rest]);
        o.get(OP_LOGICAL_AND, b, &[fits, ok])
    }
}

/// The compute module `words` with the raw global loads of its blocks checked together; `None`: nothing to do, or not of
/// the form, which leaves the module as it is.
pub(crate) fn block_raw_loads(words: &[u32]) -> Option<Blocks> {
    let Scan {
        m,
        mut ids,
        entry,
        fns,
        helpers,
        table,
        table_ptr,
        theirs,
        ..
    } = scan(words, &[MODEL_COMPUTE, MODEL_TASK, MODEL_MESH])?;
    let any = {
        let mut any = crate::words::table::<bool>(m.def_at.len())?;
        any.fill(true);
        any
    };
    let mut o = Out {
        w: Vec::with_capacity(words.len() * 2),
        next: words[3],
    };
    let (added, mut s) = Added::new(&m, table, table_ptr, &mut o)?;
    let search_fn = o.id();
    let mut w = Writer {
        m: &m,
        helpers: &helpers,
        search_fn,
        renamed: BTreeMap::new(),
        copies: BTreeMap::new(),
    };
    let mut done = Blocks {
        words: Vec::new(),
        reads: 0,
        pointers: 0,
        checks: 0,
        stretches: 0,
    };
    for &(start, end) in &fns {
        let id = words[start + 2];
        let mut plans = BTreeMap::new();
        if !helpers.contains_key(&id) {
            plans = blocks(&m, &mut ids, &helpers, &any, &theirs, (start, end))?;
        }
        if plans.is_empty() {
            o.w.extend_from_slice(&words[start..end + m.insn(end).len()]);
            continue;
        }
        function(&mut w, &mut ids, &mut s, &mut o, &mut plans, (start, end))?;
        for p in plans.values() {
            let of: BTreeSet<usize> = (p.stretches.iter())
                .flat_map(|s| s.checks.iter().map(|c| c.pointer))
                .collect();
            done.pointers += of.len();
            done.stretches += p.stretches.len();
            done.reads += p.stretches.iter().map(|s| s.reads.len()).sum::<usize>();
            done.checks += p.stretches.iter().map(|s| s.checks.len()).sum::<usize>();
        }
    }
    if done.reads == 0 {
        return None;
    }
    s.search_function(&mut o, search_fn, added.search_type);
    let mut words = Vec::with_capacity(words.len() + o.w.len() + 512);
    let copies = |x: u32, of: &mut Vec<u32>| of.extend(w.copies.get(&x).into_iter().flatten());
    added.head(&m, &s, (entry, entry), copies, &[], &mut words);
    words.extend_from_slice(&o.w);
    words[3] = o.next;
    done.words = words;
    Some(done)
}

/// The blocks of a function that are worth it, by where they start. `None`: something in it is not understood.
fn blocks(
    m: &ModView<'_>,
    ids: &mut Ids,
    helpers: &BTreeMap<u32, Helper>,
    any: &[bool],
    theirs: &[u32],
    (start, end): (usize, usize),
) -> Option<BTreeMap<usize, Plan>> {
    let (mut found, mut onward) = (BTreeMap::new(), BTreeSet::new());
    let (mut label, mut first, mut head) = (0, 0, false);
    let mut i = start + m.insn(start).len();
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if !ids.read(ins) {
            return None;
        }
        if operands(ids, ins).iter().any(|x| theirs.contains(x)) {
            return None;
        }
        match op {
            OP_LABEL => (label, first, head) = (ins[1], i + ins.len(), false),
            OP_PHI | OP_VARIABLE => first = i + ins.len(),
            OP_LOOP_MERGE => {
                onward.insert(ins[2]);
                head = true;
            }
            OP_SELECTION_MERGE => {}
            _ if is_term(op) => {
                if !head {
                    if let Some(p) = plan(m, ids, helpers, any, (first, i)) {
                        found.insert(first, (label, p));
                    }
                }
            }
            _ => {}
        }
        i += ins.len();
    }
    // (the block a loop goes on in has to stay one that ends in the way back)
    Some(
        (found.into_iter())
            .filter(|(_, (label, _))| !onward.contains(label))
            .map(|(at, (_, p))| (at, p))
            .collect(),
    )
}

/// Writes the function `start..=end` with the stretches of `plans` twice.
fn function(
    w: &mut Writer<'_, '_>,
    ids: &mut Ids,
    s: &mut Shared,
    o: &mut Out,
    plans: &mut BTreeMap<usize, Plan>,
    (start, end): (usize, usize),
) -> Option<()> {
    let m = w.m;
    // The values used behind the stretch that makes them. A check may use more of them than the module does: what is
    // behind a cast or a sum, in a later block too
    let checked: BTreeSet<u32> = plans
        .values()
        .flat_map(|p| p.stretches.iter().map(move |t| (p, t)))
        .flat_map(|(p, t)| t.checks.iter().map(move |c| (p.pointers[c.pointer], c.x)))
        .flat_map(|((lo, hi), x)| [lo, hi, x])
        .collect();
    let mut lefts = BTreeMap::new();
    for (&at, p) in plans.iter() {
        let mut of = Vec::with_capacity(p.stretches.len());
        // (the last one first: what is made again behind it may use a value of one before)
        let mut more = checked.clone();
        for t in p.stretches.iter().rev() {
            let mut used = more.clone();
            let mut i = start + m.insn(start).len();
            while i < end {
                let ins = m.insn(i);
                if !(t.from..t.to).contains(&i) {
                    ids.read(ins);
                    used.extend(operands(ids, ins));
                }
                i += ins.len();
            }
            of.push(left(m, ids, t, used, &mut more)?);
        }
        of.reverse();
        lefts.insert(at, of);
    }
    for (x, _) in lefts.values().flatten().flatten() {
        w.renamed.insert(*x, o.id());
    }
    let mut tails = BTreeMap::new();
    let mut label = 0;
    let mut i = start;
    while i < end {
        let ins = m.insn(i);
        if ins[0] & 0xffff == OP_LABEL {
            label = ins[1];
        }
        i += ins.len();
        if let Some(p) = plans.get_mut(&i) {
            p.tail = o.id();
            tails.insert(label, p.tail);
        }
    }
    i = start;
    while i < end {
        if let Some(p) = plans.get(&i) {
            w.block(ids, s, o, p, &lefts[&i], label);
            i = p.end;
        }
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_LABEL {
            label = ins[1];
        }
        let at = o.w.len();
        w.put(ids, o, ins, None, |x| w.name(x));
        if op == OP_PHI {
            // (an edge from a block with stretches comes from where it now ends)
            for k in (4..ins.len()).step_by(2) {
                if let Some(&tail) = tails.get(&ins[k]) {
                    o.w[at + k] = tail;
                }
            }
        }
        i += ins.len();
    }
    o.w.extend_from_slice(m.insn(end));
    Some(())
}

#[cfg(test)]
pub(super) mod tests;
