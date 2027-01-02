// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A compute module and what [`block_raw_loads`] makes of it do the same: write the same to buffers and to their
//! workgroup, in the same order, whether the addresses are inside, at the edges of or outside the pools.

use super::super::tests::{
    Kind, Machine, World, add, module, pointers, read, record, rest_of, table_of,
};
use super::*;

/// Runs both modules. How often each went to a lookup helper.
fn same(old: &[u32], new: &[u32], world: &World, table: u32, inputs: u64) -> [usize; 2] {
    let [a, b] = [old, new].map(|w| Machine::run(w, world, table, inputs));
    assert!(!a.is_cut() && !b.is_cut(), "no end");
    let first = a.effects.iter().zip(&b.effects).position(|(a, b)| a != b);
    assert_eq!(
        first, None,
        "world {:#x}: {:?} {:?}",
        world.seed, a.effects, b.effects
    );
    assert_eq!(a.effects.len(), b.effects.len(), "world {:#x}", world.seed);
    let s = scan(old, &[MODEL_COMPUTE]).expect("a module with helpers");
    [a, b].map(|m| s.helpers.keys().filter_map(|h| m.calls.get(h)).sum())
}

/// A compute shader with reads in its first block and in a loop, through pointers of a uniform buffer and one of a buffer
/// it writes to. `more` goes to the end of the loop's body.
fn main_with(more: &str) -> Vec<u32> {
    let result = |k: u32| format!("AccessChain storage_uint results $0 ${k}\n");
    let mut t = "main = Function void 0 fn_void\nm_0 = Label\nm_var = Variable function_int 7\nStore m_var $7
         v0 = Load uvec4 in0\nv1 = Load uvec4 in1\nx0 = CompositeExtract uint v0 0\nx1 = CompositeExtract uint v0 1
         x2 = CompositeExtract uint v1 0\n"
        .to_owned();
    t += &pointers();
    t += &record("a", "u0", "x0");
    t += &(read("a0", "a", 0, "wide")
        + &rest_of("a0")
        + &read("a1", "a", 16, "wide")
        + &rest_of("a1"));
    t += &(read("a2", "a", 36, "wide")
        + &rest_of("a2")
        + &read("a3", "a", 40, "run3")
        + &read("a4", "a", 52, "run3"));
    t += "x3 = CompositeExtract uint a0_all 2\nx4 = IAdd uint x3 #3\n"; // an index from memory
    t += &record("b", "u1", "x4");
    t +=
        &(read("b0", "b", 0, "run3") + &read("b1", "b", 16, "run3") + &read("b2", "b", 32, "wide"));
    t += "Store m_var b2\ns_ = IAdd uvec4 a0_all a4\ns0 = IAdd uvec4 s_ a1_all\ns1 = IAdd uvec4 a2_all a3\ns2 = IAdd uvec4 s0 s1
         t0 = IAdd uvec4 b0 b1\nt1 = IAdd uvec4 t0 s2\n";
    t += &format!("w0 = {}w1 = {}", result(0), result(1));
    // (`rest` has b2's words now, by way of a pointer made among the first reads)
    t += "t2 = CompositeExtract uint t1 1\nt3 = Load uint a0_q1\nt4 = IAdd uint t2 t3\nStore w0 t4\nBranch l_head
         l_head = Label\nl_i = Phi uint #0 m_0 l_next l_cont\nl_sum = Phi uvec4 t1 m_0 l_all l_cont
         LoopMerge l_out l_cont 0\nBranch l_body\nl_body = Label\nl_x = IAdd uint x2 l_i\n";
    t += &record("c", "u2", "l_x");
    t += &(read("c0", "c", 0, "wide")
        + &rest_of("c0")
        + &read("c1", "c", 64, "run3")
        + &read("c3", "c", 48, "run3"));
    t += &(read("c2", "c", 16, "wide") + &rest_of("c2") + &read("c4", "c", 32, "run3"));
    t += "l_00 = IAdd uvec4 c3 c4\nl_1 = IAdd uvec4 c0_all c1\nl_01 = IAdd uvec4 l_00 l_1\nl_2 = IAdd uvec4 l_01 c2_all\n";
    // the record behind, whose index is another
    t += "l_y = IAdd uint l_x x1\n";
    t += &record("d", "u2", "l_y");
    t += &(read("d0", "d", 0, "run3") + &read("d1", "d", 48, "run3") + "l_d = IAdd uvec4 d0 d1\n");
    // a pointer in a buffer, 16 bytes on for each turn
    t += &format!("p_0 = {}p_1 = {}n_0 = {}", result(2), result(3), result(4));
    t += "p_old = Load uint p_0\np_new = IAdd uint p_old #16\nStore p_0 p_new\np_lo = Load uint p_0\np_hi = Load uint p_1\n";
    t += &(read("p0", "p", 0, "wide")
        + &rest_of("p0")
        + &read("p1", "p", 16, "run3")
        + &read("p2", "p", 32, "run3"));
    t += "l_3 = IAdd uvec4 p0_all p1\nl_4 = IAdd uvec4 l_2 p2\nl_e = IAdd uvec4 l_3 l_d\nl_5 = IAdd uvec4 l_e l_4\nl_all = IAdd uvec4 l_sum l_5
         l_w = CompositeExtract uint l_all 3\nl_k = AccessChain shared_uint own l_i\nStore l_k l_w
         n_old = AtomicIAdd uint n_0 #1 #0 l_w\nControlBarrier #2 #2 #264\n";
    t += more;
    t += "l_next = IAdd uint l_i #1\nl_on = ULessThan bool l_next #3\nBranch l_cont\nl_cont = Label
         BranchConditional l_on l_head l_out\nl_out = Label\nl_v = CompositeExtract uint l_all 2\nl_m = Load int m_var
         l_mu = Bitcast uint l_m\nl_vm = IAdd uint l_v l_mu\nStore w1 l_vm\nReturn\nFunctionEnd\n";
    assemble_compute(&t)
}

fn assemble_compute(main: &str) -> Vec<u32> {
    module(
        "EntryPoint 5 main 1852399981 0 in0 in1\nExecutionMode main 17 32 1 1\n",
        "Decorate results 34 0\nDecorate results 33 2\n",
        "storage_block = TypePointer 12 block\nstorage_uint = TypePointer 12 uint\nshared_array = TypePointer 4 three
         shared_uint = TypePointer 4 uint\nresults = Variable storage_block 12\nown = Variable shared_array 4\n",
        main,
    )
}

/// What the pass makes of the shader `main`, with `n` reads in all: valid, and it does the same.
fn rewritten(main: &str, n: usize) -> Vec<u32> {
    let old = assemble_compute(main);
    let new = block_raw_loads(&old).expect("rewritten");
    assert_eq!(new.reads, n);
    for w in [&old, &new.words] {
        crate::memu::spirv_val_with(w, "vulkan1.2", &["--uniform-buffer-standard-layout"]);
    }
    let table = table_of(&old);
    for seed in 0..200 {
        let world = World::new(
            seed,
            [Kind::Any, Kind::Large, Kind::Edges][seed as usize % 3],
        );
        same(&old, &new.words, &world, table, seed);
    }
    new.words
}

/// The shader of the tests here, for others.
pub(in crate::module) fn compute_shader() -> Vec<u32> {
    main_with("")
}

#[test]
fn a_module_and_its_block_form_do_the_same() {
    let old = compute_shader();
    let new = block_raw_loads(&old).expect("a shader of the form");
    assert_eq!(
        (new.reads, new.pointers, new.checks, new.stretches),
        (18, 4, 5, 4)
    );
    let table = table_of(&old);
    let (mut all, mut none, mut some) = (0, 0, 0);
    for seed in 0..400 {
        let world = World::new(
            seed,
            [Kind::Any, Kind::Large, Kind::Edges][seed as usize % 3],
        );
        for k in 0..2 {
            match same(&old, &new.words, &world, table, seed << 8 | k) {
                [_, 0] => all += 1,
                [a, b] if a == b => none += 1,
                _ => some += 1,
            }
        }
    }
    assert!(
        all > 50 && none > 10 && some > 50,
        "{all} straight, {none} by the helpers, {some} of both"
    );
}

/// Reads alone, `n` of one record, in front of `after`.
fn reads(n: u32, after: &str) -> String {
    let mut t = record("e", "u0", "x0");
    for k in 0..n {
        t += &read(&format!("e{k}"), "e", 16 * k, "run3");
    }
    t + after
}

/// The block a loop begins with and the one it goes on in have to stay whole, and a few reads are not worth it.
#[test]
fn what_a_loop_needs_whole_and_a_few_reads_are_left_alone() {
    let first = "main = Function void 0 fn_void\nm_0 = Label\nv0 = Load uvec4 in0\nx0 = CompositeExtract uint v0 0\n";
    let taken = |main: &str| {
        let old = assemble_compute(&format!("{first}{}{main}", pointers()));
        let new = block_raw_loads(&old)?;
        let table = table_of(&old);
        for seed in 0..60 {
            let world = World::new(seed, [Kind::Large, Kind::Edges][seed as usize % 2]);
            same(&old, &new.words, &world, table, seed);
        }
        Some((new.reads, new.stretches))
    };
    let store = "w0 = AccessChain storage_uint results $0 $0\ne_w = CompositeExtract uint e7 1\nStore w0 e_w\n";
    let end = "Return\nFunctionEnd\n";
    let header = "l_head = Label\nl_i = Phi uint #0 m_0 l_next l_cont\n";
    let on = "l_next = IAdd uint l_i #1\nl_on = ULessThan bool l_next #3\n";
    let merge = "LoopMerge l_out l_cont 0\n";
    let back = "BranchConditional l_on l_head l_out\nl_out = Label\n";
    let eight = reads(8, store);
    assert_eq!(taken(&format!("{eight}{end}")), Some((8, 1)));
    assert_eq!(taken(&format!("{}{end}", reads(7, ""))), None, "too few");
    let in_header = format!(
        "Branch l_head\n{header}{eight}{on}{merge}Branch l_cont\nl_cont = Label\n{back}{end}"
    );
    assert_eq!(taken(&in_header), None, "a loop's first block");
    let in_cont = format!(
        "Branch l_head\n{header}{merge}Branch l_cont\nl_cont = Label\n{eight}{on}{back}{end}"
    );
    assert_eq!(taken(&in_cont), None, "the block a loop goes on in");
    let in_body = format!(
        "Branch l_head\n{header}{merge}Branch l_body\nl_body = Label\n{eight}{on}Branch l_cont\nl_cont = Label\n{back}{end}"
    );
    assert_eq!(taken(&in_body), Some((8, 1)), "its body");
}

#[test]
fn a_vertex_shader_is_not_for_this_pass() {
    assert!(block_raw_loads(&super::super::tests::shader(false)).is_none());
}

/// What `names` (results of `run3`) come to, stored in word `slot` of the results.
fn sum_to(names: &[String], slot: u32) -> String {
    let mut t = format!("z{slot}_0 = IAdd uvec4 {} zeros\n", names[0]);
    for (k, n) in (1..).zip(&names[1..]) {
        t += &format!("z{slot}_{k} = IAdd uvec4 z{slot}_{} {n}\n", k - 1);
    }
    let last = names.len() - 1;
    t + &format!(
        "z{slot}_w = CompositeExtract uint z{slot}_{last} 1\nz{slot}_p = AccessChain storage_uint results $0 ${slot}\nStore z{slot}_p z{slot}_w\n"
    )
}

/// Reads eight times at `u0` + 16 * `x0`, with `between` after the first read `a0`, and in the next block, after `next`,
/// eight times at `at`.
fn two_blocks(between: &str, next: &str, at: &str) -> String {
    let mut t = format!(
        "main = Function void 0 fn_void\nm_0 = Label\nv0 = Load uvec4 in0\nx0 = CompositeExtract uint v0 0\n{}",
        pointers()
    );
    t += &record("a", "u0", "x0");
    for k in 0..8 {
        t += &read(&format!("a{k}"), "a", 16 * k, "run3");
        if k == 0 {
            t += between;
        }
    }
    t += &sum_to(&(0..8).map(|k| format!("a{k}")).collect::<Vec<_>>(), 0);
    t += "Branch m_1\nm_1 = Label\n";
    t += next;
    for k in 0..8 {
        t += &read(&format!("b{k}"), at, 16 * k, "run3");
    }
    t += &sum_to(&(0..8).map(|k| format!("b{k}")).collect::<Vec<_>>(), 1);
    t + "Return\nFunctionEnd\n"
}

/// A check sees through casts and constant sums, so a later block's may need a value that only the block before uses.
#[test]
fn a_later_block_may_check_what_only_an_earlier_one_uses() {
    let index = "i_0 = CompositeExtract uint a0 0\n";
    let plus = format!("{index}i_1 = IAdd uint i_0 #1\n");
    rewritten(&two_blocks(&plus, &record("b", "u1", "i_1"), "b"), 16);
    let cast = format!("{index}i_1 = Bitcast int i_0\ni_2 = Bitcast uint i_1\n");
    rewritten(&two_blocks(&cast, &record("b", "u1", "i_2"), "b"), 16);
    let pointer = "q_lo = CompositeExtract uint a0 0\nq_hi = CompositeExtract uint a0 1\n"
        .to_owned()
        + &add("q_n", ["q_lo", "q_hi", "#32", "#0"]);
    rewritten(&two_blocks(&pointer, "", "q_n"), 16);
}

/// A pointer from a buffer another workgroup writes to is loaded once: the read is of the pointer that was checked.
#[test]
fn a_pointer_is_loaded_once() {
    let mut t = format!(
        "main = Function void 0 fn_void\nm_0 = Label\nv0 = Load uvec4 in0\nx0 = CompositeExtract uint v0 0\n{}",
        pointers()
    );
    t += &reads(4, "");
    for (k, x) in ["lo", "hi"].iter().enumerate() {
        t += &format!(
            "h_{k} = AccessChain storage_uint results $0 ${}\nh_{x} = Load uint h_{k}\n",
            k + 2
        );
    }
    let mut names: Vec<_> = (0..4).map(|k| format!("e{k}")).collect();
    for k in 0..6 {
        t += &read(&format!("h{k}"), "h", 16 * k, "run3");
        names.push(format!("h{k}"));
    }
    t += &sum_to(&names, 0);
    let new = rewritten(&(t + "Return\nFunctionEnd\n"), 10);
    let m = scan(&new, &[MODEL_COMPUTE]).expect("a module with helpers").m;
    let results = |p: u32| m.global_var_sc(m.root(p)) == Some(SC_STORAGE_BUFFER);
    let (mut i, mut loads) = (m.first_fn, 0);
    while i < new.len() {
        let ins = m.insn(i);
        loads += usize::from(ins[0] & 0xffff == OP_LOAD && results(ins[3]));
        i += ins.len();
    }
    assert_eq!(loads, 2, "the low and the high word");
}

/// A helper whose reads are volatile keeps them.
#[test]
fn volatile_reads_stay() {
    let t = "main = Function void 0 fn_void\nm_0 = Label\nv0 = Load uvec4 in0\nx0 = CompositeExtract uint v0 0\n".to_owned()
        + &pointers()
        + &reads(8, "Return\nFunctionEnd\n");
    let mut w = assemble_compute(&t);
    assert!(block_raw_loads(&w).is_some());
    let mut i = 5;
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        if w[i] & 0xffff == OP_LOAD && n == 6 {
            w[i + 4] |= 1;
        }
        i += n;
    }
    assert!(block_raw_loads(&w).is_none());
}
