// SPDX-License-Identifier: GPL-3.0-only
//! What CTGP Deluxe adds to the race HUD and the menus of Mario Kart 8 Deluxe 4.0.1, behind the
//! gate `OBS_MK8_HUD`. CTGP's own plugin is 32-bit and cannot run here; its mod port brings the
//! layouts. Without a layout that has the added panes, every lookup finds none and nothing changes.
//!
//! games/0100152000022000/patches.tsv places the gate at each site below. The parameter's low four
//! bits say which one it is ([`mk8_hud_gate`]); the handler stands for the instruction it replaced.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int};
use std::ptr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::host;

// The gate's frame: x0 to x30, then these.
const NZCV: usize = 768 / 8;
const GATE_SP: usize = 792 / 8; // the guest's sp, less 16
const REGS: usize = GATE_SP + 1;
type Regs = [u64; REGS];
const Z: u64 = 1 << 30;

const SONG_LEN: usize = 64;
type Line = [u16; SONG_LEN];

/// mk8_cups.c, which has the mod's tables.
#[cfg(not(test))]
mod cups {
    use super::{Line, c_char, c_int};
    unsafe extern "C" {
        pub fn mk8_cups_menu_text(pane: *mut *const c_char, label: *mut u32) -> c_int;
        pub safe fn mk8_cups_sound_row(id: c_int) -> c_int;
        pub safe fn mk8_cups_trophy_cup(cup: c_int) -> c_int;
        pub fn mk8_cups_trophy_block(block: u64, cup: c_int) -> u64;
        pub fn mk8_cups_music_switch(playing: *const c_char) -> c_int;
        pub fn mk8_cups_song(
            playing: *const c_char,
            own: c_int,
            title: *mut Line,
            author: *mut Line,
        ) -> c_int;
        pub safe fn mk8_cups_race_serial() -> u32;
        pub safe fn mk8_cups_music_version() -> c_int;
    }
}
#[cfg(test)]
use tests::cups;

/// The word at a guest address; 0 for none or a misaligned one.
///
/// # Safety
/// An aligned `at` other than 0 is mapped.
unsafe fn rd(at: u64) -> u64 {
    if at == 0 || at % 8 != 0 {
        return 0;
    }
    // SAFETY: the caller's.
    unsafe { *(at as *const u64) }
}

/// What a guest thread does between two gates of one set-up or update.
#[derive(Default)]
struct Thread {
    // a part's pane lookup: the part, the pane the game asked for, the next of PANE_NAMES
    part: Cell<u64>,
    molec: Cell<u64>,
    pass: Cell<usize>,
    // the main menu's set-up: its layout, and the port's label on the second pass
    menu_layout: Cell<u64>,
    menu_label: Cell<Option<u32>>,
    bgm_ctrl: Cell<u64>,
    rename_label: Cell<u32>,
}
thread_local! { static THREAD: Thread = Thread::default(); }

// ---- The lap and coin part: the speedometer and the song's two lines

const SOM: usize = 0;
const TITLE: usize = 1;
const AUTHOR: usize = 2;
const PANES: usize = 3;
const PANE_NAMES: [&CStr; PANES] = [c"T_SOM_00", c"T_SongName_00", c"T_SongAuthor_00"];

const PART_LAYOUT: u64 = 0x30;
const PART_ANIMS: u64 = 0x70;
const PART_PANE_MOLEC: u64 = 0xc8;
const PART_PLAYER: u64 = 0xd3;
const MAX_PARTS: usize = 8;

/// A part whose panes were looked up. The game keeps no copy of a text it is given at once, so the
/// texts live here.
#[derive(Clone, Copy)]
struct Part {
    part: u64,
    pane: [u64; PANES],
    /// The number the speedometer shows, -1 for none yet.
    shown: i32,
    text: [u16; 4],
    /// Which song each line shows ([`Hud::song`]).
    song: [u32; PANES],
    line: [Line; PANES],
}
const NO_PART: Part = Part {
    part: 0,
    pane: [0; PANES],
    shown: 0,
    text: [0; 4],
    song: [0; PANES],
    line: [[0; SONG_LEN]; PANES],
};

struct Hud {
    parts: [Part; MAX_PARTS],
    /// The song shown, empty for none; `song` changes with it.
    line: [Line; PANES],
    song: u32,
    until: Option<Instant>,
}
static HUD: Mutex<Hud> = Mutex::new(Hud::new());
const SONG_TIME: Duration = Duration::from_secs(6);

impl Hud {
    const fn new() -> Self {
        Self {
            parts: [NO_PART; MAX_PARTS],
            line: [[0; SONG_LEN]; PANES],
            song: 1,
            until: None,
        }
    }

    fn find_or_add(&mut self, part: u64) -> &mut Part {
        let known = self.parts.iter().position(|p| p.part == part);
        let i = known
            .or_else(|| self.parts.iter().position(|p| p.part == 0))
            .unwrap_or_else(|| {
                self.parts.copy_within(1.., 0); // the oldest part goes: one of a race long over
                self.parts[MAX_PARTS - 1] = NO_PART;
                MAX_PARTS - 1
            });
        self.parts[i].part = part;
        &mut self.parts[i]
    }

    fn show_song(&mut self, title: Line, author: Line) {
        self.line[TITLE] = title;
        self.line[AUTHOR] = author;
        self.song = self.song.wrapping_add(1);
        self.until = Some(now() + SONG_TIME);
    }

    /// The pane and the text a part's update sets this frame, if any: one a frame, the song's lines first.
    fn text(&mut self, part: u64, speed: impl FnOnce() -> f32) -> Option<(u64, *const u16)> {
        if self.line[TITLE][0] != 0 && self.until.is_some_and(|until| now() >= until) {
            self.line = [[0; SONG_LEN]; PANES];
            self.song = self.song.wrapping_add(1);
        }
        let Self {
            parts, line, song, ..
        } = self;
        let p = parts.iter_mut().find(|p| p.part == part)?;
        for k in TITLE..PANES {
            if p.song[k] != *song && p.pane[k] != 0 {
                p.song[k] = *song;
                p.line[k] = line[k];
                return Some((p.pane[k], p.line[k].as_ptr()));
            }
        }
        if p.pane[SOM] == 0 {
            return None;
        }
        let speed = speed();
        // the game's speed times 10: no unit, CTGP's box has room for 3 digits
        let v = if speed < 0.0 {
            0
        } else {
            (speed * 10.0 + 0.5) as i32
        };
        if v == p.shown {
            return None;
        }
        p.shown = v;
        p.text = digits(v);
        Some((p.pane[SOM], p.text.as_ptr()))
    }
}

/// A number of up to 3 digits in the game's own, full-width as main+0x8bf59c writes them for this font.
fn digits(v: i32) -> [u16; 4] {
    let mut out = [0; 4];
    for (to, digit) in out.iter_mut().zip(v.clamp(0, 999).to_string().bytes()) {
        *to = 0xff10 + u16::from(digit - b'0');
    }
    out
}

/// The speed of a racer, a distance a frame, or -1 without a race or such a racer.
///
/// # Safety
/// The guest's main module is the 4.0.1 these places are of.
unsafe fn racer_speed(racer: u8) -> f32 {
    let base = host::main_base();
    if base == 0 || racer >= 12 {
        return -1.0;
    }
    // SAFETY: the race manager as main+0x7e7434 finds it, its racers as the minimap does (main+0x508310).
    unsafe {
        let manager = rd(rd(rd(rd(base + 0x12fb388)) + 0x20) + 8);
        if manager == 0 || *((manager + 0x180) as *const u8) & 4 == 0 {
            return -1.0;
        }
        let racers = rd(rd(manager + 0x1b0) + 0x238);
        let kart = rd(rd(racers + 0x50 + 8 * u64::from(racer)) + 0x50);
        if kart == 0 || kart % 4 != 0 {
            -1.0
        } else {
            *((kart + 0x574) as *const f32)
        }
    }
}

/// Makes the replaced `b.ne` look a pane up again: x0 the layout, x1 a sead::SafeString at sp,
/// {its vtable, which x21 holds, the name}.
///
/// # Safety
/// The guest has 16 bytes of its stack free for the string, as it did for its own.
unsafe fn find_again(regs: &mut Regs, layout: u64, name: *const c_char) {
    let sp = regs[GATE_SP] + 16;
    // SAFETY: the caller's.
    unsafe { (sp as *mut [u64; 2]).write_unaligned([regs[21], name as u64]) };
    regs[0] = layout;
    regs[1] = sp;
    regs[NZCV] = 0;
}

/// The part's set-up (main+0x5128e0) looks its panes up by name (main+0x8ad8e8). The lookup of
/// T_Molec_00, the lap number, runs again for each of ours; then the game gets T_Molec_00 as before.
///
/// The gate is before `fmov s8, wzr; b.ne <the lookup>` and stands for `ldr x8, [x19, #0x70]` and
/// `str x0, [x19, #0xc8]`.
unsafe fn find_panes(regs: &mut Regs, t: &Thread) {
    let (part, found) = (regs[19], regs[0]);
    if t.part.get() != part {
        t.part.set(part);
        t.molec.set(found);
        t.pass.set(0);
    } else {
        let pass = t.pass.get();
        let mut hud = HUD.lock().unwrap();
        let p = hud.find_or_add(part);
        p.pane[pass] = found;
        p.song[pass] = 0;
        t.pass.set(pass + 1);
    }
    if let Some(name) = PANE_NAMES.get(t.pass.get()) {
        // SAFETY: the set-up's own string is at sp.
        unsafe { find_again(regs, part + PART_LAYOUT, name.as_ptr()) };
        return;
    }
    let pane = {
        let mut hud = HUD.lock().unwrap();
        let p = hud.find_or_add(part);
        p.shown = -1;
        p.pane
    };
    if pane[SOM] != 0 {
        let lines = if pane[TITLE] != 0 {
            ", and the song's lines"
        } else {
            ""
        };
        host::log(&format!(
            "mk8 hud: a speedometer in the race HUD (T_SOM_00 of part {part:#x}){lines}"
        ));
    }
    regs[0] = t.molec.get();
    t.part.set(0);
    // SAFETY: the part's own field.
    unsafe {
        ((part + PART_PANE_MOLEC) as *mut u64).write_unaligned(regs[0]);
        regs[8] = rd(part + PART_ANIMS);
    }
    regs[NZCV] = Z;
}

/// The part's update (main+0x512e0c, every frame) returns through the game's text setter
/// (main+0x8adc54, pane x0, text x1), which returns at once without a pane.
unsafe fn set_text(regs: &mut Regs) {
    let part = regs[19];
    // SAFETY: a part the set-up gate saw.
    let speed = || unsafe { racer_speed(*((part + PART_PLAYER) as *const u8)) };
    regs[0] = 0;
    if let Some((pane, text)) = HUD.lock().unwrap().text(part, speed) {
        regs[0] = pane;
        regs[1] = text as u64;
    }
}

// ---- The race music's second version (CTGP Deluxe's B)

// The music manager: the music playing, and the race's two (main+0x7fcb8 fills them)
const CTRL_MGR: u64 = 0x880;
const MGR_MUSIC: u64 = 0x100;
const MGR_LAPS: u64 = 0x260;
const MGR_LAST_LAP: u64 = 0x328;
// A music: a sead::BufferedSafeString (its text at +8), its archive and its sound. The play
// compares the sounds (main+0x7b2994)
const MUSIC_NAME: u64 = 8;
const MUSIC_ARCHIVE: u64 = 0x98;
const MUSIC_SOUND: u64 = 0xa8;
const BGM_BUTTON: u64 = 1 << 15; // dm_input.h DM_BTN_DOWN

/// A manager the play returns from at once: muted, by the byte 0xa8 of what it has at 0x28.
static MUTED: [Option<&[u8; 0xb0]>; 6] = [None, None, None, None, None, Some(&MUTE)];
static MUTE: [u8; 0xb0] = {
    let mut m = [0; 0xb0];
    m[0xa8] = 1;
    m
};

struct Music {
    held: bool,
    /// Updates left for the second play of a switch: that manager plays that music.
    next: u32,
    manager: u64,
    music: u64,
    /// The race, the version and whether the last lap's music played when the song was looked at last.
    seen: (u32, c_int, bool),
}
/// The music controllers' updates run on one thread.
static MUSIC: Mutex<Music> = Mutex::new(Music::new());

impl Music {
    const fn new() -> Self {
        Self {
            held: false,
            next: 0,
            manager: 0,
            music: 0,
            seen: (0, 0, false),
        }
    }

    /// Shows the song when the music is another race's, another version, or a last lap's own song.
    ///
    /// # Safety
    /// `playing` is null or a C string.
    unsafe fn update_song(&mut self, playing: *const c_char, last_lap: bool) {
        let seen = (
            cups::mk8_cups_race_serial(),
            cups::mk8_cups_music_version(),
            last_lap,
        );
        if seen == self.seen {
            return;
        }
        // only the last lap began: its song shows when it has one of its own
        let own = (seen.0, seen.1) == (self.seen.0, self.seen.1);
        self.seen = seen;
        let (mut title, mut author) = ([0; SONG_LEN], [0; SONG_LEN]);
        // SAFETY: the caller's string and two lines to fill.
        if unsafe { cups::mk8_cups_song(playing, own.into(), &mut title, &mut author) } != 0 {
            HUD.lock().unwrap().show_song(title, author);
        }
    }

    /// The music and the manager that plays it this update, if one is to play. D-pad down in a race
    /// plays the other of the race's musics first and the one that was playing on the next update:
    /// the play starts only a music that is not playing, and then from the version's files.
    ///
    /// # Safety
    /// `manager` is 0 or the game's music manager.
    unsafe fn play(&mut self, manager: u64) -> Option<(u64, u64)> {
        let down = host::buttons() & BGM_BUTTON != 0;
        let press = down && !self.held;
        self.held = down;
        if self.next > 0 {
            self.next -= 1;
            if manager == 0 || manager != self.manager {
                return None; // a manager gone by then: none
            }
            self.next = 0;
            return Some((manager, self.music));
        }
        if manager == 0 {
            return None;
        }
        let (laps, last) = (manager + MGR_LAPS, manager + MGR_LAST_LAP);
        // SAFETY: the manager's own fields.
        unsafe {
            let sound = rd(manager + MGR_MUSIC + MUSIC_SOUND);
            let (own, other) = match sound {
                0 => return None,
                s if s == rd(laps + MUSIC_SOUND) => (laps, last),
                s if s == rd(last + MUSIC_SOUND) => (last, laps),
                _ => return None, // no race music: the start, the goal
            };
            let playing = rd(manager + MGR_MUSIC + MUSIC_NAME) as *const c_char;
            self.update_song(playing, own == last);
            if !press
                || rd(other + MUSIC_ARCHIVE) == 0
                || rd(other + MUSIC_SOUND) == 0
                || cups::mk8_cups_music_switch(playing) == 0
            {
                return None;
            }
            (self.manager, self.music, self.next) = (manager, own, 8);
            Some((manager, other))
        }
    }
}

/// The race music controller's update (main+0x9e148, every frame) returns through the manager's
/// play (main+0x79dfc: manager x0, music x1, flag w2).
unsafe fn switch_music(regs: &mut Regs, t: &Thread) {
    regs[0] = MUTED.as_ptr() as u64;
    regs[2] = 0;
    // SAFETY: the controller the update's first gate kept.
    unsafe {
        let manager = rd(t.bgm_ctrl.get() + CTRL_MGR);
        if let Some((manager, music)) = MUSIC.lock().unwrap().play(manager) {
            regs[0] = manager;
            regs[1] = music;
        }
    }
}

/// The first Booster track: the map row 43 of the game's 99 race tracks have.
const MAP_TRACK: i32 = 75;

/// `cmp wI, wC` of a table row read by track ID: the index wI, also in the stack slot it is read
/// from again. The sound parameters' music rows (+0x78 of [[main+0x12f9d98]] + 0xa0, 32 bytes a
/// track) give an extra track its sound bank track's row; mk8_cups.c then serves its own music in
/// that stream's place. The race map's rows (Common/Mush/UI.bin, +0xf8) give it the row most tracks
/// share: the default one, with no scale and no place, put its map big in the middle.
///
/// Parameter: bits 4-13 the slot's offset (signed), 14-18 I, 19 from sp (else x29), 20 the map's.
unsafe fn track_row(regs: &mut Regs, param: u32) {
    let index = (param >> 14 & 31) as usize;
    let offset = ((param >> 4 & 0x3ff) << 22) as i32 >> 22;
    let id = regs[index] as i32;
    let mut row = cups::mk8_cups_sound_row(id);
    if row == id {
        return;
    }
    if param >> 20 & 1 != 0 {
        row = MAP_TRACK;
    }
    regs[index] = u64::from(row as u32);
    let base = if param >> 19 & 1 != 0 {
        regs[GATE_SP] + 16
    } else {
        regs[29]
    };
    // SAFETY: the slot the replaced instruction's block reads the index from.
    unsafe { (base.wrapping_add_signed(offset.into()) as *mut i32).write_unaligned(row) };
}

// ---- The menus

/// `ldr xD, [x0, #0x188]` of the cup select's trophy (main+0x479d98): the save's block the won
/// trophy is written to and the shown one read from. An extra cup's is mk8_cups.c's.
///
/// Parameter: bits 4-8 D, 9 the cup at [x19 + 4] (else [x20]).
unsafe fn trophy_block(regs: &mut Regs, param: u32) {
    let cup = if param >> 9 & 1 != 0 {
        regs[19] + 4
    } else {
        regs[20]
    };
    // SAFETY: the user object and the cup the replaced instruction's block has in these registers.
    let (block, cup) = unsafe { (rd(regs[0] + 0x188), (cup as *const i32).read_unaligned()) };
    // SAFETY: as above: an extra cup's block is the host's, found from the same save.
    regs[(param >> 4 & 31) as usize] = unsafe { cups::mk8_cups_trophy_block(block, cup) };
}

const fn utf16<const N: usize>(ascii: &[u8; N]) -> [u16; N] {
    let mut out = [0; N];
    let mut i = 0;
    while i < N {
        out[i] = ascii[i] as u16;
        i += 1;
    }
    out
}
static ONLINE: [u16; 15] = utf16(b"Peanuts Online\0");
static LOCAL: [u16; 14] = utf16(b"Peanuts Local\0");

/// `mov x1, x0` between a label's text (main+0x8adb88) and the text setter: the main menu's Online
/// Play and Wireless Play are Peanuts' own, in every language and with or without a mod. LAN Play
/// (2109) stays the game's.
///
/// Parameter: bit 4 the label in w19 (the Wireless button's update, main+0x4d8ae4), else the one
/// the big buttons' set-up (main+0x4383c4) loaded before its shared text tail.
fn rename(regs: &mut Regs, param: u32, t: &Thread) {
    let kept = t.rename_label.take();
    match if param >> 4 & 1 != 0 {
        regs[19] as u32
    } else {
        kept
    } {
        2105 => regs[0] = ONLINE.as_ptr() as u64,
        2108 => regs[0] = LOCAL.as_ptr() as u64,
        _ => {}
    }
}

/// The main menu's set-up (main+0x4d7ba4) fills each small button's text with a find, the text of a
/// label and a set. Its last such block runs a second time for the line that says who made the port:
/// the cups table's `menutext <pane> <label>`, a pane and a text the port added.
///
/// The gate stands for `add x1, x19, #0x3f0`, before `b.ne <the block's find>` and with the cut
/// `mov x0, x19`.
unsafe fn menu_next(regs: &mut Regs, t: &Thread) {
    let (mut pane, mut label) = (ptr::null(), 0);
    let layout = t.menu_layout.get();
    if t.menu_label.get().is_none() && layout != 0 {
        // SAFETY: two places to fill; the set-up's own string is at sp.
        unsafe {
            if cups::mk8_cups_menu_text(&mut pane, &mut label) != 0 {
                find_again(regs, layout, pane);
                t.menu_label.set(Some(label));
                return;
            }
        }
    }
    t.menu_label.set(None);
    t.menu_layout.set(0);
    regs[1] = regs[19] + 0x3f0;
    regs[0] = regs[19];
    regs[NZCV] = Z;
}

/// The gate's handler, which mk8_hud.c registers.
///
/// # Safety
/// The host calls it at a site of games/0100152000022000/patches.tsv with that site's registers.
#[unsafe(no_mangle)]
unsafe extern "C" fn mk8_hud_gate(regs: *mut u64, param: c_int) {
    // SAFETY: the gate's frame, this thread's until the handler returns.
    let regs = unsafe { &mut *regs.cast::<Regs>() };
    let param = param as u32;
    // SAFETY: each is the site its documentation names.
    THREAD.with(|t| unsafe {
        match param & 15 {
            0 => find_panes(regs, t),
            1 => set_text(regs),
            // the main menu registered its layout (bl main+0x8bbf04): x20 its handle
            2 => {
                t.menu_layout.set(regs[20]);
                t.menu_label.set(None);
            }
            // mov w0, #0x894: the label of the last button's text
            3 => regs[0] = t.menu_label.get().unwrap_or(0x894).into(),
            4 => menu_next(regs, t),
            5 => track_row(regs, param),
            // mov x19, x0: the music controller's update begins
            6 => t.bgm_ctrl.set(regs[0]),
            7 => switch_music(regs, t),
            // mov w0, #label: bits 4-19 of the parameter
            8 => t.rename_label.set(param >> 4 & 0xffff),
            9 => rename(regs, param, t),
            // add w9, w9, w9, lsl #1: the cup whose trophy pictures show, 3 for each of the game's 24
            // (mn_L_Trophy_00's TrophyChange)
            10 => regs[9] = u64::from(cups::mk8_cups_trophy_cup(regs[9] as c_int) as u32),
            11 => trophy_block(regs, param),
            _ => {}
        }
    });
}

#[cfg(not(test))]
fn now() -> Instant {
    Instant::now()
}
#[cfg(test)]
use tests::now;

#[cfg(test)]
pub mod tests;
