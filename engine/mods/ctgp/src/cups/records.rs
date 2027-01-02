// SPDX-License-Identifier: GPL-3.0-only
//! The records, ghosts and trophies of the extra tracks and cups, which the game's save has no room
//! for, and the file in the player's save they are kept in.
//!
//! A user's block in the save has tables of 96 entries: time trial records of 0x1a0 bytes, and the
//! ghost list's of 0x5c. An extra track's entry is the host's, one block for each table the game reads.
//! It starts as a copy of the table's first empty entry, or of its stand-in's, emptied: never another
//! track's record or ghost name. The game keeps the ghosts only and makes the records of them
//! ([`Records::rebuild`]), and so does the file.
//!
//! An extra cup's Grand Prix stars and trophies are such an entry too, of the cup's first track. The
//! game took a save with a byte in one of their places as damaged and started a new one.

use std::cell::Cell;
use std::fs;
use std::io;
use std::path::Path;
use std::ptr;
use std::slice;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};

use super::table::{BASE_CUPS, MAX_TRACKS, Table, Track};
use crate::gate::{Regs, get, put, rd};
use crate::host;

/// The entries of a table of the game's.
pub const TABLE: u64 = 96;
// The entries' sizes
pub const RECORD: u64 = 0x1a0;
const GHOST: u64 = 0x5c;
const TROPHIES: u64 = 0x188;

const MAX_BLOCKS: usize = 32;
const FILE: &str = "peanuts_extra_cups.bin";
const MAGIC: &[u8] = b"PNXCUPS1";
const MAX_SAVED: usize = 4096;
const MAX_SAVED_SIZE: usize = 0x200;

// The save object ([`save`])
const SAVE_CHAIN: u64 = 0x12fb388;
const SAVE_GHOSTS: u64 = 0x160;
const SAVE_USERS: u64 = 0xf8; // eight user objects, each with its block at 0x188
const USER_BLOCK: u64 = 0x188;
const USER_SIZE: u64 = 0x16c00;
const USER_RECORDS: u64 = 0x530; // in a block: the 150cc table, and CLASS_SIZE after it the 200cc one
const CLASS_SIZE: u64 = 0x9c00;
const STAFF_RECORDS: u64 = 0xb6530;
// The ghost menu's copies on its stack (main+0x4a5c48)
const MENU_USER: u64 = 0x13900;
const MENU_STAFF: u64 = 0xd0;
/// In a user's block: a byte at class * 0x20 + cup, the trophies 0x100 after the stars.
const STARS: u64 = 0x588;

pub struct Records {
    blocks: Mutex<Blocks>,
    /// The save's table a user's records were read from last, the 150cc one.
    user_table: AtomicU64,
    /// The file was there: it stays so, as a commit on another thread moves it aside for a moment.
    file_seen: AtomicBool,
}

struct Blocks {
    blocks: Vec<Block>,
    /// The file's entries, read when the first entry is made.
    saved: Option<Vec<Saved>>,
}

/// The extra tracks' entries of one table. The game holds pointers into it, so it is never freed.
struct Block {
    table: u64,
    size: u64,
    entries: u64,
    made: [bool; MAX_TRACKS],
}

impl Block {
    fn entry(&self, k: usize) -> u64 {
        self.entries + k as u64 * self.size
    }

    /// An entry as bytes.
    ///
    /// # Safety
    /// Under the lock, one at a time; the game writes an entry only on the thread that asked for it.
    unsafe fn bytes(&mut self, k: usize) -> &mut [u8] {
        // SAFETY: a block has MAX_TRACKS entries.
        unsafe { slice::from_raw_parts_mut(self.entry(k) as *mut u8, self.size as usize) }
    }
}

/// What finds an entry again in another run: its table's place in the save and its track's folder.
#[derive(Clone, Copy, PartialEq)]
struct Key {
    size: u16,
    kind: u8, // 1 a ghost, 2 trophies
    /// From the ghost list's start, or the user.
    place: u32,
    folder: [u8; 32],
}

/// An entry in the file. A word that points into the entry or into main is kept relative to it.
struct Saved {
    key: Key,
    data: Vec<u8>,
    tags: Vec<u8>, // one a word: 0 as it is, 1 in the entry, 2 in main
}

/// The save object, as main+0x8aceb4 returns it.
fn save() -> u64 {
    let main = host::main().start;
    if main == 0 {
        return 0;
    }
    let next = |at: u64, offset| if at != 0 { at + offset } else { 0 };
    // SAFETY: each is 0 or an object of the game's.
    unsafe {
        let p = rd(next(rd(rd(main + SAVE_CHAIN)), 0x28));
        rd(next(rd(next(p, 0x190)), 0x810))
    }
}

/// Which kept table it is, if it is one: its kind and place ([`Key`]).
///
/// # Safety
/// `save` is 0 or the save object.
unsafe fn place(save: u64, table: u64, size: u64) -> Option<(u8, u32)> {
    if save == 0 || table == 0 {
        return None;
    }
    // SAFETY: the save's own objects.
    unsafe {
        match size {
            GHOST => {
                let lists = rd(save + SAVE_GHOSTS);
                let list = if lists != 0 { rd(lists + 0x188) } else { 0 };
                let place = table.checked_sub(list).filter(|_| list != 0)?;
                Some((1, place.try_into().ok()?))
            }
            TROPHIES => (0..8)
                .find(|&user| {
                    let user = rd(save + SAVE_USERS + 8 * u64::from(user));
                    user != 0 && rd(user + USER_BLOCK) == table
                })
                .map(|user| (2, user)),
            _ => None,
        }
    }
}

fn key((kind, place): (u8, u32), size: u64, track: &Track) -> Key {
    let mut folder = [0; 32];
    let name = track.folder.as_bytes();
    folder[..name.len()].copy_from_slice(name);
    Key {
        size: size as u16,
        kind,
        place,
        folder,
    }
}

/// Changes each word of an entry that `change` has another value for.
fn relocate(entry: &mut [u8], mut change: impl FnMut(usize, u64) -> Option<u64>) {
    for (i, bytes) in entry.chunks_exact_mut(8).enumerate() {
        let word = u64::from_le_bytes(bytes.as_ref().try_into().expect("8 bytes"));
        if let Some(word) = change(i, word) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
    }
}

/// A new entry for an extra track, from the table's.
///
/// # Safety
/// The game's table is at `table`.
unsafe fn make(entry: &mut [u8], table: u64, standin: i32) {
    let size = entry.len() as u64;
    if size == TROPHIES {
        entry.fill(0); // nothing won yet
        return;
    }
    // where an empty entry has -1
    let mark = match size {
        RECORD => Some(0xc),
        GHOST => Some(0),
        _ => None,
    };
    let at = |place: u64| table + place * size;
    let empty = mark.and_then(|mark| {
        // SAFETY: the table's own entries.
        (0..TABLE)
            .map(at)
            .find(|from| unsafe { get::<i32>(from + mark) } == -1)
    });
    // a record's place is its track's ID less 16, or 27 from the first Booster track (75)
    let place = if standin < 75 {
        standin - 16
    } else {
        standin - 27
    };
    let from = empty.unwrap_or(at(place as u64));
    // SAFETY: as above.
    unsafe { ptr::copy_nonoverlapping(from as *const u8, entry.as_mut_ptr(), entry.len()) };
    let to = entry.as_ptr() as u64;
    relocate(entry, |_, word| {
        (from..from + size)
            .contains(&word)
            .then(|| word - from + to)
    });
    if let (None, Some(mark)) = (empty, mark) {
        entry[mark as usize..][..4].fill(0xff);
        if size == RECORD {
            // the ghost's file name: the buffer of a sead string
            let name = u64::from_le_bytes(entry[0x88..0x90].try_into().expect("8 bytes"));
            if let Some(name) = entry.get_mut(name.wrapping_sub(to) as usize) {
                *name = 0;
            }
        }
    }
}

impl Saved {
    fn pack(key: Key, entry: &[u8]) -> Self {
        let main = host::main();
        let at = entry.as_ptr() as u64;
        let (mut data, mut tags) = (entry.to_vec(), vec![0; entry.len().div_ceil(8)]);
        relocate(&mut data, |i, word| {
            if (at..at + entry.len() as u64).contains(&word) {
                tags[i] = 1;
                Some(word - at)
            } else if main.contains(&word) {
                tags[i] = 2;
                Some(word - main.start)
            } else {
                None
            }
        });
        Self { key, data, tags }
    }

    fn unpack(&self, entry: &mut [u8]) {
        let bases = [0, entry.as_ptr() as u64, host::main().start];
        entry.copy_from_slice(&self.data);
        relocate(entry, |i, word| {
            Some(word.wrapping_add(*bases.get(usize::from(self.tags[i]))?))
        });
    }

    /// A ghost's file (sg or fg and its position) is there. The game drops its own entries without one
    /// at boot (main+0x8a3fd0).
    fn ghost_there(&self) -> bool {
        let n = i32::from_le_bytes(self.data[..4].try_into().expect("4 bytes"));
        let class = if self.key.place != 0 { 'f' } else { 's' };
        n < 0
            || host::env(c"DM_SAVE")
                .is_none_or(|dir| Path::new(&format!("{dir}/{class}g{n:02}.dat")).exists())
    }

    fn read(file: &mut &[u8]) -> Option<Self> {
        let mut take = |n| {
            let (taken, rest) = file.split_at_checked(n)?;
            *file = rest;
            Some(taken)
        };
        let size = u16::from_le_bytes(take(2)?.try_into().ok()?);
        let kind = take(2)?[0];
        let place = u32::from_le_bytes(take(4)?.try_into().ok()?);
        let folder = take(32)?.try_into().ok()?;
        let n = usize::from(size);
        if n == 0 || n > MAX_SAVED_SIZE {
            return None;
        }
        Some(Self {
            key: Key {
                size,
                kind,
                place,
                folder,
            },
            data: take(n)?.to_vec(),
            tags: take(n.div_ceil(8))?.to_vec(),
        })
    }

    fn write(&self, file: &mut Vec<u8>) {
        file.extend(self.key.size.to_le_bytes());
        file.extend([self.key.kind, 0]);
        file.extend(self.key.place.to_le_bytes());
        file.extend(self.key.folder);
        file.extend(&self.data);
        file.extend(&self.tags);
    }
}

/// The file of the save as committed. A damaged one is left out whole.
fn read_file() -> Vec<Saved> {
    let Some(dir) = host::env(c"DM_SAVE") else {
        return Vec::new();
    };
    let path = format!("{dir}/{FILE}");
    let Ok(file) = fs::read(&path) else {
        return Vec::new();
    };
    let head = file
        .strip_prefix(MAGIC)
        .and_then(|rest| rest.split_first_chunk());
    let (count, mut rest) = match head {
        Some((count, rest)) if u32::from_le_bytes(*count) <= MAX_SAVED as u32 => {
            (u32::from_le_bytes(*count), rest)
        }
        _ => {
            host::log(&format!(
                "[RED] mk8 cups: {path} is not a records file: left out"
            ));
            return Vec::new();
        }
    };
    let mut saved = Vec::new();
    for i in 0..count {
        let Some(entry) = Saved::read(&mut rest) else {
            host::log(&format!(
                "[RED] mk8 cups: {path} is cut short at entry {i}: left out"
            ));
            return Vec::new();
        };
        saved.push(entry);
    }
    host::log(&format!(
        "mk8 cups: {count} extra track records from {path}"
    ));
    saved
}

fn write_file(path: &str, saved: &[Saved]) -> io::Result<()> {
    let mut file = MAGIC.to_vec();
    file.extend((saved.len() as u32).to_le_bytes());
    for entry in saved {
        entry.write(&mut file);
    }
    let new = format!("{path}.tmp");
    fs::write(&new, file)
        .and_then(|()| fs::rename(&new, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&new);
        })
}

/// Where the thread's fill of the records is ([`Records::rebuild`]).
#[derive(Default)]
struct Fill {
    next: Cell<usize>,
    records: Cell<u64>,
    ghosts: Cell<u64>,
}
thread_local! { static FILL: Fill = Fill::default(); }

impl Records {
    pub const fn new() -> Self {
        Self {
            blocks: Mutex::new(Blocks {
                blocks: Vec::new(),
                saved: None,
            }),
            user_table: AtomicU64::new(0),
            file_seen: AtomicBool::new(false),
        }
    }

    /// Where a table of records the game reads really is, and what the address it uses lacks.
    ///
    /// The game also reads a record through an address without the user block's 0x530 (main+0x8a518c
    /// has it in its loads), and the ghost menu through copies on its stack (its sp is `sp`) of the
    /// user's tables and the staff ghosts'.
    ///
    /// # Safety
    /// The guest's main module is 4.0.1's.
    pub unsafe fn records_table(&self, table: u64, sp: u64) -> (u64, u64) {
        let save = save();
        if save == 0 {
            return (table, 0);
        }
        let is_class = |at| at == 0 || at == CLASS_SIZE;
        let in_save = table.wrapping_sub(save);
        if in_save < 8 * USER_SIZE {
            let lacks = if is_class(in_save % USER_SIZE) {
                USER_RECORDS
            } else {
                0
            };
            let class = (in_save + lacks).wrapping_sub(USER_RECORDS) % USER_SIZE;
            if is_class(class) {
                self.user_table.store(table + lacks - class, Relaxed);
            }
            return (table + lacks, lacks);
        }
        let staff = table.wrapping_sub(sp + MENU_STAFF);
        if is_class(staff) {
            return (save + STAFF_RECORDS + staff, 0);
        }
        let class = table.wrapping_sub(sp + MENU_USER);
        match self.user_table.load(Relaxed) {
            user if user != 0 && is_class(class) => (user + class, 0),
            _ => (table, 0),
        }
    }

    /// The entry of extra track `k` for a table of the game's; 0 when there is no room for its block.
    ///
    /// # Safety
    /// The game's table, of entries of `size`, is at `table`.
    pub unsafe fn entry(&self, cups: &Table, table: u64, size: u64, k: usize) -> u64 {
        let mut guard = self.blocks.lock().unwrap();
        let Blocks { blocks, saved } = &mut *guard;
        let known = blocks
            .iter()
            .position(|b| (b.table, b.size) == (table, size));
        let b = known.unwrap_or(blocks.len());
        if b == MAX_BLOCKS {
            return 0;
        }
        if b == blocks.len() {
            let words = MAX_TRACKS * (size as usize).div_ceil(16);
            let entries = Box::leak(vec![0u128; words].into_boxed_slice());
            blocks.push(Block {
                table,
                size,
                entries: entries.as_mut_ptr() as u64,
                made: [false; MAX_TRACKS],
            });
            host::log(&format!(
                "mk8 cups: track records at {table:#x} (stride {size:#x}): extra tracks' entries in the host's table {b}"
            ));
        }
        let block = &mut blocks[b];
        if !block.made[k] {
            let track = &cups.tracks[k];
            let saved = saved.get_or_insert_with(read_file);
            // SAFETY: the save the game reads, its table and this entry of ours.
            unsafe {
                let key = place(save(), table, size).map(|place| key(place, size, track));
                let kept = saved.iter().find(|s| Some(s.key) == key);
                let entry = block.bytes(k);
                match kept {
                    Some(s) if size != GHOST || s.ghost_there() => s.unpack(entry),
                    _ => make(entry, table, track.standin),
                }
            }
            block.made[k] = true;
        }
        block.entry(k)
    }

    /// The game emptied a user's two tables of records (main+0x8ddab0), before it fills them: what
    /// main+0x86ec70 writes into an entry, for the extra tracks'.
    pub fn reset(&self, table: u64) {
        for block in &self.blocks.lock().unwrap().blocks {
            if block.size == RECORD && [table, table + CLASS_SIZE].contains(&block.table) {
                for k in (0..MAX_TRACKS).filter(|&k| block.made[k]) {
                    // SAFETY: an entry of ours.
                    unsafe { put(block.entry(k), [-1, -1, -1, -1, 0, 4, 2i32]) };
                }
            }
        }
    }

    /// The end of the loop that fills a user's records from the ghost list, 96 a class
    /// (main+0x8ddd34), before its `add x26, x26, #0x5c`: x25 is the next record + 0x198, x26 this
    /// ghost + 0x2c, x24 the entries left. After the game's last comes a pass for each extra track with
    /// a ghost.
    ///
    /// # Safety
    /// The gate is at that loop.
    pub unsafe fn rebuild(&self, cups: &Table, regs: &mut Regs) {
        if regs[24] != 0 {
            return;
        }
        FILL.with(|fill| {
            if fill.next.get() == 0 {
                fill.records.set(regs[25] - 0x198 - CLASS_SIZE);
                fill.ghosts.set(regs[26] - 0x2c - (TABLE - 1) * GHOST);
            }
            for k in fill.next.get()..cups.tracks.len() {
                // SAFETY: the two tables the loop went over.
                unsafe {
                    let ghost = self.entry(cups, fill.ghosts.get(), GHOST, k);
                    if ghost == 0 || get::<i32>(ghost) < 0 {
                        continue;
                    }
                    let record = self.entry(cups, fill.records.get(), RECORD, k);
                    if record == 0 {
                        continue;
                    }
                    fill.next.set(k + 1);
                    (regs[24], regs[25], regs[26]) = (1, record + 0x198, ghost + 0x2c - GHOST);
                    return;
                }
            }
            fill.next.set(0);
        });
    }

    /// The save block an extra cup's trophies are read from and written to, at [`STARS`] and after: the
    /// host's entry, placed so that this hits it.
    ///
    /// # Safety
    /// As [`Self::entry`].
    pub unsafe fn trophy_block(&self, cups: &Table, block: u64, cup: usize) -> u64 {
        // no room for an entry: what is won is not kept
        static NONE: [AtomicU8; TROPHIES as usize] =
            [const { AtomicU8::new(0) }; TROPHIES as usize];
        // SAFETY: the caller's.
        let mut entry = unsafe { self.entry(cups, block, TROPHIES, 4 * cup) };
        if entry == 0 {
            NONE.iter().for_each(|byte| byte.store(0, Relaxed));
            entry = NONE.as_ptr() as u64;
        }
        entry - STARS - BASE_CUPS as u64 - cup as u64
    }

    /// Left out of the directory lists the game gets (host_os/fs.rs), as it deletes the files of its
    /// save it does not know at boot (main+0x8a3fd0): the records file, and with it the extra tracks'
    /// ghosts, sg or fg and three digits, of which the game reads two.
    pub fn hidden(&self, file: &[u8]) -> bool {
        if file == FILE.as_bytes() {
            return true;
        }
        let [b's' | b'f', b'g', digits @ .., b'.', b'd', b'a', b't'] = file else {
            return false;
        };
        if digits.len() != 3 || !digits.iter().all(u8::is_ascii_digit) {
            return false;
        }
        if host::env(c"DM_SAVE").is_some_and(|dir| Path::new(&format!("{dir}/{FILE}")).exists()) {
            self.file_seen.store(true, Relaxed);
        }
        self.file_seen.load(Relaxed)
    }

    /// Before a commit of the player's save, which then has the file too: the entries of this run in
    /// their kept form, and the others as they were read.
    pub fn commit(&self, cups: &Table, work_dir: &str) {
        let mut guard = self.blocks.lock().unwrap();
        let Blocks { blocks, saved } = &mut *guard;
        let saved = saved.get_or_insert_with(read_file);
        let save = save();
        let mut changed = false;
        for block in blocks {
            let size = block.size;
            // SAFETY: the save object.
            let Some(place) = (unsafe { place(save, block.table, size) }) else {
                continue;
            };
            for (k, track) in cups.tracks.iter().enumerate() {
                if !block.made[k] {
                    continue;
                }
                // SAFETY: an entry of ours.
                let entry =
                    unsafe { slice::from_raw_parts(block.entry(k) as *const u8, size as usize) };
                let key = key(place, size, track);
                match saved.iter().position(|s| s.key == key) {
                    Some(i) => saved[i] = Saved::pack(key, entry),
                    // no ghost, and none before
                    None if size == GHOST
                        && i32::from_le_bytes(entry[..4].try_into().unwrap()) < 0 =>
                    {
                        continue;
                    }
                    None if saved.len() < MAX_SAVED => saved.push(Saved::pack(key, entry)),
                    None => continue,
                }
                changed = true;
            }
        }
        if !changed {
            return;
        }
        let path = format!("{work_dir}/{FILE}");
        if let Err(why) = write_file(&path, saved) {
            host::log(&format!(
                "[RED] mk8 cups: could not write {path} ({why}): the extra tracks' records of this run are not saved"
            ));
        }
    }
}
