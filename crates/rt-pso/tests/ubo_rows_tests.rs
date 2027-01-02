// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// ubo_rows: a load of one component of a uniform buffer's calculated row becomes the row and an extract where the
// component is known, and it is the same word for every address. All other loads stay as they are.

use rt_pso::ubo_rows;
use std::collections::HashMap;

const F32: u32 = 7;
const UINT: u32 = 8;
const INT: u32 = 9;
const VEC4: u32 = 10;
const BLOCK: u32 = 12;
const POINTER: u32 = 14;
const VAR: u32 = 15;
const MEMBER: u32 = 16;
const INDEX: u32 = 17;
/// Constant `c` below 128 is id `NUMBERS + c`, [`MINUS_16`] is -16.
const NUMBERS: u32 = 100;
const MINUS_16: u32 = 99;
const FIRST: u32 = 300;

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// The body of `main`, one instruction after the other.
struct Body(Vec<u32>, u32);

impl Body {
    fn new() -> Self {
        Self(Vec::new(), FIRST)
    }
    fn get(&mut self, op: u32, ty: u32, a: &[u32]) -> u32 {
        self.1 += 1;
        self.0.extend(ins(op, &[&[ty, self.1], a].concat()));
        self.1
    }
    fn binary(&mut self, op: u32, a: u32, b: u32) -> u32 {
        self.get(op, UINT, &[a, b])
    }
    /// `d = bytes >> 2; rows[(d + words) >> 2][(d + words) & 3]`, as the translator writes it.
    fn read(&mut self, bytes: u32, words: u32) -> u32 {
        let p = self.pointer(bytes, words);
        self.get(61, F32, &[p])
    }
    fn pointer(&mut self, bytes: u32, words: u32) -> u32 {
        let mut d = self.binary(194, bytes, NUMBERS + 2);
        if words != 0 {
            d = self.binary(128, d, NUMBERS + words);
        }
        let signed = self.get(124, INT, &[d]);
        let (a, b) = (
            self.get(124, UINT, &[signed]),
            self.get(124, UINT, &[signed]),
        );
        let (row, component) = (
            self.binary(194, a, NUMBERS + 2),
            self.binary(199, b, NUMBERS + 3),
        );
        self.get(65, POINTER, &[VAR, MEMBER, row, component])
    }
    /// `index * stride + offset`.
    fn bytes(&mut self, stride: u32, offset: u32) -> u32 {
        let x = self.binary(132, INDEX, NUMBERS + stride);
        self.binary(128, x, offset)
    }
}

fn module(block: u32, extra: &[Vec<u32>], b: &Body) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, b.1 + 1, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(71, &[BLOCK, block]));
    w.extend(extra.concat());
    w.extend(ins(19, &[5]));
    w.extend(ins(33, &[6, 5]));
    w.extend(ins(22, &[F32, 32]));
    w.extend(ins(21, &[UINT, 32, 0]));
    w.extend(ins(21, &[INT, 32, 1]));
    w.extend(ins(23, &[VEC4, F32, 4]));
    w.extend(ins(43, &[UINT, 18, 4096]));
    w.extend(ins(28, &[11, VEC4, 18]));
    w.extend(ins(30, &[BLOCK, 11]));
    w.extend(ins(32, &[13, 2, BLOCK]));
    w.extend(ins(32, &[POINTER, 2, F32]));
    w.extend(ins(59, &[13, VAR, 2]));
    w.extend(ins(43, &[INT, MEMBER, 0]));
    w.extend(ins(1, &[UINT, INDEX]));
    w.extend(ins(43, &[UINT, MINUS_16, 0u32.wrapping_sub(16)]));
    for c in 0..128 {
        w.extend(ins(43, &[UINT, NUMBERS + c, c]));
    }
    w.extend(ins(54, &[5, 2, 0, 6]));
    w.extend(ins(248, &[3]));
    w.extend_from_slice(&b.0);
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

fn instructions(w: &[u32]) -> Vec<&[u32]> {
    let (mut v, mut i) = (Vec::new(), 5);
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        v.push(&w[i..i + n]);
        i += n;
    }
    v
}

/// The row and component behind each `float` the module reads, by its id, with `index` as given.
fn words_read(w: &[u32], index: u32) -> HashMap<u32, (u32, u32)> {
    let mut n = HashMap::from([(INDEX, index)]);
    let (mut places, mut rows, mut out) = (HashMap::new(), HashMap::new(), HashMap::new());
    for i in instructions(w) {
        match (i[0] & 0xffff, i) {
            (43, &[_, _, id, c]) => _ = n.insert(id, c),
            (124, &[_, _, id, a]) => _ = n.insert(id, n[&a]),
            (128, &[_, _, id, a, b]) => _ = n.insert(id, n[&a].wrapping_add(n[&b])),
            (132, &[_, _, id, a, b]) => _ = n.insert(id, n[&a].wrapping_mul(n[&b])),
            (194, &[_, _, id, a, b]) => _ = n.insert(id, n[&a] >> n[&b]),
            (196, &[_, _, id, a, b]) => _ = n.insert(id, n[&a] << n[&b]),
            (199, &[_, _, id, a, b]) => _ = n.insert(id, n[&a] & n[&b]),
            (65, &[_, _, id, VAR, MEMBER, row, c]) => _ = places.insert(id, (n[&row], Some(n[&c]))),
            (65, &[_, _, id, VAR, MEMBER, row]) => _ = places.insert(id, (n[&row], None)),
            (61, &[_, _, id, p, ..]) => match places[&p] {
                (row, Some(c)) => _ = out.insert(id, (row, c)),
                (row, None) => _ = rows.insert(id, row),
            },
            (81, &[_, F32, id, row, c]) => _ = out.insert(id, (rows[&row], c)),
            _ => {}
        }
    }
    out
}

fn loads(w: &[u32]) -> usize {
    instructions(w)
        .iter()
        .filter(|i| i[0] & 0xffff == 61 && i[1] == F32)
        .count()
}

/// The module after the pass: it reads the same words as before for indices of all kinds.
fn same_words(m: &[u32], reads: usize) -> Vec<u32> {
    let (o, n) = ubo_rows(m).expect("rewritten");
    assert_eq!((n, loads(&o)), (reads, loads(m) - reads));
    for index in (0..200)
        .chain((0..200).map(|i| u32::MAX - i))
        .chain((0..400).map(|i| 0x0555_5555u32.wrapping_mul(i)))
    {
        assert_eq!(
            words_read(m, index),
            words_read(&o, index),
            "index {index:#x}"
        );
    }
    o
}

#[test]
fn a_bone_is_read_by_the_row() {
    let mut b = Body::new();
    for row in 0..3 {
        let bytes = b.bytes(48, NUMBERS + 16 * row);
        for word in 0..4 {
            b.read(bytes, word);
        }
    }
    let o = same_words(&module(2, &[], &b), 12);
    assert!(ubo_rows(&o).is_none(), "nothing left to do");
}

#[test]
fn constants_count_in_bytes_and_in_words() {
    let mut b = Body::new();
    for (stride, offset, words) in [
        (16, 8, 0),
        (16, 12, 7),
        (32, 60, 1),
        (4 * 16, 4, 127),
        (48, 24, 5),
        // not a word's address: the two bits below it are dropped
        (16, 2, 0),
    ] {
        let bytes = b.bytes(stride, NUMBERS + offset);
        b.read(bytes, words);
    }
    let shifted = b.binary(196, INDEX, NUMBERS + 4);
    let before = b.binary(128, shifted, MINUS_16);
    b.read(before, 0);
    b.read(before, 3);
    same_words(&module(2, &[], &b), 8);
}

/// `d = (index * 48 >> 2) - 16`: the words before a row count backwards, for every address that does not wrap.
#[test]
fn words_before_the_index_count_backwards() {
    let mut b = Body::new();
    let bytes = b.bytes(48, NUMBERS);
    let d = b.binary(194, bytes, NUMBERS + 2);
    let d = b.binary(128, d, MINUS_16);
    let (row, component) = (b.binary(194, d, NUMBERS + 2), b.binary(199, d, NUMBERS + 3));
    let p = b.get(65, POINTER, &[VAR, MEMBER, row, component]);
    let id = b.get(61, F32, &[p]);
    let m = module(2, &[], &b);
    let (o, n) = ubo_rows(&m).expect("rewritten");
    assert_eq!(n, 1);
    for index in 2..2000 {
        let word = 12 * index - 16;
        assert_eq!(words_read(&m, index)[&id], (word >> 2, word & 3));
        assert_eq!(words_read(&o, index)[&id], (word >> 2, word & 3), "index {index}");
    }
}

#[test]
fn a_cast_of_itself_ends() {
    let mut b = Body::new();
    let own = b.1 + 1;
    let a = b.get(124, UINT, &[own]);
    b.read(a, 0);
    assert!(ubo_rows(&module(2, &[], &b)).is_none());
}

#[test]
fn an_unknown_component_stays() {
    let mut b = Body::new();
    for (stride, offset) in [(8, 0), (20, 16), (1, 0)] {
        let bytes = b.bytes(stride, NUMBERS + offset);
        b.read(bytes, 1);
    }
    assert!(ubo_rows(&module(2, &[], &b)).is_none());
}

#[test]
fn other_reads_stay() {
    let one = |f: &dyn Fn(&mut Body, u32)| {
        let mut b = Body::new();
        let bytes = b.bytes(48, NUMBERS + 16);
        f(&mut b, bytes);
        b
    };
    let plain = one(&|b, at| _ = b.read(at, 0));
    assert_eq!(ubo_rows(&module(2, &[], &plain)).map(|r| r.1), Some(1));
    assert!(
        ubo_rows(&module(3, &[], &plain)).is_none(),
        "a storage buffer"
    );
    let volatile = one(&|b, at| {
        let p = b.pointer(at, 0);
        b.get(61, F32, &[p, 1]);
    });
    assert!(
        ubo_rows(&module(2, &[], &volatile)).is_none(),
        "a volatile load"
    );
    let pointer = plain.1 - 1;
    let marked = module(2, &[ins(71, &[pointer, 5300])], &plain);
    assert!(ubo_rows(&marked).is_none(), "a decorated pointer");
    let fixed = one(&|b, _| {
        let p = b.get(65, POINTER, &[VAR, MEMBER, NUMBERS + 2, NUMBERS + 1]);
        b.get(61, F32, &[p]);
    });
    assert!(
        ubo_rows(&module(2, &[], &fixed)).is_none(),
        "a constant address"
    );
    // `d & 3` of another address than the row's
    let two = one(&|b, at| {
        let (d, e) = (
            b.binary(194, at, NUMBERS + 2),
            b.binary(194, INDEX, NUMBERS + 2),
        );
        let (row, component) = (b.binary(194, d, NUMBERS + 2), b.binary(199, e, NUMBERS + 3));
        let p = b.get(65, POINTER, &[VAR, MEMBER, row, component]);
        b.get(61, F32, &[p]);
    });
    assert!(ubo_rows(&module(2, &[], &two)).is_none(), "two addresses");
}

#[test]
fn what_is_no_module_is_refused() {
    let mut b = Body::new();
    let bytes = b.bytes(48, NUMBERS);
    b.read(bytes, 0);
    let m = module(2, &[], &b);
    assert!(ubo_rows(&[]).is_none());
    assert!(ubo_rows(&m[..m.len() - 3]).is_none());
    let mut huge = m.clone();
    huge[3] = 0x40_0000;
    assert!(ubo_rows(&huge).is_none());
    let mut low = m;
    low[3] = 200;
    assert!(ubo_rows(&low).is_none());
}
