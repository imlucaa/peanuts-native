// SPDX-License-Identifier: GPL-3.0-only
//! The gate against synthetic parts, stacks, managers and a race. Every test has a thread of its own
//! and so its own [`THREAD`] and [`FAKE`]; [`fresh`] clears what the library shares between threads.

use std::ffi::{CStr, c_char, c_int};
use std::sync::{LazyLock, MutexGuard, PoisonError};

use super::*;
use crate::host::Host;

const FIND: i32 = 0;
const SPEED: i32 = 1;
const MENU_MAIN: i32 = 2;
const MENU_LABEL: i32 = 3;
const MENU_NEXT: i32 = 4;
const TRACK_ROW: i32 = 5;
const MUSIC_BEGIN: i32 = 6;
const MUSIC_END: i32 = 7;
const RENAME_LABEL: i32 = 8;
const RENAME: i32 = 9;
const TROPHY: i32 = 10;
const TROPHY_BLOCK: i32 = 11;

/// What the host and mk8_cups.c answer.
#[derive(Clone, Copy, Default)]
struct Fake {
    main: u64,
    buttons: u64,
    seconds: u64,
    menu_line: bool,
    second_version: bool,
    serial: u32,
    version: c_int,
    song: bool,
    last_lap_song: bool,
}
thread_local! { static FAKE: Cell<Fake> = Cell::default(); }

fn set(change: impl FnOnce(&mut Fake)) {
    let mut fake = FAKE.get();
    change(&mut fake);
    FAKE.set(fake);
}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);
pub fn now() -> Instant {
    *START + Duration::from_secs(FAKE.get().seconds)
}

pub fn host() -> &'static Host {
    #[cfg_attr(windows, link(name = "legacy_stdio_definitions"))]
    unsafe extern "C" {
        fn printf(format: *const c_char, ...);
    }
    unsafe extern "C" fn module_base(name: *const c_char, _: *mut u64) -> *mut u8 {
        assert_eq!(unsafe { CStr::from_ptr(name) }, c"main");
        FAKE.get().main as *mut u8
    }
    unsafe extern "C" fn guest_x18() -> u64 {
        0
    }
    unsafe extern "C" fn pad_raw(_: *mut u32, buttons: *mut u64, _: *mut i32) {
        unsafe { *buttons = FAKE.get().buttons };
    }
    static HOST: Host = Host {
        abi: 1,
        size: size_of::<Host>() as u32,
        log: printf,
        module_base,
        guest_x18,
        pad_raw,
    };
    &HOST
}

/// mk8_cups.c as the gate sees it: an extra track is 123 or more, an extra cup 25 or more.
pub mod cups {
    use super::{FAKE, Line, c_char, c_int};

    pub unsafe fn mk8_cups_menu_text(pane: *mut *const c_char, label: *mut u32) -> c_int {
        if FAKE.get().menu_line {
            unsafe { (*pane, *label) = (c"T_PortBy_00".as_ptr(), 12600) };
        }
        FAKE.get().menu_line.into()
    }
    pub fn mk8_cups_sound_row(id: c_int) -> c_int {
        if id >= 123 { 40 } else { id }
    }
    pub fn mk8_cups_trophy_cup(cup: c_int) -> c_int {
        if cup >= 25 { cup - 25 } else { cup }
    }
    pub unsafe fn mk8_cups_trophy_block(block: u64, cup: c_int) -> u64 {
        if cup >= 25 {
            0x7000 + cup as u64
        } else {
            block
        }
    }
    pub unsafe fn mk8_cups_music_switch(playing: *const c_char) -> c_int {
        (FAKE.get().second_version && !playing.is_null()).into()
    }
    pub unsafe fn mk8_cups_song(
        playing: *const c_char,
        own: c_int,
        title: *mut Line,
        author: *mut Line,
    ) -> c_int {
        let fake = FAKE.get();
        if playing.is_null() || !fake.song || own != 0 && !fake.last_lap_song {
            return 0;
        }
        let name = if own != 0 {
            b'L'
        } else {
            b"AB"[fake.version as usize]
        };
        unsafe { ((*title)[0], (*author)[0]) = (name.into(), b'C'.into()) };
        1
    }
    pub fn mk8_cups_race_serial() -> u32 {
        FAKE.get().serial
    }
    pub fn mk8_cups_music_version() -> c_int {
        FAKE.get().version
    }
}

/// The library as it is when the host has just opened it, this test's alone until the guard goes.
fn fresh() -> MutexGuard<'static, ()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    HUD.clear_poison();
    MUSIC.clear_poison();
    *HUD.lock().unwrap() = Hud::new();
    *MUSIC.lock().unwrap() = Music::new();
    guard
}

/// The registers after the gate ran at a site, from those given there and 0 for the others.
fn gate(param: i32, given: &[(usize, u64)]) -> Regs {
    let mut regs = [0; REGS];
    for &(r, v) in given {
        regs[r] = v;
    }
    again(param, regs)
}

fn again(param: i32, mut regs: Regs) -> Regs {
    unsafe { mk8_hud_gate(regs.as_mut_ptr(), param) };
    regs
}

fn at<T>(x: &T) -> u64 {
    ptr::from_ref(x) as u64
}

fn mutable<T>(x: &mut T) -> u64 {
    ptr::from_mut(x) as u64
}

/// The name in the sead::SafeString at `string`, whose first word is the vtable 0x2222.
fn name_at(string: u64) -> &'static CStr {
    let [vtable, name] = unsafe { *(string as *const [u64; 2]) };
    assert_eq!(vtable, 0x2222);
    unsafe { CStr::from_ptr(name as *const c_char) }
}

fn text_at(mut text: u64) -> String {
    let mut out = String::new();
    loop {
        let c = unsafe { *(text as *const u16) };
        if c == 0 {
            return out;
        }
        out.push(char::from_u32(c.into()).unwrap());
        text += 2;
    }
}

// ---- The lap and coin part

const PLAYER: u8 = 2;
type PartMemory = [u64; 0x100 / 8];

fn part() -> PartMemory {
    let mut part = [0; 0x100 / 8];
    part[0x70 / 8] = 0xa11a;
    part[0xd0 / 8] = u64::from(PLAYER) << 24;
    part
}

/// The set-up's lookups of a part: T_Molec_00 found as 0x1111, then ours as `panes`.
fn set_up(part: &mut PartMemory, panes: [u64; 3]) {
    let mut stack = [0u64; 2];
    let (part, sp) = (mutable(part), mutable(&mut stack));
    let mut regs = gate(
        FIND,
        &[(0, 0x1111), (19, part), (21, 0x2222), (GATE_SP, sp - 16)],
    );
    for (name, pane) in [c"T_SOM_00", c"T_SongName_00", c"T_SongAuthor_00"]
        .into_iter()
        .zip(panes)
    {
        // x0 the layout, x1 the string, b.ne once more
        assert_eq!((regs[0], regs[1], regs[NZCV] & Z), (part + 0x30, sp, 0));
        assert_eq!(name_at(sp), name);
        regs[0] = pane;
        regs = again(FIND, regs);
    }
    // the game gets T_Molec_00 and the two replaced instructions, and goes on
    assert_eq!((regs[0], regs[8], regs[NZCV] & Z), (0x1111, 0xa11a, Z));
    assert_eq!(unsafe { *((part + 0xc8) as *const u64) }, 0x1111);
}

/// The pane and the text a part's update hands the setter.
fn update(part: &PartMemory) -> Option<(u64, String)> {
    let regs = gate(SPEED, &[(19, at(part))]);
    (regs[0] != 0).then(|| (regs[0], text_at(regs[1])))
}

/// A part with all three panes, after the two frames that empty a new part's song lines.
fn part_on_screen() -> Box<PartMemory> {
    let mut part = Box::new(part());
    set_up(&mut part, [0x3333, 0x3344, 0x3355]);
    assert_eq!(update(&part), Some((0x3344, String::new())));
    assert_eq!(update(&part), Some((0x3355, String::new())));
    part
}

#[test]
fn a_layout_without_the_panes_stays_the_games() {
    let _lib = fresh();
    let mut part = part();
    set_up(&mut part, [0; 3]);
    assert_eq!(update(&part), None);
    part_on_screen();
    assert_eq!(update(&part), None);
}

#[test]
fn a_part_the_set_up_never_saw_sets_nothing() {
    let _lib = fresh();
    assert_eq!(update(&part()), None);
}

#[test]
fn the_ninth_part_takes_the_oldest_ones_place() {
    let _lib = fresh();
    let mut parts = [part(); MAX_PARTS + 1];
    for part in &mut parts {
        set_up(part, [0x3333, 0, 0]);
    }
    assert_eq!(update(&parts[0]), None);
    for part in &parts[1..] {
        assert_eq!(update(part), Some((0x3333, "０".into())));
    }
}

/// The chain to the player's kart: [[[main + 0x12fb388]] + 0x20] + 8 -> the race manager, and
/// [[manager + 0x1b0] + 0x238] + 0x50 + 8 i -> a racer, [racer + 0x50] -> the kart.
#[derive(Default)]
struct Race {
    root: u64,
    chain: [u64; 1],
    holder: [u64; 5],
    at_8: [u64; 2],
    manager: Vec<u64>,
    racers: Vec<u64>,
    list: [u64; 32],
    racer: [u64; 11],
    kart: Vec<f32>,
}

impl Race {
    fn new() -> Box<Self> {
        let mut r = Box::new(Self {
            manager: vec![0; 0x1b8 / 8],
            racers: vec![0; 0x240 / 8],
            kart: vec![0.0; 0x578 / 4],
            ..Self::default()
        });
        r.racer[10] = r.kart.as_ptr() as u64;
        r.list[10 + usize::from(PLAYER)] = at(&r.racer);
        r.racers[0x238 / 8] = at(&r.list);
        r.manager[0x1b0 / 8] = r.racers.as_ptr() as u64;
        r.at_8[1] = r.manager.as_ptr() as u64;
        r.holder[4] = at(&r.at_8);
        r.chain[0] = at(&r.holder);
        r.root = at(&r.chain);
        set(|f| f.main = at(&r.root) - 0x12fb388);
        r.go(0.0);
        r
    }

    fn go(&mut self, speed: f32) {
        self.manager[0x180 / 8] = 4;
        self.kart[0x574 / 4] = speed;
    }

    fn over(&mut self) {
        self.manager[0x180 / 8] = 0;
    }
}

#[test]
fn the_speed_shows_when_it_changes() {
    let _lib = fresh();
    let mut part = part_on_screen();
    let mut race = Race::new();
    let shows =
        |part: &PartMemory, number: &str| assert_eq!(update(part), Some((0x3333, number.into())));
    race.go(5.33);
    shows(&part, "５３");
    assert_eq!(update(&part), None); // the same number
    race.go(0.0);
    shows(&part, "０");
    race.go(250.0);
    shows(&part, "９９９");
    race.over();
    shows(&part, "０");
    race.go(6.0);
    shows(&part, "６０");
    part[0xd0 / 8] = 12 << 24; // no such racer
    shows(&part, "０");
    race.go(7.0);
    part[0xd0 / 8] = u64::from(PLAYER) << 24;
    shows(&part, "７０");
    set(|f| f.main = 0); // no main module
    shows(&part, "０");
}

// ---- The music

/// A music controller with its manager, whose laps' music plays.
struct Controller {
    controller: Vec<u64>,
    manager: Vec<u64>,
}

const LAPS_SOUND: u64 = 0x1000;
const LAST_SOUND: u64 = 0x2000;

impl Controller {
    fn new() -> Self {
        let mut c = Self {
            controller: vec![0; 0x888 / 8],
            manager: vec![0; 0x3d8 / 8],
        };
        c.controller[0x880 / 8] = c.manager.as_ptr() as u64;
        c.manager[0x108 / 8] = c"pBGM_WU_OCEAN_N".as_ptr() as u64;
        for (music, sound) in [(0x260, LAPS_SOUND), (0x328, LAST_SOUND)] {
            c.manager[(music + 0x98) / 8] = 0xa4c4;
            c.manager[(music + 0xa8) / 8] = sound;
        }
        c.playing(LAPS_SOUND);
        c
    }

    fn playing(&mut self, sound: u64) {
        self.manager[0x1a8 / 8] = sound;
    }

    /// An update with D-pad down held or not: where in the manager the music to play is, None when
    /// the play gets a muted manager.
    fn update(&self, down: bool) -> Option<u64> {
        set(|f| f.buttons = if down { 1 << 15 } else { 1 << 14 });
        gate(MUSIC_BEGIN, &[(0, self.controller.as_ptr() as u64)]);
        let regs = gate(MUSIC_END, &[(2, 9)]);
        assert_eq!(regs[2], 0);
        if regs[0] == self.manager.as_ptr() as u64 {
            return Some(regs[1] - regs[0]);
        }
        let muted = unsafe { *((regs[0] + 0x28) as *const u64) };
        assert_eq!(unsafe { *((muted + 0xa8) as *const u8) }, 1);
        None
    }
}

#[test]
fn a_press_plays_the_other_music_and_then_the_one_that_played() {
    let _lib = fresh();
    set(|f| f.second_version = true);
    let mut c = Controller::new();
    assert_eq!(c.update(false), None);
    assert_eq!(c.update(true), Some(0x328));
    assert_eq!(c.update(true), Some(0x260));
    assert_eq!(c.update(true), None); // held: no second switch
    assert_eq!(c.update(false), None);
    c.playing(LAST_SOUND);
    assert_eq!(c.update(true), Some(0x260));
    assert_eq!(c.update(true), Some(0x328));
}

#[test]
fn a_press_without_two_race_musics_plays_nothing() {
    let _lib = fresh();
    let mut c = Controller::new();
    let mut press = |change: &mut dyn FnMut(&mut Controller)| {
        change(&mut c);
        assert_eq!((c.update(true), c.update(false)), (None, None));
    };
    press(&mut |_| ()); // no second version
    set(|f| f.second_version = true);
    press(&mut |c| c.playing(0x5555)); // the start, the goal
    press(&mut |c| c.playing(0));
    press(&mut |c| {
        c.playing(LAPS_SOUND);
        c.manager[(0x328 + 0xa8) / 8] = 0; // the other has no sound
    });
    press(&mut |c| {
        c.manager[(0x328 + 0xa8) / 8] = LAST_SOUND;
        c.manager[(0x328 + 0x98) / 8] = 0; // and no archive
    });
    press(&mut |c| c.controller[0x880 / 8] = 0); // no manager
}

#[test]
fn a_switch_expires_when_the_race_ends_before_its_second_play() {
    let _lib = fresh();
    set(|f| f.second_version = true);
    let mut c = Controller::new();
    assert_eq!(c.update(true), Some(0x328));
    let manager = std::mem::take(&mut c.controller[0x880 / 8]);
    for _ in 0..8 {
        assert_eq!(c.update(false), None);
    }
    c.controller[0x880 / 8] = manager;
    assert_eq!(c.update(false), None);
    assert_eq!(c.update(true), Some(0x328));
}

#[test]
fn a_song_shows_for_six_seconds_when_it_starts_or_changes() {
    let _lib = fresh();
    let part = part_on_screen();
    let mut c = Controller::new();
    let shows = |title: &str, author: &str| {
        assert_eq!(update(&part), Some((0x3344, title.into())));
        assert_eq!(update(&part), Some((0x3355, author.into())));
    };
    let nothing_new = || assert!(update(&part).is_none_or(|(pane, _)| pane == 0x3333));
    set(|f| (f.song, f.serial) = (true, 2));
    c.update(false);
    shows("A", "C");
    nothing_new();
    c.update(false); // the same music
    nothing_new();
    set(|f| f.seconds += 5);
    nothing_new();
    set(|f| f.seconds += 1);
    shows("", "");
    nothing_new();
    set(|f| f.version = 1); // switched
    c.update(false);
    shows("B", "C");
    c.playing(LAST_SOUND); // the last lap's music is the same song
    c.update(false);
    nothing_new();
    set(|f| (f.last_lap_song, f.serial, f.version) = (true, 3, 0));
    c.playing(LAPS_SOUND);
    c.update(false);
    shows("A", "C");
    c.playing(LAST_SOUND); // a last lap with a song of its own
    c.update(false);
    shows("L", "C");
    set(|f| f.seconds += 6);
    shows("", "");
    set(|f| (f.song, f.serial) = (false, 4)); // a music the mod has no song of
    c.update(false);
    nothing_new();
}

#[test]
fn an_extra_track_reads_the_row_of_its_sound_bank_track() {
    let _lib = fresh();
    let mut slot = 0;
    // the slot at [sp + 0x18c] and the index in w10; at [x29 - 0x44] and in w11; the race map's, [sp + 0x24] and w10
    let sites = [
        (10, GATE_SP, 0x18c + 16, 0x18c << 4 | 10 << 14 | 1 << 19),
        (11, 29, -0x44, (-0x44 & 0x3ff) << 4 | 11 << 14),
        (
            10,
            GATE_SP,
            0x24 + 16,
            0x24 << 4 | 10 << 14 | 1 << 19 | 1 << 20,
        ),
    ];
    for (site, (index, base, offset, param)) in sites.into_iter().enumerate() {
        for (id, row) in [(124, if site == 2 { 75 } else { 40 }), (30, 30)] {
            slot = id;
            let base_at = mutable(&mut slot).wrapping_add_signed(-offset);
            let regs = gate(TRACK_ROW | param, &[(index, id as u64), (base, base_at)]);
            assert_eq!(
                (regs[index], slot),
                (row as u64, row),
                "site {site}, track {id}"
            );
        }
    }
    assert_eq!(slot, 30);
}

// ---- The menus

#[test]
fn an_extra_cup_shows_a_trophy_of_the_games() {
    let _lib = fresh();
    assert_eq!(gate(TROPHY, &[(9, 28)])[9], 3);
    assert_eq!(gate(TROPHY, &[(9, 23)])[9], 23);
    let mut user = [0u64; 0x190 / 8];
    user[0x188 / 8] = 0x4000;
    let block = |cup: [i32; 2], r: usize, from: u64, param| {
        gate(
            TROPHY_BLOCK | param,
            &[(0, at(&user)), (r, at(&cup) + from)],
        )
    };
    assert_eq!(block([0, 28], 19, 0, 26 << 4 | 1 << 9)[26], 0x7000 + 28); // the cup at [x19 + 4]
    assert_eq!(block([0, 27], 20, 4, 8 << 4)[8], 0x7000 + 27); // at [x20]
    assert_eq!(block([0, 23], 20, 4, 8 << 4)[8], 0x4000);
}

#[test]
fn the_play_buttons_have_peanuts_names() {
    let _lib = fresh();
    let kept = |label: i32| {
        gate(RENAME_LABEL | label << 4, &[]);
        gate(RENAME, &[(0, 0x1000)])[0]
    };
    assert_eq!(text_at(kept(2105)), "Peanuts Online");
    assert_eq!(gate(RENAME, &[(0, 0x1000)])[0], 0x1000); // a label the gate did not see
    assert_eq!(text_at(kept(2108)), "Peanuts Local");
    assert_eq!(kept(2101), 0x1000); // Single Player
    let in_w19 = |label| gate(RENAME | 1 << 4, &[(0, 0x1000), (19, label)])[0];
    assert_eq!(text_at(in_w19(2108)), "Peanuts Local");
    assert_eq!(in_w19(2109), 0x1000); // LAN Play
}

#[test]
fn the_menus_last_button_block_runs_again_for_the_ports_line() {
    let _lib = fresh();
    let mut stack = [0u64; 2];
    let sp = mutable(&mut stack);
    let next = || {
        gate(
            MENU_NEXT,
            &[(19, 0x50000), (21, 0x2222), (GATE_SP, sp - 16)],
        )
    };
    let goes_on = |regs: Regs| assert_eq!((regs[0], regs[1], regs[NZCV]), (0x50000, 0x503f0, Z));
    let label = || gate(MENU_LABEL, &[])[0];

    gate(MENU_MAIN, &[(20, 0x7770)]);
    assert_eq!(label(), 0x894);
    goes_on(next()); // no menutext row

    set(|f| f.menu_line = true);
    gate(MENU_MAIN, &[(20, 0x7770)]);
    assert_eq!(label(), 0x894);
    let regs = next();
    assert_eq!((regs[0], regs[1], regs[NZCV]), (0x7770, sp, 0));
    assert_eq!(name_at(sp), c"T_PortBy_00");
    assert_eq!(label(), 12600);
    goes_on(next());
    assert_eq!(label(), 0x894);
    goes_on(next()); // a set-up whose layout the gate did not see
}
