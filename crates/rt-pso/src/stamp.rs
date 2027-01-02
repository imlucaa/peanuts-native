// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Each pipeline cache has a .lib stamp. Its first line is the 16-digit hex
//! library ID, also readable by legacy hosts. A missing or truncated table
//! still identifies the library. The remaining lines are:
//!
//! ```text
//! keep 1 dead <stale count> shaders <n>
//! <16-digit hex shader key> <16-digit hex entry hash>   (n rows, sorted by key)
//! pipelines <m>
//! <16-digit hex name> <16-digit hex words> <0 or 1>     (m rows, sorted)
//! ```
//!
//! The pipeline rows ([`Copied`]) find what the shader rows cannot: the engine edits modules before the driver sees them,
//! so an engine update, a kit or a switch leaves old pipelines in the file although the library is the same. An older host
//! stops reading before them.
//!
//! Vulkan matches the module and pipeline state, so stale pipelines waste
//! space without matching changed shaders. Drivers such as Turnip can upload
//! every cached shader on load. Across updates, DM_VK_PCACHE_KEEP limits the
//! accumulated stale count as a percentage of the surviving entries.
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnStampEntry {
    pub key: u64,
    pub hash: u64,
}

/// A pipeline the file holds: its name (the game's shaders and the state, the same at every start), the modules the driver
/// was given for it, and whether later runs gave it others, so that this copy is never used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Copied {
    pub name: u64,
    pub words: u64,
    pub old: bool,
}

/// Old copies that take less than this of the file are not worth making its pipelines again.
const LEAST_WASTE: u128 = 32 << 20;

#[derive(Default)]
pub struct Stamp {
    /// The library, 0: no stamp.
    pub lib: u64,
    /// Whether it lists its shaders.
    pub table: bool,
    pub dead: u64,
    /// Sorted by key.
    pub entries: Vec<PnStampEntry>,
    /// Sorted; empty in the stamp of a host that did not list them.
    pub copies: Vec<Copied>,
}

impl Stamp {
    /// How many of the file's pipelines are in use, and how many are old copies.
    pub fn counts(&self) -> (usize, usize) {
        let old = self.copies.iter().filter(|c| c.old).count();
        (self.copies.len() - old, old)
    }

    /// Whether a file of `bytes` is better started over: its old copies are more than `pct` percent of the pipelines in
    /// use and take, by their number, at least [`LEAST_WASTE`]. The bytes they take.
    pub fn outgrown(&self, bytes: usize, pct: i32) -> Option<usize> {
        let (used, old) = self.counts();
        let (used, old, pct) = (used as u128, old as u128, pct.max(0) as u128);
        let waste = bytes as u128 * old / (used + old).max(1);
        (old * 100 > used * pct && waste >= LEAST_WASTE).then_some(waste as usize)
    }
}

/// The file's pipelines after a run that made `run` (name and words): those, and of `kept` what the run did not make. Such a
/// copy is old if the run made its pipeline with other modules, and in use again once a run makes it with these.
pub fn copied(kept: &[Copied], run: &BTreeSet<(u64, u64)>) -> Vec<Copied> {
    let made = |name| run.range((name, 0)..=(name, u64::MAX)).next().is_some();
    let now = run.iter().map(|&(name, words)| Copied {
        name,
        words,
        old: false,
    });
    let before = kept.iter().filter(|c| !run.contains(&(c.name, c.words)));
    let mut all: Vec<Copied> = now
        .chain(before.map(|c| Copied {
            old: c.old || made(c.name),
            ..*c
        }))
        .collect();
    all.sort_unstable();
    all
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decision {
    Same,
    Carried,
    Unverified,
    NoStamp,
    Stale,
    Off,
}

impl Decision {
    pub fn reads(self) -> bool {
        matches!(self, Self::Same | Self::Carried | Self::Unverified)
    }
}

fn hex(s: &str) -> Option<u64> {
    (s.len() <= 16 && !s.starts_with('+'))
        .then(|| u64::from_str_radix(s, 16).ok())
        .flatten()
}

/// The pipeline rows after the shaders'; none of a list that is cut short or damaged.
fn pipelines<'a>(mut lines: impl Iterator<Item = &'a str>, most: usize) -> Option<Vec<Copied>> {
    let n: usize = lines.next()?.strip_prefix("pipelines ")?.parse().ok()?;
    if n > most {
        return None;
    }
    let mut all = Vec::new();
    all.try_reserve_exact(n).ok()?;
    for _ in 0..n {
        let mut fields = lines.next()?.split_ascii_whitespace();
        let (name, words) = (hex(fields.next()?)?, hex(fields.next()?)?);
        let old = match fields.next()? {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        if fields.next().is_some() {
            return None;
        }
        all.push(Copied { name, words, old });
    }
    all.sort_unstable();
    all.dedup_by_key(|c| (c.name, c.words));
    Some(all)
}

fn table(bytes: &[u8]) -> Option<(u64, Vec<PnStampEntry>, Vec<Copied>)> {
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    let (dead, n) = lines
        .next()?
        .strip_prefix("keep 1 dead ")?
        .split_once(" shaders ")?;
    let dead = dead.parse().ok()?;
    let n: usize = n.parse().ok()?;
    // Even a pair of single hex digits needs a separator and a line break.
    if n > 1 << 24 || n > bytes.len() / 4 {
        return None;
    }
    let mut entries = Vec::new();
    for _ in 0..n {
        let mut fields = lines.next()?.split_ascii_whitespace();
        let key = hex(fields.next()?)?;
        let hash = hex(fields.next()?)?;
        if hash == 0 || fields.next().is_some() {
            return None;
        }
        entries.try_reserve(1).ok()?;
        entries.push(PnStampEntry { key, hash });
    }
    entries.sort_unstable_by_key(|e| e.key);
    entries.dedup_by_key(|e| e.key);
    let copies = pipelines(lines, bytes.len() / 6).unwrap_or_default();
    Some((dead, entries, copies))
}

fn parse(bytes: &[u8]) -> Stamp {
    let mut parts = bytes.splitn(2, |b| *b == b'\n');
    let mut stamp = Stamp::default();
    let Some(lib) = parts
        .next()
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| hex(s.trim()))
    else {
        return stamp;
    };
    stamp.lib = lib;
    if let Some((dead, entries, copies)) = parts.next().and_then(table) {
        (stamp.table, stamp.dead) = (true, dead);
        (stamp.entries, stamp.copies) = (entries, copies);
    }
    stamp
}

/// The stamp at `path`, an empty one if there is none.
pub fn load(path: &Path) -> Stamp {
    let read = || {
        let mut file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        if len == 0 || len >= 64 << 20 {
            return None;
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len as usize).ok()?;
        data.resize(len as usize, 0);
        file.read_exact(&mut data).ok()?;
        Some(parse(&data))
    };
    read().unwrap_or_default()
}

/// What a run of the library `cur` does with the file stamped `old`: `out` takes what it keeps. Also the number of
/// `old`'s shaders that are the same in `cur`, by their hashes there, and of the others.
pub fn decide(
    old: &Stamp,
    cur: u64,
    pct: i32,
    mut hash: impl FnMut(u64) -> u64,
    out: &mut Stamp,
) -> (Decision, usize, usize) {
    *out = Stamp {
        lib: cur,
        table: true,
        ..Stamp::default()
    };
    let same = old.lib == cur;
    if old.lib == 0 {
        return (Decision::NoStamp, 0, 0);
    }
    if !same {
        if pct <= 0 {
            return (Decision::Off, 0, 0);
        }
        if !old.table {
            return (Decision::Unverified, 0, 0);
        }
    }
    let mut kept = Vec::new();
    if kept.try_reserve_exact(old.entries.len()).is_err() {
        // The blob is still valid for the same library without its optional table.
        if same {
            out.dead = old.dead;
            return (Decision::Same, 0, 0);
        }
        return (Decision::Stale, 0, 0);
    }
    let stays = |e: &&PnStampEntry| same || e.hash != 0 && hash(e.key) == e.hash;
    kept.extend(old.entries.iter().filter(stays));
    let (live, changed) = (kept.len(), old.entries.len() - kept.len());
    let dead = old.dead.saturating_add(changed as u64);
    if !same && (live == 0 || u128::from(dead) * 100 > live as u128 * pct as u128) {
        return (Decision::Stale, live, changed);
    }
    (out.dead, out.entries) = (dead, kept);
    out.copies.clone_from(&old.copies);
    let decision = if same {
        Decision::Same
    } else {
        Decision::Carried
    };
    (decision, live, changed)
}

/// The text of a stamp of `kept`'s entries and this run's, which replace them, and of the pipelines it `made` ([`copied`]).
pub fn format(
    lib: u64,
    kept: &Stamp,
    run: &[PnStampEntry],
    made: &BTreeSet<(u64, u64)>,
) -> Option<Vec<u8>> {
    let mut all: Vec<&PnStampEntry> = Vec::new();
    all.try_reserve_exact(run.len() + kept.entries.len()).ok()?;
    all.extend(run.iter().chain(&kept.entries));
    // A current entry replaces an older one even if its zero hash removes the key.
    all.sort_by_key(|e| e.key);
    all.dedup_by_key(|e| e.key);
    all.retain(|e| e.hash != 0);
    let head = format!(
        "{lib:016x}\nkeep 1 dead {} shaders {}\n",
        kept.dead,
        all.len()
    );
    let copies = copied(&kept.copies, made);
    let mut text = Vec::new();
    text.try_reserve_exact(head.len() + all.len() * 34 + 32 + copies.len() * 36)
        .ok()?;
    text.extend(head.bytes());
    for e in all {
        text.extend(format!("{:016x} {:016x}\n", e.key, e.hash).bytes());
    }
    if !copies.is_empty() {
        text.extend(format!("pipelines {}\n", copies.len()).bytes());
    }
    for c in copies {
        let old = u8::from(c.old);
        text.extend(format!("{:016x} {:016x} {old}\n", c.name, c.words).bytes());
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(list: &[(u64, u64)]) -> Vec<PnStampEntry> {
        list.iter()
            .map(|&(key, hash)| PnStampEntry { key, hash })
            .collect()
    }

    /// `lib`'s stamp after a run that kept `kept` and made `run`, as the next run reads it.
    fn save(lib: u64, kept: &Stamp, run: &[PnStampEntry]) -> Stamp {
        parse(&format(lib, kept, run, &BTreeSet::new()).unwrap())
    }

    #[test]
    fn parses_what_older_hosts_wrote_too() {
        let read = |text: &str| {
            let s = parse(text.as_bytes());
            (s.lib, s.table, s.dead, s.entries)
        };
        let library = |lib| (lib, false, 0, Vec::new());
        assert_eq!(read(""), library(0));
        assert_eq!(read("not a stamp\n"), library(0));
        assert_eq!(read("72c5210a46e5abcd\n"), library(0x72c5210a46e5abcd));
        assert_eq!(
            read("aa\nkeep 1 dead 3 shaders 2\n2 b2\n1 b1\n"),
            (0xaa, true, 3, entries(&[(1, 0xb1), (2, 0xb2)]))
        );
        // a list cut short, too long a count, a zero hash, no text
        for cut in ["3\n1 b1\n", "16777216\na b\n", "1\n1 0\n"] {
            let text = format!("ab\nkeep 1 dead 0 shaders {cut}");
            assert_eq!(read(&text), library(0xab));
        }
        assert_eq!(parse(b"ab\n\xff").lib, 0xab);
    }

    #[test]
    fn this_runs_entries_replace_the_kept() {
        let kept = Stamp {
            dead: 2,
            entries: entries(&[(1, 0x11), (3, 0x33), (5, 0x55)]),
            ..Stamp::default()
        };
        let text = format(
            7,
            &kept,
            &entries(&[(4, 0x44), (1, 0x1f), (5, 0), (2, 0x22)]),
            &BTreeSet::new(),
        )
        .unwrap();
        let mut want = String::from("0000000000000007\nkeep 1 dead 2 shaders 4\n");
        for (key, hash) in [(1, 0x1f), (2, 0x22), (3, 0x33), (4, 0x44)] {
            want += &format!("{key:016x} {hash:016x}\n");
        }
        assert_eq!(String::from_utf8(text).unwrap(), want);
    }

    /// The stamp after a run of library 7 that kept `kept` and made the pipelines `made`, as the next run reads it.
    fn after(kept: &Stamp, made: &[(u64, u64)]) -> Stamp {
        let made = made.iter().copied().collect();
        parse(&format(7, kept, &[], &made).unwrap())
    }

    fn listed(s: &Stamp) -> Vec<(u64, u64, bool)> {
        s.copies.iter().map(|c| (c.name, c.words, c.old)).collect()
    }

    #[test]
    fn a_pipeline_made_of_other_modules_leaves_an_old_copy() {
        let first = after(&Stamp::default(), &[(1, 0xa), (2, 0xa), (3, 0xa), (3, 0xb)]);
        assert_eq!(first.counts(), (4, 0));
        // 1 and 3 are made of other modules, 2 is not made in this run: nothing is known about it
        let second = after(&first, &[(1, 0xc), (3, 0xc)]);
        let want = [
            (1, 0xa, true),
            (1, 0xc, false),
            (2, 0xa, false),
            (3, 0xa, true),
            (3, 0xb, true),
            (3, 0xc, false),
        ];
        assert_eq!(listed(&second), want);
        // a run that makes nothing changes nothing
        assert_eq!(listed(&after(&second, &[])), want);
        // back to the modules of the first: its copies are in use again, those of the second are old
        let third = after(&second, &[(1, 0xa), (3, 0xa), (3, 0xb)]);
        let want = [
            (1, 0xa, false),
            (1, 0xc, true),
            (2, 0xa, false),
            (3, 0xa, false),
            (3, 0xb, false),
            (3, 0xc, true),
        ];
        assert_eq!(listed(&third), want);
    }

    #[test]
    fn a_file_is_started_over_for_enough_old_copies_only() {
        let of = |used: u64, old: u64| {
            let row = |name, old| Copied {
                name,
                words: 1,
                old,
            };
            let all = (0..used).map(|i| row(i, false));
            Stamp {
                copies: all.chain((0..old).map(|i| row(used + i, true))).collect(),
                ..Stamp::default()
            }
        };
        const MB: usize = 1 << 20;
        // (a stamp without pipelines says nothing)
        assert_eq!(of(0, 0).outgrown(900 * MB, 0), None);
        assert_eq!(of(100, 50).outgrown(900 * MB, 50), None);
        assert_eq!(of(100, 51).outgrown(151 * MB, 50), Some(51 * MB));
        assert_eq!(of(100, 51).outgrown(151 * MB, 60), None);
        // a small file costs little to carry
        assert_eq!(of(100, 100).outgrown(63 * MB, 50), None);
        assert_eq!(of(100, 100).outgrown(64 * MB, 50), Some(32 * MB));
        assert_eq!(of(0, 9).outgrown(64 * MB, 50), Some(64 * MB));
        assert_eq!(of(100, 50).outgrown(150 * MB, -1), Some(50 * MB));
    }

    #[test]
    fn a_damaged_list_of_pipelines_is_none() {
        let read = |rows: &str| {
            let s = parse(format!("7\nkeep 1 dead 0 shaders 1\n1 b1\n{rows}").as_bytes());
            assert_eq!((s.table, s.entries.len()), (true, 1), "{rows}");
            listed(&s)
        };
        assert_eq!(
            read("pipelines 2\n2 b 1\n1 a 0\n"),
            [(1, 0xa, false), (2, 0xb, true)]
        );
        for bad in [
            "",
            "pipelines 2\n1 a 0\n",
            "pipelines 1\n1 a 2\n",
            "pipelines 1\n1 a\n",
            "pipelines 1\n1 a 0 0\n",
            "pipelines 99999999999\n1 a 0\n",
            "pipes 1\n1 a 0\n",
        ] {
            assert_eq!(read(bad), [], "{bad}");
        }
    }

    #[test]
    fn another_library_keeps_the_list_of_pipelines() {
        let mut old = after(&Stamp::default(), &[(1, 0xa)]);
        old.entries = entries(&[(5, 0x55)]);
        let mut out = Stamp::default();
        let (d, ..) = decide(&old, 8, 50, |_| 0x55, &mut out);
        assert_eq!(
            (d, listed(&out)),
            (Decision::Carried, vec![(1, 0xa, false)])
        );
        let (d, ..) = decide(&old, 8, 50, |_| 0x66, &mut out);
        assert_eq!((d, listed(&out)), (Decision::Stale, vec![]));
    }

    #[test]
    fn retention_across_updates() {
        use Decision::*;
        // B is A made again, C changes two of its shaders and drops one, D changes three more
        let a = entries(&(0..10).map(|i| (0x100 + i, 0xa00 + i)).collect::<Vec<_>>());
        let mut c = a[..9].to_vec();
        (c[0].hash, c[1].hash) = (0xc00, 0xc01);
        let mut d = c.clone();
        (d[2].hash, d[3].hash, d[4].hash) = (0xd02, 0xd03, 0xd04);
        let run = |old: &Stamp, cur, pct, library: &[PnStampEntry]| {
            let hash = |k| library.iter().find(|e| e.key == k).map_or(0, |e| e.hash);
            let mut out = Stamp::default();
            let (decision, live, changed) = decide(old, cur, pct, hash, &mut out);
            ((decision, live, changed, out.dead, out.entries.len()), out)
        };
        let sa = save(0xa, &Stamp::default(), &a);
        assert_eq!(run(&sa, 0xa, 50, &a).0, (Same, 10, 0, 0, 10));
        let (did, out) = run(&sa, 0xb, 50, &a);
        assert_eq!(did, (Carried, 10, 0, 0, 10));
        let sb = save(0xb, &out, &a);
        let (did, out) = run(&sb, 0xc, 50, &c);
        assert_eq!(did, (Carried, 7, 3, 3, 7));
        assert_eq!(out.entries, a[2..9]);
        let sc = save(0xc, &out, &c);
        assert_eq!((sc.dead, &sc.entries), (3, &c));
        assert_eq!(run(&sc, 0xc, 50, &c).0, (Same, 9, 0, 3, 9));
        // six stale against six live: over 50 %, not over 100 %
        assert_eq!(run(&sc, 0xd, 50, &d).0, (Stale, 6, 3, 0, 0));
        assert_eq!(run(&sc, 0xd, 100, &d).0, (Carried, 6, 3, 6, 6));
        assert_eq!(run(&sb, 0xe, 50, &[]).0, (Stale, 0, 10, 0, 0));
        // off, a stamp without a list, none
        assert_eq!(run(&sb, 0xc, 0, &c).0, (Off, 0, 0, 0, 0));
        assert_eq!(run(&sb, 0xb, 0, &a).0, (Same, 10, 0, 0, 10));
        let old = parse(b"a\n");
        assert_eq!(run(&old, 0xb, 50, &a).0, (Unverified, 0, 0, 0, 0));
        assert_eq!(run(&old, 0xa, 50, &a).0, (Same, 0, 0, 0, 0));
        assert_eq!(run(&parse(b""), 0xb, 50, &a).0, (NoStamp, 0, 0, 0, 0));
        assert!([Same, Carried, Unverified].iter().all(|d| d.reads()));
        assert!([NoStamp, Stale, Off].iter().all(|d| !d.reads()));
        // the counts do not wrap
        for (dead, n) in [(u64::MAX, 2), (1 << 62, 1)] {
            let old = Stamp {
                lib: 1,
                table: true,
                dead,
                entries: entries(&[(1, 1), (2, 2)][..n]),
                copies: Vec::new(),
            };
            assert_eq!(
                run(&old, 2, 50, &entries(&[(1, 1)])).0,
                (Stale, 1, n - 1, 0, 0)
            );
        }
    }

    #[test]
    fn file_size_limit_is_exclusive() {
        let path = std::env::temp_dir().join(format!("pn-stamp-{}.lib", std::process::id()));
        std::fs::write(&path, "ab\n").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        assert_eq!(load(&path).lib, 0xab);
        file.set_len(64 << 20).unwrap();
        assert_eq!(load(&path).lib, 0);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }
}
