// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A module and what [`based_raw_loads`] makes of it write the same outputs: both are run by an interpreter, over random
//! pool tables, with addresses inside, at the edges of and outside the pools.

use super::*;
use std::collections::HashMap;

// ---------- Random worlds ----------

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Any,
    /// Every pool goes on for gigabytes, and nearly all pointers and indices are good ones.
    Large,
    /// Every pointer is a few records before the end of a pool, some of which end just behind a multiple of 4 GiB.
    Edges,
}

/// The game's pools (start, end, delta), sorted and apart from each other, their table, and what every word of memory is.
pub(super) struct World {
    pub(super) seed: u64,
    kind: Kind,
    pools: Vec<(u64, u64, u64)>,
    table: Vec<u32>,
}

const SINK: u64 = 0x7700_0000_0000;

impl World {
    pub(super) fn new(seed: u64, kind: Kind) -> Self {
        let mut r = Rng(mix(seed));
        let (mut pools, mut at) = (Vec::new(), 0x1000 + (r.below(1 << 20) << 12));
        for k in 0..1 + r.below(9) {
            at += [0, 4, 4096, 3 << 20, 5 << 32][r.below(5) as usize];
            let size = match r.below(4) {
                _ if kind == Kind::Large => 1 << 38,
                0 | 1 if kind == Kind::Edges => (1u64 << 32) - at % (1 << 32) + 4 * r.below(40),
                0 => 4 * (1 + r.below(40)),
                1 => 4096 * (1 + r.below(64)),
                2 => 2 << 20 << r.below(3),
                _ => (4 << 20) + 4 * r.below(1 << 20),
            };
            let host = 0x10_0000_0000_0000 + (k << 44) + 4 * r.below(1 << 20);
            pools.push((at, at + size, host.wrapping_sub(at)));
            at += size;
        }
        let mut table = vec![0; 8 * TABLE_ENTRIES as usize];
        for (e, row) in table.chunks_exact_mut(8).enumerate() {
            let (start, end, delta) = match e {
                0 => (0, 0, 0),
                _ => *pools.get(e - 1).unwrap_or(&(!0, !0, 0)),
            };
            let two = |x: u64| [x as u32, (x >> 32) as u32];
            row[..6].copy_from_slice(&[two(start), two(end), two(delta)].concat());
        }
        (table[6], table[7]) = (SINK as u32, (SINK >> 32) as u32);
        // a hint for each 2 MiB that one pool holds; which one a slot has is chance, and some have none
        for (e, &(start, end, _)) in pools.iter().enumerate() {
            let (first, last) = (start.next_multiple_of(2 << 20) >> 21, end >> 21);
            for chunk in (first..last.min(1 << 19)).take(20_000) {
                let slot = 8 * (chunk as usize % TABLE_ENTRIES as usize) + 6;
                if slot != 6 && r.below(4) != 0 {
                    table[slot] = (chunk as u32) << 13 | (e as u32 + 1);
                }
            }
            // the second hint of the chunks it holds a part of: right, wrong or none
            for chunk in [start >> 21, end >> 21] {
                let slot = 8 * (chunk as usize % TABLE_ENTRIES as usize) + 7;
                if slot != 7 {
                    let hint = (chunk as u32) << 13 | (e as u32 + 1);
                    table[slot] = [hint, hint, r.next() as u32, 0][r.below(4) as usize];
                }
            }
        }
        World {
            seed,
            kind,
            pools,
            table,
        }
    }

    /// An address a game may give a shader: mostly one in a pool.
    fn pointer(&self, r: &mut Rng) -> u64 {
        let (start, end, _) = self.pools[r.below(self.pools.len() as u64) as usize];
        let reach = [128, 4096][r.below(2) as usize];
        let near = 4 * r.below(1 + (end - start).min(reach) / 4);
        if self.kind == Kind::Edges {
            return end - (4 * r.below(40)).min(end - start);
        }
        match r.below(if self.kind == Kind::Large { 100 } else { 16 }) {
            0 => 0,
            1 => end.wrapping_add(near),
            2 => start.wrapping_sub(near),
            3 => u64::MAX - (1 << 40), // (a run that wraps around passes the run helper's own check)
            4 | 5 => end - near,
            _ => start + near,
        }
    }

    /// A number as shaders have them: small, or as a float.
    fn number(&self, r: &mut Rng) -> u32 {
        let less = match self.kind {
            Kind::Any => 0,
            Kind::Large => r.below(8),
            Kind::Edges => return r.below(5) as u32,
        };
        match r.below(8).saturating_sub(less) {
            0..=3 => r.below(40) as u32,
            4 | 5 => (r.below(64) as f32 / 8.0).to_bits(),
            6 => 1.0f32.to_bits(),
            _ => r.next() as u32,
        }
    }

    /// The word at `at` of the game's memory as the device sees it (any other one for an address that is no multiple of 4).
    fn memory(&self, at: u64) -> u32 {
        // (the helpers read 16 bytes when the first is in the pool)
        let pool = self.pools.iter().any(|&(start, end, delta)| {
            (start.wrapping_add(delta)..end.wrapping_add(delta) + 15).contains(&at)
        });
        assert!(
            pool || (SINK..SINK + 8192).contains(&at),
            "read at {at:#x}, in no pool"
        );
        self.number(&mut Rng(mix(self.seed ^ at)))
    }

    /// Word `at` of the buffer `var`: numbers and pointers, two words each.
    fn uniform(&self, var: u32, at: u64) -> u32 {
        let mut r = Rng(mix(self.seed ^ (u64::from(var) << 40) ^ (at / 8)));
        let numbers = match self.kind {
            Kind::Any => 4,
            _ => 16,
        };
        let both = if r.below(numbers) == 0 {
            u64::from(self.number(&mut r)) << 32 | u64::from(self.number(&mut r))
        } else {
            self.pointer(&mut r)
        };
        (both >> (8 * (at % 8))) as u32
    }
}

// ---------- The interpreter ----------

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Scalar(u64),
    Parts(Vec<Value>),
    /// Into a buffer (`var`) or the device's memory (0): the byte, and the type there.
    Byte {
        var: u32,
        at: u64,
        ty: u32,
    },
    /// Into any other variable.
    Path {
        var: u32,
        path: Vec<usize>,
    },
}
use Value::*;

impl Value {
    fn int(&self) -> u64 {
        match self {
            Scalar(x) => *x,
            v => panic!("{v:?} is no scalar"),
        }
    }
    fn parts(&self) -> &[Value] {
        match self {
            Parts(v) => v,
            v => panic!("{v:?} has no parts"),
        }
    }
    fn at(&mut self, path: &[usize]) -> &mut Value {
        path.iter().fold(self, |v, &k| match v {
            Parts(v) => {
                // (an index from memory may be any)
                let n = v.len();
                &mut v[k % n]
            }
            v => panic!("{v:?} has no part {k}"),
        })
    }
}

/// What an invocation does that others can see, or that waits for them: the operation and what it was given.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Effect(u32, Vec<Value>);

/// A run that takes longer is not looked at to its end.
const STEPS: usize = 200_000;

pub(super) struct Machine<'a> {
    w: &'a [u32],
    def: HashMap<u32, usize>,
    stride: HashMap<u32, u64>,
    offset: HashMap<(u32, u32), u64>,
    world: &'a World,
    table: u32,
    values: HashMap<u32, Value>,
    variables: HashMap<u32, Value>,
    /// What the variables of the module are called whatever their ids are: buffers by their binding, others by their number
    /// among those of their class.
    names: HashMap<u32, u32>,
    /// What was written to buffers and memory, by the word.
    written: HashMap<(u32, u64), u32>,
    pub(super) effects: Vec<Effect>,
    ids: Ids,
    /// The invocation's number in its subgroup.
    lane: u64,
    steps: usize,
    /// How often each function ran.
    pub(super) calls: BTreeMap<u32, usize>,
}

impl<'a> Machine<'a> {
    /// Runs the entry point of the module; `table`: the variable with the pools.
    pub(super) fn run(w: &'a [u32], world: &'a World, table: u32, inputs: u64) -> Self {
        let mut m = Machine {
            w,
            def: HashMap::new(),
            stride: HashMap::new(),
            offset: HashMap::new(),
            world,
            table,
            values: HashMap::new(),
            variables: HashMap::new(),
            names: HashMap::new(),
            written: HashMap::new(),
            effects: Vec::new(),
            ids: Ids::default(),
            lane: 0,
            steps: 0,
            calls: BTreeMap::new(),
        };
        let (mut builtin, mut count) = (HashMap::new(), HashMap::new());
        let mut ids = Ids::default();
        let (mut i, mut entry, mut code) = (5, 0, false);
        let mut r = Rng(mix(inputs));
        while i < w.len() {
            let ins = &w[i..i + (w[i] >> 16) as usize];
            let id = result_id(&mut ids, ins);
            if id != 0 {
                assert!(m.def.insert(id, i).is_none(), "%{id} twice");
            }
            let op = ins[0] & 0xffff;
            code |= op == OP_FUNCTION;
            match op {
                OP_ENTRY_POINT => entry = ins[2],
                OP_EXECUTION_MODE if ins[2] == EM_LOCAL_SIZE => {
                    m.lane = r.below(ins[3..6].iter().product::<u32>().clamp(1, 64).into());
                }
                OP_DECORATE if ins[2] == DEC_ARRAY_STRIDE => {
                    m.stride.insert(ins[1], ins[3].into());
                }
                OP_DECORATE if ins[2] == DEC_BUILTIN => {
                    builtin.insert(ins[1], ins[3]);
                }
                OP_DECORATE if ins[2] == DEC_BINDING => {
                    *m.names.entry(ins[1]).or_default() |= 1 << 31 | ins[3];
                }
                OP_DECORATE if ins[2] == DEC_DESCRIPTOR_SET => {
                    *m.names.entry(ins[1]).or_default() |= 1 << 31 | ins[3] << 16;
                }
                OP_MEMBER_DECORATE if ins[3] == DEC_OFFSET => {
                    m.offset.insert((ins[1], ins[2]), ins[4].into());
                }
                OP_VARIABLE if !code => {
                    let of = m.ins(ins[1])[3];
                    let n = count.entry(ins[3]).or_insert(ins[3] << 16);
                    *n += 1;
                    let name = *m.names.entry(id).or_insert(*n);
                    match ins[3] {
                        SC_INPUT => {
                            let lane = m.lane;
                            let v = m.filled(of, &mut || match builtin.get(&id) {
                                Some(&36) => 64,
                                Some(&(29 | 41)) => lane,
                                Some(4416..=4420) => 1 << (lane % 32),
                                Some(_) => r.below(8),
                                None => world.number(&mut r).into(),
                            });
                            m.variables.insert(id, v);
                        }
                        // (what other invocations left there)
                        SC_WORKGROUP => {
                            let mut r = Rng(mix(world.seed ^ u64::from(name)));
                            let v = m.filled(of, &mut || world.number(&mut r).into());
                            m.variables.insert(id, v);
                        }
                        SC_OUTPUT | SC_PRIVATE => {
                            let v = match ins.get(4) {
                                Some(v) => m.values[v].clone(),
                                None => m.filled(of, &mut || 0xdead),
                            };
                            m.variables.insert(id, v);
                        }
                        _ => {}
                    }
                }
                _ if !code && (OP_CONSTANT_TRUE..=OP_SPEC_CONSTANT_OP).contains(&op) || op == 1 => {
                    let v = match op {
                        OP_CONSTANT_TRUE | 48 => Scalar(1),
                        OP_CONSTANT | 50 => Scalar(
                            ins[3..]
                                .iter()
                                .rev()
                                .fold(0, |x, &w| x << 32 | u64::from(w)),
                        ),
                        OP_CONSTANT_COMPOSITE | 51 => {
                            Parts(ins[3..].iter().map(|c| m.values[c].clone()).collect())
                        }
                        _ => m.filled(ins[1], &mut || 0),
                    };
                    m.values.insert(id, v);
                }
                _ => {}
            }
            i += ins.len();
        }
        m.call(entry, &[]);
        m
    }

    /// Whether the run was given up.
    pub(super) fn is_cut(&self) -> bool {
        self.steps >= STEPS
    }

    fn ins(&self, id: u32) -> &'a [u32] {
        let at = self.def[&id];
        &self.w[at..at + (self.w[at] >> 16) as usize]
    }

    /// A value of type `ty` with `next` for each scalar.
    fn filled(&self, ty: u32, next: &mut impl FnMut() -> u64) -> Value {
        let t = self.ins(ty);
        let n = match t[0] & 0xffff {
            OP_TYPE_BOOL => return Scalar(next() & 1),
            OP_TYPE_VECTOR => t[3],
            OP_TYPE_ARRAY => self.values[&t[3]].int() as u32,
            OP_TYPE_STRUCT => {
                return Parts(t[2..].iter().map(|&t| self.filled(t, next)).collect());
            }
            _ => return Scalar(next()),
        };
        Parts((0..n).map(|_| self.filled(t[2], next)).collect())
    }

    /// The value of type `ty` at byte `at` of a buffer.
    fn read(&self, var: u32, at: u64, ty: u32) -> Value {
        let t = self.ins(ty);
        match t[0] & 0xffff {
            OP_TYPE_INT | 22 => {
                let word = |at: u64| {
                    u64::from(match var {
                        _ if self.written.contains_key(&(var, at)) => self.written[&(var, at)],
                        0 => self.world.memory(at),
                        // (past the end of a buffer: 0)
                        v if v == self.table => {
                            self.world.table.get(at as usize / 4).copied().unwrap_or(0)
                        }
                        v => self.world.uniform(self.names[&v], at),
                    })
                };
                Scalar(match t[2] {
                    64 => word(at) | word(at + 4) << 32,
                    32 => word(at),
                    bits => word(at & !3) >> (8 * (at & 3)) & ((1 << bits) - 1),
                })
            }
            OP_TYPE_VECTOR => Parts(
                (0..t[3])
                    .map(|k| self.read(var, at + 4 * u64::from(k), t[2]))
                    .collect(),
            ),
            OP_TYPE_ARRAY => {
                let n = self.values[&t[3]].int();
                let stride = self.stride[&ty];
                Parts(
                    (0..n)
                        .map(|k| self.read(var, at + stride * k, t[2]))
                        .collect(),
                )
            }
            OP_TYPE_STRUCT => Parts(
                (0u32..)
                    .zip(&t[2..])
                    .map(|(k, &t)| self.read(var, at + self.offset[&(ty, k)], t))
                    .collect(),
            ),
            op => panic!("loads a type {op}"),
        }
    }

    /// Writes `v`, words, to byte `at` of a buffer.
    fn write(&mut self, var: u32, at: u64, v: &Value) {
        match v {
            Parts(v) => (0..)
                .zip(v)
                .for_each(|(k, v)| self.write(var, at + 4 * k, v)),
            v => {
                self.written.insert((var, at), v.int() as u32);
            }
        }
    }

    /// Notes that the invocation did `op` with `what`.
    fn effect(&mut self, op: u32, what: Vec<Value>) {
        self.effects.push(Effect(op, what));
    }

    /// `p` with the variable's name for its id.
    fn named(&self, p: Value) -> Value {
        let name = |v: u32| self.names.get(&v).copied().unwrap_or(v);
        match p {
            Byte { var, at, ty: _ } if var != 0 => Byte {
                var: name(var),
                at,
                ty: 0,
            },
            Path { var, path } => Path {
                var: name(var),
                path,
            },
            Byte { var, at, .. } => Byte { var, at, ty: 0 },
            p => p,
        }
    }

    /// The values `ins` is given, in their order.
    fn given(&mut self, ins: &[u32]) -> Vec<Value> {
        let mut ids = std::mem::take(&mut self.ids);
        assert!(ids.read(ins), "operation {}", ins[0] & 0xffff);
        let v = (ids.positions.iter().map(|&k| k as usize))
            .filter(|&k| k != ids.ty && k != ids.result)
            .map(|k| self.named(self.pointer(ins[k])))
            .collect();
        self.ids = ids;
        v
    }

    fn load(&mut self, p: Value) -> Value {
        match p {
            Byte { var, at, ty } if !matches!(self.ins(ty)[0] & 0xffff, 25..=27) => {
                self.read(var, at, ty)
            }
            Byte { var, at, .. } => Scalar(u64::from(self.names[&var]) << 32 | at >> 32), // (an image)
            Path { var, path } => self.variables.get_mut(&var).unwrap().at(&path).clone(),
            p => panic!("a load of {p:?}"),
        }
    }

    fn store(&mut self, p: Value, v: Value) {
        match p {
            Path { var, path } => *self.variables.get_mut(&var).unwrap().at(&path) = v,
            Byte { var, at, .. } => self.write(var, at, &v),
            p => panic!("a store to {p:?}"),
        }
    }

    /// Whether others see what is written through `p`.
    fn is_shared(&self, p: &Value) -> bool {
        match p {
            Path { var, .. } => self.ins(*var)[3] == SC_WORKGROUP,
            _ => true,
        }
    }

    fn chain(&self, base: Value, indices: &[u32]) -> Value {
        let mut p = base;
        for i in indices {
            let k = self.values[i].int() as u32;
            match &mut p {
                Path { path, .. } => path.push(k as usize),
                Byte { at, ty, .. } => {
                    let t = self.ins(*ty);
                    let (step, part) = match t[0] & 0xffff {
                        OP_TYPE_STRUCT => (self.offset[&(*ty, k)], t[2 + k as usize]),
                        OP_TYPE_VECTOR => (4 * u64::from(k), t[2]),
                        // (an array of descriptors has no stride)
                        _ => {
                            let stride = self.stride.get(ty).copied().unwrap_or(1 << 32);
                            ((k as i32 as u64).wrapping_mul(stride), t[2])
                        }
                    };
                    (*at, *ty) = (at.wrapping_add(step), part);
                }
                p => panic!("a chain into {p:?}"),
            }
        }
        p
    }

    fn call(&mut self, f: u32, args: &[Value]) -> Value {
        *self.calls.entry(f).or_default() += 1;
        let (mut i, mut arg, mut block) = (self.def[&f], 0, 0);
        while !self.is_cut() {
            self.steps += 1;
            let ins = &self.w[i..i + (self.w[i] >> 16) as usize];
            i += ins.len();
            let v = |k: usize| &self.values[&ins[k]];
            let jump = match ins[0] & 0xffff {
                OP_FUNCTION | OP_SELECTION_MERGE | OP_LOOP_MERGE | 8 => continue,
                OP_FUNCTION_PARAMETER => {
                    self.values.insert(ins[2], args[arg].clone());
                    arg += 1;
                    continue;
                }
                OP_LABEL => {
                    let from = std::mem::replace(&mut block, ins[1]);
                    // (all phis of a block take their values at once)
                    let mut news = Vec::new();
                    while self.w[i] & 0xffff == OP_PHI {
                        let phi = &self.w[i..i + (self.w[i] >> 16) as usize];
                        let edge = phi[3..].chunks_exact(2).find(|e| e[1] == from);
                        news.push((phi[2], self.values[&edge.expect("an edge")[0]].clone()));
                        i += phi.len();
                    }
                    self.values.extend(news);
                    continue;
                }
                OP_BRANCH => ins[1],
                OP_BRANCH_CONDITIONAL => ins[if v(1).int() != 0 { 2 } else { 3 }],
                OP_SWITCH => {
                    let case = ins[3..]
                        .chunks_exact(2)
                        .find(|c| u64::from(c[0]) == v(1).int());
                    case.map_or(ins[2], |c| c[1])
                }
                OP_RETURN => return Scalar(0),
                OP_RETURN_VALUE => return v(1).clone(),
                OP_STORE => {
                    let (p, v) = (self.pointer(ins[1]), v(2).clone());
                    if self.is_shared(&p) {
                        self.effect(OP_STORE, vec![self.named(p.clone()), v.clone()]);
                    }
                    self.store(p, v);
                    continue;
                }
                op @ (OP_CONTROL_BARRIER | OP_MEMORY_BARRIER | OP_IMAGE_WRITE) => {
                    let given = self.given(ins);
                    self.effect(op, given);
                    continue;
                }
                OP_NO_LINE => continue,
                op => {
                    let r = self.result(op, ins);
                    self.values.insert(ins[2], r);
                    continue;
                }
            };
            i = self.def[&jump];
        }
        Scalar(0)
    }

    fn result(&mut self, op: u32, ins: &[u32]) -> Value {
        let v = |k: usize| &self.values[&ins[k]];
        match op {
            OP_VARIABLE => {
                let of = self.ins(ins[1])[3];
                let first = match ins.get(4) {
                    Some(v) => self.values[v].clone(),
                    None => self.filled(of, &mut || 0xbeef),
                };
                self.variables.insert(ins[2], first);
                Path {
                    var: ins[2],
                    path: Vec::new(),
                }
            }
            OP_FUNCTION_CALL => {
                let args: Vec<Value> = ins[4..].iter().map(|a| self.values[a].clone()).collect();
                self.call(ins[3], &args)
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN => {
                self.chain(self.pointer(ins[3]), &ins[4..])
            }
            OP_CONVERT_U_TO_PTR => Byte {
                var: 0,
                at: v(3).int(),
                ty: self.ins(ins[1])[3],
            },
            OP_LOAD => {
                let p = self.pointer(ins[3]);
                self.load(p)
            }
            // an atomic
            227 | 229 | 230 | 234..=242 => {
                let given = self.given(ins);
                self.effect(op, given);
                let p = self.pointer(ins[3]);
                let old = self.load(p.clone());
                if op != 227 {
                    let y = self.values[&ins[if op == 230 { 7 } else { 6 }]].int() as u32;
                    let x = old.int() as u32;
                    let new = match op {
                        229 => y,
                        230 if u64::from(x) == self.values[&ins[8]].int() => y,
                        230 => x,
                        234 => x.wrapping_add(y),
                        235 => x.wrapping_sub(y),
                        236 => (x as i32).min(y as i32) as u32,
                        237 => x.min(y),
                        238 => (x as i32).max(y as i32) as u32,
                        239 => x.max(y),
                        240 => x & y,
                        241 => x | y,
                        _ => x ^ y,
                    };
                    self.store(p, Scalar(new.into()));
                }
                old
            }
            // between the invocations of a subgroup, of which this is the only one
            333..=366 => {
                let given = self.given(ins);
                self.effect(op, given);
                let v = |k: usize| self.values[&ins[k]].clone();
                match op {
                    333 | 336 => Scalar(1),
                    339 => {
                        let own = v(4).int() << (self.lane % 32);
                        let word = |k: u64| if k == self.lane / 32 { own } else { 0 };
                        Parts((0..4).map(|k| Scalar(word(k))).collect())
                    }
                    334 | 335 | 337 | 338 | 345..=348 => v(4),
                    349..=364 => v(5),
                    op => panic!("operation {op}"),
                }
            }
            OP_UNDEF => self.filled(ins[1], &mut || 0),
            OP_COMPOSITE_CONSTRUCT => {
                let vector = self.ins(ins[1])[0] & 0xffff == OP_TYPE_VECTOR;
                Parts(
                    (ins[3..].iter().map(|x| self.values[x].clone()))
                        .flat_map(|x| match x {
                            Parts(p) if vector => p,
                            x => vec![x],
                        })
                        .collect(),
                )
            }
            OP_COMPOSITE_EXTRACT => {
                (ins[4..].iter()).fold(v(3).clone(), |v, &k| v.parts()[k as usize].clone())
            }
            82 => {
                let path: Vec<usize> = ins[5..].iter().map(|&k| k as usize).collect();
                let mut to = v(4).clone();
                *to.at(&path) = v(3).clone();
                to
            }
            78 => {
                let mut to = v(3).clone();
                let n = to.parts().len();
                *to.at(&[v(5).int() as usize % n]) = v(4).clone();
                to
            }
            79 => {
                let all = [v(3).parts(), v(4).parts()].concat();
                Parts(ins[5..].iter().map(|&k| all[k as usize].clone()).collect())
            }
            OP_BITCAST | OP_COPY_OBJECT => match (v(3), &self.ins(ins[1])[..3]) {
                (Parts(p), [t, _, 64]) if t & 0xffff == OP_TYPE_INT => {
                    Scalar(p[0].int() | p[1].int() << 32)
                }
                (Scalar(x), [t, _, 2]) if t & 0xffff == OP_TYPE_VECTOR => {
                    Parts(vec![Scalar(x & 0xffff_ffff), Scalar(x >> 32)])
                }
                (v, _) => v.clone(),
            },
            OP_SELECT => match v(3) {
                Parts(c) => Parts(
                    (c.iter().zip(v(4).parts().iter().zip(v(5).parts())))
                        .map(|(c, (a, b))| if c.int() != 0 { a } else { b }.clone())
                        .collect(),
                ),
                c => v(if c.int() != 0 { 4 } else { 5 }).clone(),
            },
            OP_S_MUL_EXTENDED => {
                let r = i64::from(v(3).int() as i32) * i64::from(v(4).int() as i32);
                Parts(vec![Scalar(r as u64 & 0xffff_ffff), Scalar(r as u64 >> 32)])
            }
            149 | 150 if matches!(v(3), Scalar(_)) => {
                let (x, y) = (v(3).int() as u32, v(4).int() as u32);
                let (r, c) = match op {
                    150 => x.overflowing_sub(y),
                    _ => x.overflowing_add(y),
                };
                Parts(vec![Scalar(r.into()), Scalar(c.into())])
            }
            148 => {
                let dot = |s, (a, b): (&Value, &Value)| {
                    s + f32::from_bits(a.int() as u32) * f32::from_bits(b.int() as u32)
                };
                let of = v(3).parts().iter().zip(v(4).parts());
                Scalar(float(of.fold(0.0, dot)).into())
            }
            OP_ANY => Scalar(v(3).parts().iter().any(|v| v.int() != 0).into()),
            155 => Scalar(v(3).parts().iter().all(|v| v.int() != 0).into()),
            OP_U_MUL_EXTENDED => {
                let r = v(3).int() * v(4).int();
                Parts(vec![Scalar(r & 0xffff_ffff), Scalar(r >> 32)])
            }
            // an image: any numbers that hang on what was asked, and on what was done before
            OP_SAMPLED_IMAGE | OP_IMAGE_SAMPLE_EXPLICIT_LOD..=OP_IMAGE_QUERY_SIZE => {
                let given = format!("{op} {:?} {}", self.given(ins), self.effects.len());
                let seed = (given.bytes()).fold(self.world.seed, |s, b| mix(s ^ u64::from(b)));
                let mut r = Rng(seed);
                self.filled(ins[1], &mut || {
                    (r.below(256) as f32 / 32.0).to_bits().into()
                })
            }
            OP_VECTOR_EXTRACT_DYNAMIC => {
                let v3 = v(3).parts();
                v3[v(4).int() as usize % v3.len()].clone()
            }
            OP_EXT_INST => self.each(ins, 5, |a| glsl(ins[4], a)),
            _ => self.each(ins, 3, |a| scalar(op, a)),
        }
    }

    fn pointer(&self, id: u32) -> Value {
        if let Some(p) = self.values.get(&id) {
            return p.clone();
        }
        let ins = self.ins(id);
        assert_eq!(ins[0] & 0xffff, OP_VARIABLE);
        if self.variables.contains_key(&id) {
            return Path {
                var: id,
                path: Vec::new(),
            };
        }
        Byte {
            var: id,
            at: 0,
            ty: self.ins(ins[1])[3],
        }
    }

    /// `f` of the operands from `first` on, a component at a time.
    fn each(&self, ins: &[u32], first: usize, f: impl Fn(&[u32]) -> u32) -> Value {
        let args: Vec<&Value> = ins[first..].iter().map(|x| &self.values[x]).collect();
        let at = |k: Option<usize>| {
            let a: Vec<u32> = (args.iter())
                .map(|v| match (v, k) {
                    (Parts(v), Some(k)) => v[k].int() as u32,
                    (v, _) => v.int() as u32,
                })
                .collect();
            Scalar(f(&a).into())
        };
        match args[0] {
            Parts(v) => Parts((0..v.len()).map(|k| at(Some(k))).collect()),
            _ => at(None),
        }
    }
}

fn float(x: f32) -> u32 {
    if x.is_nan() { 0x7fc0_0000 } else { x.to_bits() }
}

fn scalar(op: u32, a: &[u32]) -> u32 {
    let f = |k: usize| f32::from_bits(a[k]);
    let mask = |n: u32| ((1u64 << n.min(32)) - 1) as u32;
    let (x, y) = (a[0], a.get(1).copied().unwrap_or(0));
    match op {
        109 => f(0) as u32,
        110 => f(0) as i32 as u32,
        111 => float(x as i32 as f32),
        112 => float(x as f32),
        OP_IADD => x.wrapping_add(y),
        OP_I_SUB => x.wrapping_sub(y),
        OP_I_MUL => x.wrapping_mul(y),
        // (a 16 bit float and back)
        120 => float((f(0) * 16.0).round_ties_even() / 16.0),
        126 => x.wrapping_neg(),
        127 => float(-f(0)),
        129 => float(f(0) + f(1)),
        131 => float(f(0) - f(1)),
        133 => float(f(0) * f(1)),
        134 => x.checked_div(y).unwrap_or(0),
        135 => (x as i32).checked_div(y as i32).unwrap_or(0) as u32,
        136 => float(f(0) / f(1)),
        137 => x.checked_rem(y).unwrap_or(0),
        156 => f(0).is_nan().into(),
        OP_LOGICAL_OR | OP_BITWISE_OR => x | y,
        OP_LOGICAL_AND | OP_BITWISE_AND => x & y,
        198 => x ^ y,
        200 => !x,
        OP_LOGICAL_NOT => u32::from(x == 0),
        OP_I_EQUAL => (x == y).into(),
        OP_I_NOT_EQUAL => (x != y).into(),
        OP_U_GREATER_THAN => (x > y).into(),
        OP_U_LESS_THAN => (x < y).into(),
        OP_U_LESS_THAN_EQUAL => (x <= y).into(),
        165 => (x != y).into(),
        164 => (x == y).into(),
        174 => (x >= y).into(),
        177 => ((x as i32) < y as i32).into(),
        188 => (f(0) <= f(1)).into(),
        204 => x.reverse_bits(),
        205 => x.count_ones(),
        201 => {
            let mask = mask(a[3]).wrapping_shl(a[2]);
            (x & !mask) | (y.wrapping_shl(a[2]) & mask)
        }
        173 => (x as i32 > y as i32).into(),
        175 => (x as i32 >= y as i32).into(),
        179 => (x as i32 <= y as i32).into(),
        180 => (f(0) == f(1)).into(),
        182 => (f(0) < f(1) || f(0) > f(1)).into(),
        184 => (f(0) < f(1)).into(),
        186 => (f(0) > f(1)).into(),
        190 => (f(0) >= f(1)).into(),
        OP_SHIFT_LEFT_LOGICAL => x.wrapping_shl(y),
        OP_SHIFT_RIGHT_LOGICAL => x.wrapping_shr(y),
        195 => (x as i32).wrapping_shr(y) as u32,
        202 => {
            let up = 32 - a[2].clamp(1, 32);
            (x.wrapping_shr(y).wrapping_shl(up) as i32 >> up) as u32
        }
        203 => x.wrapping_shr(y) & mask(a[2]),
        op => panic!("operation {op}"),
    }
}

fn glsl(op: u32, a: &[u32]) -> u32 {
    let f = |k: usize| f32::from_bits(a[k]);
    float(match op {
        2 => f(0).round_ties_even(),
        3 => f(0).trunc(),
        4 => f(0).abs(),
        8 => f(0).floor(),
        9 => f(0).ceil(),
        13 => f(0).sin(),
        14 => f(0).cos(),
        29 => f(0).exp2(),
        30 => f(0).log2(),
        31 => f(0).sqrt(),
        32 => 1.0 / f(0).sqrt(),
        5 => return (a[0] as i32).wrapping_abs() as u32,
        10 => f(0) - f(0).floor(),
        26 => f(0).powf(f(1)),
        37 => f(0).min(f(1)),
        40 => f(0).max(f(1)),
        43 => f(0).max(f(1)).min(f(2)),
        44 => return a[0].max(a[1]).min(a[2]),
        45 => return (a[0] as i32).max(a[1] as i32).min(a[2] as i32) as u32,
        73 => return if a[0] == 0 { !0 } else { a[0].trailing_zeros() },
        74 => {
            let x = if (a[0] as i32) < 0 { !a[0] } else { a[0] };
            return 31u32.wrapping_sub(x.leading_zeros());
        }
        75 => return 31u32.wrapping_sub(a[0].leading_zeros()),
        38 => return a[0].min(a[1]),
        39 => return (a[0] as i32).min(a[1] as i32) as u32,
        41 => return a[0].max(a[1]),
        42 => return (a[0] as i32).max(a[1] as i32) as u32,
        50 => f(0).mul_add(f(1), f(2)),
        79 => f(0).min(f(1)),
        80 => f(0).max(f(1)),
        81 => f(0).max(f(1)).min(f(2)),
        op => panic!("GLSL.std.450 {op}"),
    })
}

/// What became of one draw's vertex in the new module.
#[derive(PartialEq)]
enum Took {
    /// All reads were in the pointers' pools.
    Reads,
    /// One was not: the old `main` ran.
    Both,
}

/// Runs `old` and `new`, which must write the same.
fn same(old: &[u32], new: &[u32], world: &World, table: u32, inputs: u64) -> Took {
    let (a, b) = (
        Machine::run(old, world, table, inputs),
        Machine::run(new, world, table, inputs),
    );
    assert!(!a.is_cut() && !b.is_cut(), "no end");
    for (&id, v) in &a.variables {
        if a.w[a.def[&id] + 3] == SC_OUTPUT {
            assert_eq!(
                v, &b.variables[&id],
                "output %{id}, world {:#x}",
                world.seed
            );
        }
    }
    let main = a.w[(5..).find(|&i| a.w[i] & 0xffff == OP_ENTRY_POINT).unwrap() + 2];
    if b.calls.contains_key(&main) {
        Took::Both
    } else {
        Took::Reads
    }
}

// ---------- A module as text ----------

/// The words of `text`, a line an instruction (`x = IAdd uint a b`): `#5` is an unsigned constant, `$5` a signed one, `5` a
/// literal, anything else a name.
fn assemble(text: &str) -> Vec<u32> {
    const OPS: [(&str, u32); 52] = [
        ("Extension", 10),
        ("Capability", 17),
        ("MemoryModel", 14),
        ("EntryPoint", OP_ENTRY_POINT),
        ("ExecutionMode", OP_EXECUTION_MODE),
        ("TypeVoid", OP_TYPE_VOID),
        ("TypeBool", OP_TYPE_BOOL),
        ("TypeInt", OP_TYPE_INT),
        ("TypeFloat", 22),
        ("TypeVector", OP_TYPE_VECTOR),
        ("TypeArray", OP_TYPE_ARRAY),
        ("TypeRuntimeArray", OP_TYPE_RUNTIME_ARRAY),
        ("TypeStruct", OP_TYPE_STRUCT),
        ("TypePointer", OP_TYPE_POINTER),
        ("TypeFunction", OP_TYPE_FUNCTION),
        ("ConstantFalse", OP_CONSTANT_FALSE),
        ("ConstantNull", OP_CONSTANT_NULL),
        ("Function", OP_FUNCTION),
        ("FunctionParameter", OP_FUNCTION_PARAMETER),
        ("FunctionEnd", OP_FUNCTION_END),
        ("FunctionCall", OP_FUNCTION_CALL),
        ("Variable", OP_VARIABLE),
        ("Load", OP_LOAD),
        ("Store", OP_STORE),
        ("AccessChain", OP_ACCESS_CHAIN),
        ("Decorate", OP_DECORATE),
        ("MemberDecorate", OP_MEMBER_DECORATE),
        ("VectorInsertDynamic", 78),
        ("CompositeConstruct", OP_COMPOSITE_CONSTRUCT),
        ("CompositeExtract", OP_COMPOSITE_EXTRACT),
        ("ConvertUToPtr", OP_CONVERT_U_TO_PTR),
        ("Bitcast", OP_BITCAST),
        ("IAdd", OP_IADD),
        ("FMul", 133),
        ("IMul", OP_I_MUL),
        ("UMulExtended", OP_U_MUL_EXTENDED),
        ("LogicalOr", OP_LOGICAL_OR),
        ("LogicalAnd", OP_LOGICAL_AND),
        ("LogicalNot", OP_LOGICAL_NOT),
        ("Select", OP_SELECT),
        ("IEqual", OP_I_EQUAL),
        ("INotEqual", OP_I_NOT_EQUAL),
        ("ULessThan", OP_U_LESS_THAN),
        ("ULessThanEqual", OP_U_LESS_THAN_EQUAL),
        ("ShiftRightLogical", OP_SHIFT_RIGHT_LOGICAL),
        ("ShiftLeftLogical", OP_SHIFT_LEFT_LOGICAL),
        ("BitwiseOr", OP_BITWISE_OR),
        ("BitwiseAnd", OP_BITWISE_AND),
        ("Phi", OP_PHI),
        ("LoopMerge", OP_LOOP_MERGE),
        ("ControlBarrier", OP_CONTROL_BARRIER),
        ("AtomicIAdd", 234),
    ];
    const FLOW: [(&str, u32); 6] = [
        ("SelectionMerge", OP_SELECTION_MERGE),
        ("Label", OP_LABEL),
        ("Branch", OP_BRANCH),
        ("BranchConditional", OP_BRANCH_CONDITIONAL),
        ("Return", OP_RETURN),
        ("ReturnValue", OP_RETURN_VALUE),
    ];
    let mut names = HashMap::new();
    let mut constants = BTreeMap::new();
    let mut name = |t: &str| {
        let next = names.len() as u32 + 1;
        *names.entry(t.to_owned()).or_insert(next)
    };
    let (mut w, mut at) = (Vec::new(), 0);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (result, rest) = match line.split_once(" = ") {
            Some((r, rest)) => (Some(name(r)), rest),
            None => (None, line),
        };
        let mut words = rest.split_whitespace();
        let op = words.next().unwrap();
        let code = (OPS.iter().chain(&FLOW).find(|o| o.0 == op)).unwrap_or_else(|| panic!("{op}"));
        let mut a: Vec<u32> = words
            .map(|t| {
                if let Ok(n) = t.parse() {
                    return n;
                }
                let id = name(t);
                if let Some(n) = t.strip_prefix(['#', '$']) {
                    constants.insert(id, (t.starts_with('$'), n.parse::<u32>().unwrap()));
                }
                id
            })
            .collect();
        if let Some(r) = result {
            let types = op.starts_with("Type") || op == "Label";
            a.insert(usize::from(!types), r);
        }
        if op == "TypeRuntimeArray" && at == 0 {
            at = w.len();
        }
        w.push(hdr(a.len() + 1, code.1));
        w.extend(a);
    }
    let types = [name("uint"), name("int")];
    // the constants stand behind the first types
    let declared: Vec<u32> = (constants.iter())
        .flat_map(|(&id, &(signed, n))| [hdr(4, OP_CONSTANT), types[usize::from(signed)], id, n])
        .collect();
    w.splice(at..at, declared);
    let bound = names.len() as u32 + 1;
    [vec![SPV_MAGIC, 0x0001_0300, 0, bound, 0], w].concat()
}

/// Word `k` of entry `row` of the table as `x`.
fn table_word(x: &str, row: &str, k: u32) -> String {
    format!(
        "{x}_a = IMul int {row} $8\n{x}_b = IAdd int {x}_a ${k}\n{x}_p = AccessChain uniform_uint table $0 {x}_b
         {x} = Load uint {x}_p\n"
    )
}

/// `x`: whether `lo`, `hi` is in entry `row`; `from`, `to`: check its start, its end.
fn in_row(x: &str, row: &str, lo: &str, hi: &str, from: bool, to: bool) -> String {
    let mut t = String::new();
    if from {
        t += &table_word(&format!("{x}_s0"), row, 0);
        t += &table_word(&format!("{x}_s1"), row, 1);
        t += &format!(
            "{x}_1 = ULessThan bool {x}_s1 {hi}\n{x}_2 = IEqual bool {x}_s1 {hi}\n{x}_3 = ULessThanEqual bool {x}_s0 {lo}
             {x}_4 = LogicalAnd bool {x}_2 {x}_3\n{x}{0} = LogicalOr bool {x}_1 {x}_4\n",
            if to { "_from" } else { "" }
        );
    }
    if to {
        t += &table_word(&format!("{x}_e0"), row, 2);
        t += &table_word(&format!("{x}_e1"), row, 3);
        t += &format!(
            "{x}_5 = ULessThan bool {hi} {x}_e1\n{x}_6 = IEqual bool {hi} {x}_e1\n{x}_7 = ULessThan bool {lo} {x}_e0
             {x}_8 = LogicalAnd bool {x}_6 {x}_7\n{x}{0} = LogicalOr bool {x}_5 {x}_8\n",
            if from { "_to" } else { "" }
        );
    }
    if from && to {
        t += &format!("{x} = LogicalAnd bool {x}_from {x}_to\n");
    }
    t
}

/// `x_lo`, `x_hi` = `lo`, `hi` + `b_lo`, `b_hi`.
pub(super) fn add(x: &str, [lo, hi, b_lo, b_hi]: [&str; 4]) -> String {
    format!(
        "{x}_lo = IAdd uint {lo} {b_lo}\n{x}_h = IAdd uint {hi} {b_hi}\n{x}_c = ULessThan bool {x}_lo {lo}
         {x}_d = Select uint {x}_c #1 #0\n{x}_hi = IAdd uint {x}_h {x}_d\n"
    )
}

/// The hint and the search of the raw load helpers: `x_hinted` whether the hint holds, `x_row` its entry; the search's
/// loop from block `x_look` on, which goes on at `x_there` with `x_at`.
fn hint(x: &str, lo: &str, hi: &str) -> String {
    let word = table_word(&format!("{x}_hint"), &format!("{x}_slot"), 6);
    format!(
        "{x}_ch = ShiftLeftLogical uint {hi} #11\n{x}_cl = ShiftRightLogical uint {lo} #21
         {x}_chunk = BitwiseOr uint {x}_ch {x}_cl\n{x}_us = BitwiseAnd uint {x}_chunk #8191\n{x}_slot = Bitcast int {x}_us
         {word}{x}_ur = BitwiseAnd uint {x}_hint #8191\n{x}_row = Bitcast int {x}_ur
         {x}_h1 = INotEqual bool {x}_ur #0\n{x}_tag = ShiftRightLogical uint {x}_hint #13
         {x}_h2 = IEqual bool {x}_tag {x}_chunk\n{x}_h3 = LogicalAnd bool {x}_h1 {x}_h2
         {x}_h4 = ULessThan bool {hi} #256\n{x}_hinted = LogicalAnd bool {x}_h3 {x}_h4\n"
    )
}

fn search(x: &str, lo: &str, hi: &str) -> String {
    let below = in_row(
        &format!("{x}_below"),
        &format!("{x}_mid"),
        lo,
        hi,
        true,
        false,
    );
    format!(
        "{x}_look = Label\nBranch {x}_head\n{x}_head = Label
         {x}_pos = Phi int $0 {x}_look {x}_at {x}_next\n{x}_step = Phi int $4096 {x}_look {x}_half {x}_next
         LoopMerge {x}_found {x}_next 0\nBranch {x}_body\n{x}_body = Label
         {x}_mid = IAdd int {x}_pos {x}_step\n{below}{x}_at = Select int {x}_below {x}_mid {x}_pos
         {x}_half = ShiftRightLogical int {x}_step $1\n{x}_more = INotEqual bool {x}_half $0
         Branch {x}_next\n{x}_next = Label\nBranchConditional {x}_more {x}_head {x}_found
         {x}_found = Label\nBranch {x}_there\n{x}_there = Label\n"
    )
}

/// `int wide(int lo, int hi)`: a word, the next three to `rest`; the entry found last in `last`.
fn wide_helper() -> String {
    let mut t = "wide = Function int 0 fn_wide\nlo = FunctionParameter int\nhi = FunctionParameter int\nw_0 = Label
         w_var = Variable function_int 7\nw_u = Load uint last\nw_k = Bitcast int w_u\nw_ulo = Bitcast uint lo
         w_uhi = Bitcast uint hi\n"
        .to_owned();
    t += &in_row("w_kept", "w_k", "w_ulo", "w_uhi", true, true);
    t += "Store w_var w_k\nw_not = LogicalNot bool w_kept\nSelectionMerge w_on 0
         BranchConditional w_not w_find w_on\nw_find = Label\n";
    t += &hint("w", "w_ulo", "w_uhi");
    t += "SelectionMerge w_there 0\nBranchConditional w_hinted w_there w_look\n";
    t += &search("w", "w_ulo", "w_uhi");
    t +=
        "w_new = Phi int w_row w_find w_at w_found\nStore w_var w_new\nw_new_u = Bitcast uint w_new
         Store last w_new_u\nBranch w_on\nw_on = Label\nw_e = Load int w_var\n";
    t += &in_row("w_ok", "w_e", "w_ulo", "w_uhi", true, true);
    t += "SelectionMerge w_miss 0\nBranchConditional w_ok w_hit w_miss\nw_hit = Label\n";
    t += &(table_word("w_d0", "w_e", 4) + &table_word("w_d1", "w_e", 5));
    t += &add("w_t", ["w_ulo", "w_uhi", "w_d0", "w_d1"]);
    t += "w_2 = CompositeConstruct uvec2 w_t_lo w_t_hi\nw_64 = Bitcast ulong w_2
         w_ptr = ConvertUToPtr physical_uvec4 w_64\nw_v = Load uvec4 w_ptr 2 4\n";
    for k in 0..3 {
        t += &format!(
            "w_r{k} = AccessChain private_uint rest ${k}\nw_v{k} = CompositeExtract uint w_v {}\nStore w_r{k} w_v{k}\n",
            k + 1
        );
    }
    t += "w_first = CompositeExtract uint w_v 0\nw_int = Bitcast int w_first\nReturnValue w_int\nw_miss = Label\n";
    for k in 0..3 {
        t += &format!("w_z{k} = AccessChain private_uint rest ${k}\nStore w_z{k} #0\n");
    }
    t + "ReturnValue $0\nFunctionEnd\n"
}

/// `uvec4 run3(int lo, int hi)`: three words in a row, each looked up alone unless the entry in `kept0..5` has all.
fn run_helper_text() -> String {
    let mut t = "run3 = Function uvec4 0 fn_run\nr_a = FunctionParameter int\nr_b = FunctionParameter int\nr_0 = Label
         r_lo = Bitcast uint r_a\nr_hi = Bitcast uint r_b\n"
        .to_owned();
    t += &(add("r_w1", ["r_lo", "r_hi", "#4", "#0"]) + &add("r_w2", ["r_lo", "r_hi", "#8", "#0"]));
    for k in 0..6 {
        t += &format!("r_k{k} = Load uint kept{k}\n");
    }
    t += "r_1 = ULessThan bool r_k1 r_hi\nr_2 = IEqual bool r_k1 r_hi\nr_3 = ULessThanEqual bool r_k0 r_lo
         r_4 = LogicalAnd bool r_2 r_3\nr_5 = LogicalOr bool r_1 r_4\nr_6 = ULessThan bool r_w2_hi r_k3
         r_7 = IEqual bool r_w2_hi r_k3\nr_8 = ULessThan bool r_w2_lo r_k2\nr_9 = LogicalAnd bool r_7 r_8
         r_10 = LogicalOr bool r_6 r_9\nr_all = LogicalAnd bool r_5 r_10
         SelectionMerge r_end 0\nBranchConditional r_all r_fast r_slow\nr_fast = Label\n";
    for (k, [lo, hi]) in [
        ["r_lo", "r_hi"],
        ["r_w1_lo", "r_w1_hi"],
        ["r_w2_lo", "r_w2_hi"],
    ]
    .iter()
    .enumerate()
    {
        t += &add(&format!("r_f{k}"), [lo, hi, "r_k4", "r_k5"]);
        t += &format!(
            "r_f{k}_2 = CompositeConstruct uvec2 r_f{k}_lo r_f{k}_hi\nr_f{k}_64 = Bitcast ulong r_f{k}_2
             r_f{k}_p = ConvertUToPtr physical_uint r_f{k}_64\nr_f{k}_v = Load uint r_f{k}_p 2 4\n"
        );
    }
    t += "r_fv = CompositeConstruct uvec4 r_f0_v r_f1_v r_f2_v #0\nBranch r_end\nr_slow = Label\nBranch r_top
         r_top = Label\nr_i = Phi uint #0 r_slow r_i1 r_cont\nr_sum = Phi uvec4 zeros r_slow r_sum1 r_cont
         LoopMerge r_out r_cont 0\nBranch r_in\nr_in = Label\nr_i4 = IMul uint r_i #4\n";
    t += &add("r_x", ["r_lo", "r_hi", "r_i4", "#0"]);
    t += &hint("r", "r_x_lo", "r_x_hi");
    t += &in_row("r_hr", "r_row", "r_x_lo", "r_x_hi", false, true);
    t += "r_h5 = LogicalAnd bool r_hinted r_hr\nSelectionMerge r_there 0\nBranchConditional r_h5 r_there r_look\n";
    t += &search("r", "r_x_lo", "r_x_hi");
    t += "r_e = Phi int r_row r_in r_at r_found\n";
    t += &in_row("r_ok", "r_e", "r_x_lo", "r_x_hi", true, true);
    for k in 0..6 {
        t += &table_word(&format!("r_n{k}"), "r_e", k);
        t += &format!(
            "r_o{k} = Load uint kept{k}\nr_m{k} = Select uint r_ok r_n{k} r_o{k}\nStore kept{k} r_m{k}\n"
        );
    }
    t += &add("r_t", ["r_x_lo", "r_x_hi", "r_n4", "r_n5"]);
    t += &(table_word("r_s6", "$0", 6) + &table_word("r_s7", "$0", 7));
    t + "r_tl = Select uint r_ok r_t_lo r_s6\nr_th = Select uint r_ok r_t_hi r_s7
         r_t2 = CompositeConstruct uvec2 r_tl r_th\nr_t64 = Bitcast ulong r_t2\nr_tp = ConvertUToPtr physical_uint r_t64
         r_tv = Load uint r_tp 2 4\nr_tz = Select uint r_ok r_tv #0
         r_sum1 = VectorInsertDynamic uvec4 r_sum r_tz r_i\nr_i1 = IAdd uint r_i #1\nr_go = ULessThan bool r_i1 #3
         Branch r_cont\nr_cont = Label\nBranchConditional r_go r_top r_out\nr_out = Label\nBranch r_end
         r_end = Label\nr_r = Phi uvec4 r_fv r_fast r_sum1 r_out\nReturnValue r_r\nFunctionEnd\n"
}

/// A vertex shader that reads through three pointers, with indices from its inputs and from memory. What a read gave
/// reaches one output as the call's result, one by way of `rest` alone and one by way of a local variable alone. `branch`:
/// some of it only for some vertices.
pub(in crate::module) fn shader(branch: bool) -> Vec<u32> {
    shader_with(branch, "")
}

/// `pointer + x * 16`, a record's address.
pub(super) fn record(name: &str, pointer: &str, x: &str) -> String {
    format!(
        "{name}_m = IMul uint {x} #16\n{name}_e = UMulExtended pair {x} #16\n{name}_mh = CompositeExtract uint {name}_e 1\n"
    ) + &add(
        name,
        [
            &format!("{pointer}_lo"),
            &format!("{pointer}_hi"),
            &format!("{name}_m"),
            &format!("{name}_mh"),
        ],
    )
}

/// The call of `f` for what is `c` bytes behind `at`.
pub(super) fn read(name: &str, at: &str, c: u32, f: &str) -> String {
    let ty = if f == "wide" { "int" } else { "uvec4" };
    add(
        &format!("{name}_o"),
        [
            &format!("{at}_lo"),
            &format!("{at}_hi"),
            &format!("#{c}"),
            "#0",
        ],
    ) + &format!(
        "{name}_a = Bitcast int {name}_o_lo\n{name}_b = Bitcast int {name}_o_hi\n{name} = FunctionCall {ty} {f} {name}_a {name}_b\n"
    )
}

/// A module with the pools' table, the buffer `numbers`, two inputs and the two lookup helpers. `entry`: its entry point.
pub(super) fn module(entry: &str, decorations: &str, variables: &str, main: &str) -> Vec<u32> {
    let mut t = format!(
        "Capability 1\nCapability 11\nCapability 5347
         Extension 1599492179 1599227979 1937336432 1818321769 1869902687 1701273970 1718968927 7497062
         MemoryModel 5348 1\n{entry}Decorate array 6 4\nDecorate rows 6 16
         Decorate block 2\nDecorate table_block 3\nDecorate table 34 0\nDecorate table 33 0
         Decorate numbers 34 0\nDecorate numbers 33 1\nDecorate in0 30 0\nDecorate in1 30 1\n{decorations}
         MemberDecorate block 0 35 0\nMemberDecorate table_block 0 35 0\nDecorate uniforms 2\nMemberDecorate uniforms 0 35 0
         void = TypeVoid\nbool = TypeBool\nuint = TypeInt 32 0\nint = TypeInt 32 1\nulong = TypeInt 64 0
         float = TypeFloat 32\nuvec2 = TypeVector uint 2\nuvec4 = TypeVector uint 4\nvec4 = TypeVector float 4
         array = TypeRuntimeArray uint\nblock = TypeStruct array\ntable_block = TypeStruct array\nrows = TypeArray vec4 #64\nuniforms = TypeStruct rows
         three = TypeArray uint #3\npair = TypeStruct uint uint
         uniform_block = TypePointer 2 table_block\nuniform_uniforms = TypePointer 2 uniforms\nuniform_uint = TypePointer 2 uint
         uniform_vec4 = TypePointer 2 vec4\nprivate_uint = TypePointer 6 uint\nprivate_three = TypePointer 6 three
         function_int = TypePointer 7 int\ninput_uvec4 = TypePointer 1 uvec4
         physical_uint = TypePointer 5349 uint\nphysical_uvec4 = TypePointer 5349 uvec4
         fn_void = TypeFunction void\nfn_wide = TypeFunction int int int\nfn_run = TypeFunction uvec4 int int
         zeros = ConstantNull uvec4\nfalse = ConstantFalse bool
         table = Variable uniform_block 2\nnumbers = Variable uniform_uniforms 2\nin0 = Variable input_uvec4 1
         in1 = Variable input_uvec4 1\n{variables}last = Variable private_uint 6 #0
         rest = Variable private_three 6\n"
    );
    for k in 0..6 {
        t += &format!("kept{k} = Variable private_uint 6 #0\n");
    }
    assemble(&(t + main + &wide_helper() + &run_helper_text()))
}

/// Three pointers of the uniform buffer.
pub(super) fn pointers() -> String {
    (0..3).fold(String::new(), |t, k| {
        t + &format!(
            "u{k}_p = AccessChain uniform_vec4 numbers $0 ${k}\nu{k}_v = Load vec4 u{k}_p
             u{k}_0 = CompositeExtract float u{k}_v 0\nu{k}_1 = CompositeExtract float u{k}_v 1
             u{k}_lo = Bitcast uint u{k}_0\nu{k}_hi = Bitcast uint u{k}_1\n"
        )
    })
}

/// All four words of the `wide` read `name`, as `name_all`.
pub(super) fn rest_of(name: &str) -> String {
    (0..3).fold(String::new(), |t, k| {
        t + &format!("{name}_q{k} = AccessChain private_uint rest ${k}\n{name}_r{k} = Load uint {name}_q{k}\n")
    }) + &format!("{name}_u = Bitcast uint {name}\n{name}_all = CompositeConstruct uvec4 {name}_u {name}_r0 {name}_r1 {name}_r2\n")
}

/// [`shader`] with `more` at the end of its first block.
fn shader_with(branch: bool, more: &str) -> Vec<u32> {
    let mut t = "main = Function void 0 fn_void\nm_0 = Label\nm_var = Variable function_int 7\nStore m_var $7
         v0 = Load uvec4 in0\nv1 = Load uvec4 in1\nv0f = Bitcast vec4 v0\np_mul = FMul vec4 v0f v0f\nStore position p_mul
         x0 = CompositeExtract uint v0 0\nx1 = CompositeExtract uint v0 1\nx2 = CompositeExtract uint v1 0\n"
        .to_owned();
    t += &pointers();
    t += &record("a", "u0", "x0");
    t += &(read("a0", "a", 0, "wide")
        + &rest_of("a0")
        + &read("a1", "a", 16, "wide")
        + &rest_of("a1"));
    t += &(read("a2", "a", 36, "wide") + &rest_of("a2") + &read("a3", "a", 40, "run3"));
    t += "x3 = CompositeExtract uint a0_all 2\nx4 = IAdd uint x3 #3\n"; // an index from memory
    t += &record("b", "u1", "x4");
    t +=
        &(read("b0", "b", 0, "run3") + &read("b1", "b", 16, "run3") + &read("b2", "b", 32, "wide"));
    t += &rest_of("b2");
    t += "s0 = IAdd uvec4 a0_all a1_all\ns1 = IAdd uvec4 a2_all a3\ns2 = IAdd uvec4 s0 s1
         t0 = IAdd uvec4 b0 b1\nt1 = IAdd uvec4 t0 b2_all\nt2 = IAdd uvec4 s2 t1
         t3 = CompositeConstruct uvec4 a1_r0 b2_r1 b2_r2 x1\nStore out1 t3\n";
    t += more;
    if branch {
        t += "odd = BitwiseAnd uint x1 #1\nis = INotEqual bool odd #0\nSelectionMerge m_2 0
             BranchConditional is m_1 m_2\nm_1 = Label\n";
    }
    t += &record("c", "u2", "x2");
    t += &(read("c0", "c", 0, "wide") + &rest_of("c0") + &read("c1", "c", 64, "run3"));
    t += "c2 = IAdd uvec4 c0_all c1\nc3 = CompositeExtract uint c2 3\nc4 = Bitcast int c3\nStore m_var c4\n";
    if branch {
        t += "Branch m_2\nm_2 = Label\nc5 = Phi uvec4 zeros m_0 c2 m_1\n";
    } else {
        t += "c5 = IAdd uvec4 c2 zeros\n";
    }
    t += "c6 = Load int m_var\nc7 = Bitcast uint c6\nc8 = CompositeConstruct uvec4 c7 c7 x1 x2\nc9 = IAdd uvec4 c5 t2
         Store out0 c9\nStore out2 c8\nReturn\nFunctionEnd\n";
    module(
        "EntryPoint 0 main 1852399981 0 in0 in1 position out0 out1 out2\n",
        "Decorate out0 30 0\nDecorate out1 30 1\nDecorate out2 30 2\nDecorate position 11 0\nDecorate p_mul 42\n",
        "output_uvec4 = TypePointer 3 uvec4\noutput_vec4 = TypePointer 3 vec4\nposition = Variable output_vec4 3
         out0 = Variable output_uvec4 3\nout1 = Variable output_uvec4 3\nout2 = Variable output_uvec4 3\n",
        &t,
    )
}

#[test]
fn a_module_and_its_based_form_write_the_same() {
    for branch in [false, true] {
        let old = shader(branch);
        let new = based_raw_loads(&old).expect("a shader of the form");
        assert_eq!((new.reads, new.pointers, new.checks), (9, 3, 3));
        assert_eq!(
            new.kept,
            usize::from(!branch),
            "the position, where nothing hangs on a branch"
        );
        let table = table_of(&old);
        let (mut reads, mut both) = (0, 0);
        for seed in 0..300 {
            let kind = [Kind::Any, Kind::Large, Kind::Edges][seed as usize % 3];
            let world = World::new(seed, kind);
            for vertex in 0..2 {
                match same(&old, &new.words, &world, table, seed << 8 | vertex) {
                    Took::Reads => reads += 1,
                    Took::Both => both += 1,
                }
            }
        }
        assert!(
            reads > 100 && both > 100,
            "{reads} by the reads alone, {both} with the old main"
        );
    }
}

/// A list whose next record is read from memory: behind a failed check the reads would go round record 0 forever.
#[test]
fn a_shader_with_a_loop_is_left_alone() {
    let walk = |head: &str, on: &str, back: &str| {
        format!("Branch l_head\nl_head = Label\n{head}")
            + &record("l", "u0", "l_at")
            + &read("l0", "l", 0, "wide")
            + &format!(
                "l_next = Bitcast uint l0\nl_on = INotEqual bool l_next #0\n{on}l_cont = Label\nBranch {back}\nl_out = Label\n"
            )
    };
    let at = "l_at = Phi uint x2 m_0 l_next l_cont\n";
    let on = "BranchConditional l_on l_cont l_out\n";
    let merged = format!("{at}LoopMerge l_out l_cont 0\nBranch l_body\nl_body = Label\n");
    let own = "BranchConditional l_on l_head l_out\n";
    for (what, text) in [
        ("a loop", walk(&merged, on, "l_head")),
        ("without OpLoopMerge", walk(at, on, "l_head")),
        (
            "one block",
            walk(&at.replace("l_cont", "l_head"), own, "l_out"),
        ),
    ] {
        assert!(
            based_raw_loads(&shader_with(false, &text)).is_none(),
            "{what}"
        );
    }
    let once = format!("SelectionMerge l_out 0\n{on}");
    let once = walk("l_at = IAdd uint x2 #0\n", &once, "l_out");
    let new = based_raw_loads(&shader_with(false, &once)).expect("the same without the way back");
    assert_eq!((new.reads, new.pointers, new.checks), (10, 3, 4));
}

/// The variable with the pools: the first buffer a helper reads.
pub(super) fn table_of(w: &[u32]) -> u32 {
    let (mut i, mut entry, mut inside, mut buffers) = (5, 0, false, Vec::new());
    while i < w.len() {
        let ins = &w[i..i + (w[i] >> 16) as usize];
        match ins[0] & 0xffff {
            OP_ENTRY_POINT => entry = ins[2],
            OP_VARIABLE if matches!(ins[3], SC_UNIFORM | SC_STORAGE_BUFFER) => buffers.push(ins[2]),
            OP_FUNCTION => inside = ins[2] != entry,
            OP_ACCESS_CHAIN if inside && buffers.contains(&ins[3]) => return ins[3],
            _ => {}
        }
        i += ins.len();
    }
    panic!("no table");
}
