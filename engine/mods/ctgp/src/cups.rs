// SPDX-License-Identifier: GPL-3.0-only
//! The extra cups a mod adds to Mario Kart 8 Deluxe 4.0.1, behind the gate `OBS_MK8_CUPS`.
//!
//! The game has 25 cups (12 base, 12 Booster Course Pass, the battle cup) and 123 track IDs. An extra
//! cup is index 25 to 40, an extra track ID 123 and up, and both live in tables of the host's. The gate
//! computes the game's own value, or an extra cup's or track's; without a cups table every gate gives the
//! game's own. The Booster Course Pass is never touched: its cups keep the pass's answer.
//!
//! games/0100152000022000/patches.py says where each site is and why. The parameter's low four bits say
//! which one it is ([`mk8_cups_gate`]), then come registers of 5 bits each.

mod music;
mod records;
mod table;

use std::ffi::{CStr, c_char, c_int};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::gate::{GATE_SP, NZCV, Regs, Z, get, put, rd};
use crate::host;
use music::Music;
pub use music::{Line, SONG_LEN};
use records::{RECORD, Records, TABLE};
use table::{BASE_CUPS, BASE_IDS, Table};

const RACE_MAP: u64 = 0xc80;
const ARENA_MAP: u64 = 0x1058;
const SOUND_ID: u64 = 0x494;
const PAGE: i32 = 12;

struct Cups {
    /// Loaded once, at the first course object, main menu or fill of the records.
    table: OnceLock<Table>,
    /// The game's course object: the cup table, and the maps at [`RACE_MAP`] and [`ARENA_MAP`].
    course: AtomicU64,
    /// The cup select's page: 0 the base cups, 1 the pass's, 2 and up the extra cups'.
    page: AtomicU32,
    /// The next of the icon files to load ([`Self::preload_icon`]).
    icon: AtomicUsize,
    records: Records,
    music: Music,
}
static CUPS: Cups = Cups::new();

/// A register of the guest's.
fn reg(regs: &Regs, n: usize) -> u64 {
    if n == 18 { host::x18() } else { regs[n] }
}

impl Cups {
    const fn new() -> Self {
        Self {
            table: OnceLock::new(),
            course: AtomicU64::new(0),
            page: AtomicU32::new(0),
            icon: AtomicUsize::new(0),
            records: Records::new(),
            music: Music::new(),
        }
    }

    fn table(&self) -> &Table {
        static NONE: Table = Table::EMPTY;
        self.table.get().unwrap_or(&NONE)
    }

    fn load(&self) -> &Table {
        self.table.get_or_init(Table::load)
    }

    /// The extra cups' pages are there, but not in local wireless play with a console that may lack the
    /// mod: it has no track 123.
    ///
    /// Local wireless is on as host_os/coop.rs reads `DM_COOP`. Every plain start of the game has it on
    /// (Peanuts Local's ready start) and carries its mods' value, `DM_COOP_MODS`: only a console with the
    /// same one is let in, and it covers the cups table and every track file. Zero is also the value of a
    /// console without mods, which may then join (a `DM_COOP` typed by hand, without the launcher's value).
    fn pages(&self) -> bool {
        if self.table().cups.is_empty() {
            return false;
        }
        match host::env(c"DM_COOP").as_deref() {
            None | Some("" | "off" | "0") => true,
            Some(_) => host::env(c"DM_COOP_MODS").is_some_and(|mods| {
                mods.len() == 16
                    && mods.bytes().all(|b| b.is_ascii_hexdigit())
                    && mods.bytes().any(|b| b != b'0')
            }),
        }
    }

    /// The first extra cup of the page shown, if it is one of theirs.
    fn first_cup(&self) -> Option<i32> {
        let page = self.page.load(Relaxed) as i32;
        (page >= 2 && self.pages()).then(|| (page - 2) * PAGE)
    }

    /// `add xD, xB, xI, lsl #7`: a cup's entry. The game's check lets only the extra cups through, and any
    /// other out of range reads entry 0.
    fn cup_entry(&self, regs: &Regs, base: usize, index: usize) -> u64 {
        let (base, cup) = (regs[base], regs[index] as i64);
        match self.table().cup(cup) {
            Some(cup) if base == self.course.load(Relaxed) => cup.entry.as_ptr() as u64,
            _ => base.wrapping_add_signed(if cup < BASE_CUPS {
                cup.wrapping_mul(0x80)
            } else {
                0
            }),
        }
    }

    /// `add xD, xB, xI, lsl #3`, read at [`RACE_MAP`] or [`ARENA_MAP`]: a track's map entry.
    fn map_entry(&self, regs: &Regs, arena: bool, base: usize, index: usize) -> u64 {
        let (base, id) = (regs[base], regs[index] as i64);
        match self.table().track(id) {
            Some(track) if base == self.course.load(Relaxed) => {
                if arena {
                    track.arena_map.as_ptr() as u64 - ARENA_MAP
                } else {
                    track.race_map.as_ptr() as u64 - RACE_MAP
                }
            }
            _ => base.wrapping_add_signed(if id < BASE_IDS { id.wrapping_mul(8) } else { 0 }),
        }
    }

    /// An enum's name for index w19 above the game's last, where its answer is null: the track enum's (ID
    /// + 1) is the folder, the cup enum's (cup + 1, read for the Grand Prix's play report) the icon.
    fn enum_name(&self, regs: &Regs, of_cup: bool) -> u64 {
        let index = i64::from(regs[19] as i32) - 1;
        let name = if of_cup {
            self.table().cup(index).map(|cup| &cup.icon)
        } else {
            self.table().track(index).map(|track| &track.folder)
        };
        name.map_or(0, |name| name.as_ptr() as u64)
    }

    /// The cup select's pages (x19 its screen). The game has two, the base cups and the pass's, and a state
    /// for each; the extra cups' are further ones of the second.
    unsafe fn turn_page(&self, regs: &mut Regs, site: usize) {
        if !self.pages() {
            if site == 2 {
                regs[1] = 5;
            }
            return;
        }
        let table = self.table();
        let page = match site {
            // the page turns with the buttons in w20 (bit 11 L, else R or the cursor), from the first (0)
            // or from another (1); without the pass there is none of its cups
            0 | 1 => {
                let pages = 2 + table.cups.len().div_ceil(PAGE as usize) as u32;
                let step = if regs[20] >> 11 & 1 != 0 {
                    pages - 1
                } else {
                    1
                };
                let from = if site == 0 {
                    0
                } else {
                    self.page.load(Relaxed)
                };
                let to = (from + step) % pages;
                if to == 1 && !table.has_pass {
                    (to + step) % pages
                } else {
                    to
                }
            }
            // mov w1, #5, the state that turns back to the first page: 3, the one that turns to the second,
            // when another of its pages comes; then the screen's page byte is the second's again
            2 => {
                let another = self.page.load(Relaxed) != 0;
                regs[1] = if another { 3 } else { 5 };
                if another {
                    // SAFETY: the screen's own byte.
                    unsafe { put(regs[19] + 0x5a3, 1u8) };
                }
                return;
            }
            // the screen looks for the cup at [sp + 8], which is not on the page it shows: w8 12 makes it
            // fill the first page, anything else the second
            _ => {
                // SAFETY: the function's own stack.
                let cup = unsafe { get::<i32>(regs[GATE_SP] + 16 + 8) };
                let page = match table.cup(cup.into()) {
                    Some(_) => 2 + (cup - BASE_CUPS as i32) / PAGE,
                    None => (table.has_pass && (12..24).contains(&cup)).into(),
                };
                regs[8] = if page != 0 { 0 } else { 12 };
                page as u32
            }
        };
        self.page.store(page, Relaxed);
    }

    /// The end of the cup select's update (x19 its screen), every frame: `ldr x8, [x19, #0x1b0]` (its
    /// buttons' manager), `ldr w8, [x8, #0x30]` (the cursor's button), `str w8, [x19, #0x5a8]`, which
    /// `after` does.
    ///
    /// Before them is a `blr x8`. Where the cursor stands on a button without a cup (a page turned to the
    /// last one, which has empty places) it is the manager's cursor setter (main+0x8af3f4: player, button,
    /// 0, 1, 0) for a cup of that page, else a function that returns at once.
    unsafe fn cursor(&self, regs: &mut Regs, after: bool) {
        let screen = regs[19];
        // SAFETY: the screen's own fields, its manager's and its buttons'.
        unsafe {
            let manager = rd(screen + 0x1b0);
            let at: u32 = get(manager + 0x30);
            if after {
                put(screen + 0x5a8, at);
                regs[8] = at.into();
                return;
            }
            let last = self
                .first_cup()
                .map(|first| self.table().cups.len() as i32 - first - 1)
                .filter(|&last| last >= 0 && at < PAGE as u32)
                .filter(|_| {
                    let button = rd(screen + 0x4c0 + 8 * u64::from(at));
                    button != 0
                        && get::<i32>(button + 0x3d0) == -1
                        && get::<u32>(screen + 0x124) == 1 // the second page, at rest
                        && get::<u32>(screen + 0x1a8) >> 31 != 0
                });
            let Some(last) = last else {
                regs[8] = host::main().start + 0x8ade84;
                return;
            };
            let to = u64::from((at % 6).min(last as u32));
            regs[..6].copy_from_slice(&[manager, 0, to, 0, 1, 0]);
            regs[8] = host::main().start + 0x8af3f4;
        }
    }

    /// The cup of a button, and the records' sites, as no kind is left.
    unsafe fn button(&self, regs: &mut Regs, site: usize) {
        match site {
            // str w25, the second page's (12 to 23): an extra cup's, or none (-1) past the last
            0 => {
                if let Some(first) = self.first_cup() {
                    let cup = first + regs[25] as i32 - PAGE;
                    let there = cup < self.table().cups.len() as i32;
                    let cup = if there { BASE_CUPS as i32 + cup } else { -1 };
                    regs[25] = u64::from(cup as u32);
                }
            }
            // str w24, the first page's are filled
            1 => self.page.store(0, Relaxed),
            // A button without a cup is not shown, but its cursor is. The name of the pane the button keeps
            // when it is made (its icon with the cursor, N_CupIcon_00), and mov w1, #1, that pane shown for
            // the cup at [x20]
            2 => regs[8] = c"N_Btn_00".as_ptr() as u64,
            // SAFETY: the button's cup.
            3 => regs[1] = u64::from(unsafe { get::<i32>(regs[20]) } != -1),
            // the ghost list's first place, when it has no ghost at all
            4 => {
                if (regs[8] as i32) < 0 {
                    regs[8] = 0;
                }
            }
            5 => self.records.reset(regs[19]),
            // SAFETY: the gate's place. The first fill comes before the first course object.
            6 => unsafe { self.records.rebuild(self.load(), regs) },
            _ => {}
        }
    }

    /// `madd xA, xP, xS, xB`, a record's address (position, stride, table): position 96 and up is an extra
    /// track's, 107 + k for ID 123 + k.
    unsafe fn record(&self, regs: &Regs, place: usize, size: usize, table: usize) -> u64 {
        let (place, size) = (reg(regs, place) as i32, reg(regs, size) as i32);
        let at = reg(regs, table);
        let k = i64::from(place) + 16 - BASE_IDS;
        let extra = place >= TABLE as i32 && (0..self.table().tracks.len() as i64).contains(&k);
        if extra && (1..=0x10000).contains(&size) {
            let size = size as u64;
            // SAFETY: the table the replaced instruction goes into.
            unsafe {
                let (table, lacks) = if size == RECORD {
                    self.records.records_table(at, regs[GATE_SP] + 16)
                } else {
                    (at, 0)
                };
                let entry = self.records.entry(self.table(), table, size, k as usize);
                if entry != 0 {
                    return entry - lacks;
                }
            }
        }
        at.wrapping_add_signed(i64::from(place) * i64::from(size))
    }

    /// `ldr x2, [x8, x9, lsl #3]`: the cup icon's name (the race intro, Mario Kart TV) for the cup the game
    /// capped at 23, which is kept at [base + offset]: register `base` (31 the game's sp), 10 bits signed.
    unsafe fn icon_name(&self, regs: &Regs, base: usize, offset: u32) -> u64 {
        let base = if base == 31 {
            regs[GATE_SP] + 16
        } else {
            regs[base]
        };
        let offset = (offset << 22) as i32 >> 22;
        // SAFETY: the function's own stack, and the game's table of names.
        unsafe {
            let cup: i32 = get(base.wrapping_add_signed(offset.into()));
            match self.table().cup(cup.into()) {
                Some(cup) => cup.icon.as_ptr() as u64,
                None => get(regs[8] + regs[9] * 8),
            }
        }
    }

    /// A nop in the loop the cuts made of the last call of the race HUD's icon preload (main+0x50c6a8, also
    /// Mario Kart TV's). Each pass loads the next file: the game's own last one (x8 as the game set it), then
    /// the extra cups' icons, which the race intro and Mario Kart TV only find when loaded here. The arguments
    /// go where the game's call had them: x0 = x19, x1 = sp with {x20, path} (a sead::SafeString). Z set ends
    /// the loop.
    unsafe fn preload_icon(&self, regs: &mut Regs) {
        let next = self.icon.fetch_add(1, Relaxed);
        let mut files = self.table().cups.iter().flat_map(|cup| &cup.icon_files);
        let path = match next {
            0 => regs[8],
            n => files.nth(n - 1).map_or(0, |file| file.as_ptr() as u64),
        };
        if path == 0 {
            self.icon.store(0, Relaxed);
            regs[NZCV] = Z;
            return;
        }
        let sp = regs[GATE_SP] + 16;
        // SAFETY: the string of the game's own call is there.
        unsafe { put(sp, [regs[20], path]) };
        regs[0] = regs[19];
        regs[1] = sp;
        regs[NZCV] = 0;
    }

    /// The gate's handler.
    ///
    /// # Safety
    /// As [`mk8_cups_gate`].
    unsafe fn gate(&self, regs: &mut Regs, param: u32) {
        let r = |n: u32| (param >> (4 + 5 * n) & 31) as usize;
        let (r0, r1, r2, r3) = (r(0), r(1), r(2), r(3));
        // SAFETY: the registers of the instruction each stands for.
        unsafe {
            match param & 15 {
                // x0 = the course object; its constructor runs once, at the first menu
                0 => {
                    self.course.store(regs[0], Relaxed);
                    self.load();
                }
                1 => regs[r0] = self.cup_entry(regs, r1, r2),
                2 => regs[r0] = self.map_entry(regs, false, r1, r2),
                3 => regs[r0] = self.map_entry(regs, true, r1, r2),
                4 => regs[0] = self.enum_name(regs, r0 != 0),
                // the pass check's "none" (3) for cups beyond 23: an extra cup is there (0)
                5 => {
                    let cup = self.table().cup(get::<i32>(regs[1]).into());
                    regs[9] = if cup.is_some() { 0 } else { 3 };
                }
                // ldr w0, [x8, x9, lsl #2]: the cup's name label
                6 => {
                    let label = match self.table().cup(regs[9] as i64) {
                        Some(cup) => cup.label,
                        None => get(regs[8].wrapping_add(regs[9].wrapping_mul(4))),
                    };
                    regs[0] = label.into();
                }
                // ldr x20, [x8]: the course picture name of track [x21]
                7 => {
                    regs[20] = match self.table().track(get::<i32>(regs[21]).into()) {
                        Some(track) => track.picture.as_ptr() as u64,
                        None => get(regs[8]),
                    }
                }
                8 if r0 < 4 => self.turn_page(regs, r0),
                8 => self.cursor(regs, r0 == 5),
                9 => self.button(regs, r0),
                10 => regs[r0] = self.record(regs, r1, r2, r3),
                // cmp wN, #123 closing a loop over track IDs: the extra tracks too
                11 => {
                    let end = BASE_IDS as u32 + self.table().tracks.len() as u32;
                    regs[NZCV] = compare(regs[r0] as u32, end);
                }
                12 => regs[2] = self.icon_name(regs, r0, (r1 | r2 << 5) as u32),
                // ldr wD, [xB, #0x494]: the course sound's track ID, read for its per-track rows; an extra
                // track reads its stand-in's (its bank is a copy of that track's)
                13 => {
                    let id = get(regs[r1] + SOUND_ID);
                    regs[r0] = u64::from(self.sound_row(id) as u32);
                    self.music.start_race(id);
                }
                // str x0, [x19, #0x1e0]: the sound object of the row at 0x1d8. An extra track whose bank
                // lacks the row's sound gets none: drop the row too, as main+0x93114 checks it
                14 => {
                    put(regs[19] + 0x1e0, regs[0]);
                    let id: i32 = get(regs[19] + SOUND_ID);
                    if regs[0] == 0 && self.table().track(id.into()).is_some() {
                        put(regs[19] + 0x1d8, 0u64);
                    }
                }
                _ => self.preload_icon(regs),
            }
        }
    }

    fn sound_row(&self, id: i32) -> i32 {
        self.table()
            .track(id.into())
            .map_or(id, |track| track.standin)
    }
}

/// The flags of `cmp wA, wB`.
fn compare(a: u32, b: u32) -> u64 {
    let (r, borrow) = a.overflowing_sub(b);
    let (_, overflow) = (a as i32).overflowing_sub(b as i32);
    u64::from(r >> 31) << 31
        | u64::from(r == 0) << 30
        | u64::from(!borrow) << 29
        | u64::from(overflow) << 28
}

// ---- For the race HUD and the menus (src/hud.rs)

/// The main menu's text pane that says who made the port, and its label. The menu can come before the first
/// course object.
pub fn menu_text() -> Option<(&'static CStr, u32)> {
    let (pane, label) = CUPS.load().menu.as_ref()?;
    Some((pane, *label))
}

/// The track whose row of the sound parameters a track has. An extra track has none of its own, and the
/// default row has no music.
pub fn sound_row(id: i32) -> i32 {
    CUPS.sound_row(id)
}

/// The cup whose trophy pictures a cup shows: an extra cup has none of its own.
pub fn trophy_cup(cup: i32) -> i32 {
    match CUPS.table().cup(cup.into()) {
        Some(_) => cup - BASE_CUPS as i32,
        None => cup,
    }
}

/// The save block a cup's trophies are read from and written to.
///
/// # Safety
/// `block` is a user's block of the save.
pub unsafe fn trophy_block(block: u64, cup: i32) -> u64 {
    let table = CUPS.table();
    match table.cup(cup.into()) {
        // SAFETY: the caller's.
        Some(_) => unsafe {
            CUPS.records
                .trophy_block(table, block, cup as usize - BASE_CUPS as usize)
        },
        None => block,
    }
}

/// Switches the race's music, which is `playing`, to its other version. False if it has none.
pub fn music_switch(playing: &CStr) -> bool {
    CUPS.music.switch(CUPS.table(), playing)
}

/// The title and the composer of the race's music; `own`: only a last lap's own.
pub fn song(playing: &CStr, own: bool) -> Option<(Line, Line)> {
    CUPS.music.song(CUPS.table(), playing, own)
}

/// Counts the races.
pub fn race_serial() -> u32 {
    CUPS.music.race_serial()
}

/// The race's music plays in its second version.
pub fn music_is_second() -> bool {
    CUPS.music.is_second()
}

// ---- For the host: mk8_cups.c registers these

/// The gate's handler.
///
/// # Safety
/// The host calls it at a site of games/0100152000022000/patches.tsv with that site's registers.
#[unsafe(no_mangle)]
unsafe extern "C" fn mk8_cups_gate(regs: *mut u64, param: c_int) {
    // SAFETY: the gate's frame, this thread's until the handler returns.
    unsafe { CUPS.gate(&mut *regs.cast::<Regs>(), param as u32) };
}

/// dm_mod_hooks_t's `rom_redirect`.
///
/// # Safety
/// `path` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn mk8_cups_rom_redirect(path: *const c_char) -> *const c_char {
    // SAFETY: the caller's.
    let path = unsafe { CStr::from_ptr(path) };
    CUPS.music.redirect(CUPS.table(), path.to_bytes())
}

/// dm_mod_hooks_t's `save_hidden`.
///
/// # Safety
/// `file` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn mk8_cups_save_hidden(file: *const c_char) -> c_int {
    // SAFETY: the caller's.
    CUPS.records
        .hidden(unsafe { CStr::from_ptr(file) }.to_bytes())
        .into()
}

/// dm_mod_hooks_t's `save_commit_extra`.
///
/// # Safety
/// Both are C strings.
#[unsafe(no_mangle)]
unsafe extern "C" fn mk8_cups_save_commit_extra(name: *const c_char, work_dir: *const c_char) {
    // SAFETY: the caller's.
    let (name, work_dir) = unsafe { (CStr::from_ptr(name), CStr::from_ptr(work_dir)) };
    if name == c"UserSave" && !CUPS.table().tracks.is_empty() {
        CUPS.records
            .commit(CUPS.table(), &work_dir.to_string_lossy());
    }
}

#[cfg(test)]
mod tests;
