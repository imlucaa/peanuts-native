// SPDX-License-Identifier: GPL-3.0-only
//! The gate and the host's hooks against synthetic objects of the game's. Every test has a [`Cups`] and a
//! host of its own.

use std::ffi::CString;
use std::fs;
use std::path::PathBuf;
use std::ptr;

use super::*;
use crate::gate::REGS;
use crate::host::tests::{FAKE, set_env};

const COURSE: i32 = 0;
const CUP: i32 = 1;
const MAP_RACE: i32 = 2;
const MAP_ARENA: i32 = 3;
const NAME: i32 = 4;
const PASS: i32 = 5;
const CUP_LABEL: i32 = 6;
const PICTURE: i32 = 7;
const PAGE_SITE: i32 = 8;
const BUTTON: i32 = 9;
const RECORD_SITE: i32 = 10;
const LOOP: i32 = 11;
const ICON: i32 = 12;
const SOUND: i32 = 13;
const SOUND_OBJECT: i32 = 14;
const PRELOAD: i32 = 15;

/// Two cups of the port's: page order, labels, prefix labels and stand-ins.
const CUPS_TSV: &str = "# a comment\n\
    cup\t12301\tBoo\tCT_30\tCT_31\tCT_32\tCT_33\n\
    cup\t12302\tCoin\tCT_34\tCT_35\tCT_36\tCT_37\n\
    track\tCT_30\t12401\t1460\tGu_Dossun\n\
    track\tCT_31\t12402\t1461\tGu_MarioCircuit\r\n\
    track\tCT_32\t12403\t-\tGu_FirstCircuit\n\
    track\tCT_33\t12404\t1462\tNope\n\
    track\tCT_34\t12405\t1460\tDu_Ribbon\n\
    track\tCT_35\t12406\t1460\tGu_Cake\n\
    track\tCT_36\t12407\t-\tCity\n\
    track\tCT_37\t12408\t1460\tBooster\n";

/// main's track enum: a name's ID is its place less 1.
fn track_names() -> String {
    let mut names = vec!["None".to_owned()];
    names.extend((0..123).map(|id| {
        match id {
            16 => "Gu_MarioCircuit".into(),
            17 => "Gu_Dossun".into(),
            27 => "Gu_FirstCircuit".into(),
            48 => "Du_Ribbon".into(),
            64 => "City".into(), // an arena: no record
            80 => "Booster".into(),
            _ => format!("T{id}"),
        }
    }));
    names.join(" , ")
}

fn parse(text: &str) -> Result<Table, usize> {
    Table::parse(text.as_bytes(), track_names().as_bytes())
}

/// A table of `n` cups, with the pass or without.
fn many_cups(n: usize, has_pass: bool) -> Table {
    let mut text = "track\tA\t1\t-\tX\n".to_owned();
    for i in 0..n {
        text += &format!("cup\t{i}\tBoo\tA\tA\tA\tA\n");
    }
    Table {
        has_pass,
        ..parse(&text).unwrap()
    }
}

fn cups(table: Table) -> &'static Cups {
    let cups = Box::leak(Box::new(Cups::new()));
    assert!(cups.table.set(table).is_ok());
    cups
}
fn two_cups() -> &'static Cups {
    cups(parse(CUPS_TSV).unwrap())
}

fn site(kind: i32, regs: [usize; 4]) -> i32 {
    (0..)
        .zip(regs)
        .fold(kind, |param, (i, r)| param | (r as i32) << (4 + 5 * i))
}

/// The registers after the gate ran, from those given there and 0 for the others.
fn gate(cups: &Cups, param: i32, given: &[(usize, u64)]) -> Regs {
    let mut regs = [0; REGS];
    for &(r, v) in given {
        regs[r] = v;
    }
    unsafe { cups.gate(&mut regs, param as u32) };
    regs
}

fn at<T: ?Sized>(x: &T) -> u64 {
    ptr::from_ref(x).cast::<u8>() as u64
}
fn mutable<T: ?Sized>(x: &mut T) -> u64 {
    ptr::from_mut(x).cast::<u8>() as u64
}
fn text(p: u64) -> &'static str {
    unsafe { CStr::from_ptr(p as *const c_char) }
        .to_str()
        .unwrap()
}
fn name_at(p: u64) -> Option<&'static str> {
    (p != 0).then(|| text(p))
}

/// A folder of a test's own, gone with it.
struct Folder(PathBuf);
impl Folder {
    fn new(test: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mod-ctgp-{}-{test}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    /// Its path without a Windows drive, as `:` parts the overlay's folders.
    fn path(&self) -> &str {
        let path = self.0.to_str().unwrap();
        path.split_once(':').map_or(path, |(_, path)| path)
    }
    fn write(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn has(&self, file: &str) -> bool {
        self.0.join(file).exists()
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ---- The table

#[test]
fn a_table_becomes_the_games_entries() {
    let table = parse(CUPS_TSV).unwrap();
    assert_eq!((table.cups.len(), table.tracks.len()), (2, 8));
    let boo = &table.cups[0];
    assert_eq!((boo.label, boo.icon.as_c_str()), (12301, c"Boo"));
    assert_eq!(
        boo.icon_files.each_ref().map(|file| file.as_c_str()),
        [
            c"UI/cmn/race/ym_CupIconBoo_130x130^h.bntx",
            c"UI/cmn/race/ym_CupIconBoo_Line^s.bntx"
        ]
    );
    assert_eq!(boo.entry[1], [124, 1461, 12402, 0]);
    assert_eq!(table.cups[1].entry[2], [129, -1, 12407, 0]);
    assert_eq!(table.cups[1].entry[4..], [[0; 4]; 4]);
    assert_eq!(size_of_val(&boo.entry), 0x80);

    let track = &table.tracks[5];
    assert_eq!(
        (track.folder.as_c_str(), track.picture.as_c_str()),
        (c"CT_35", c"CT_35_00")
    );
    assert_eq!((track.race_map, track.arena_map), ([26, 1], [-1, -1]));
    // a bank that is no race track with a record: Mario Circuit
    let standins: Vec<i32> = table.tracks.iter().map(|track| track.standin).collect();
    assert_eq!(standins, [17, 16, 27, 16, 48, 16, 16, 80]);
    assert!(table.menu.is_none());
}

#[test]
fn a_table_has_at_most_one_menu_line() {
    let menu = |rows: &str| parse(&format!("{CUPS_TSV}{rows}"));
    let table = menu("menutext\tT_PortBy_00\t12600").unwrap();
    assert_eq!(table.menu, Some((c"T_PortBy_00".into(), 12600)));
    assert_eq!(menu("menutext\tA\t1\nmenutext\tB\t2\n").err(), Some(13));
    assert_eq!(menu("menutext\tT x\t1\n").err(), Some(12));
}

#[test]
fn a_damaged_table_is_refused() {
    let line = |text: &str| parse(text).err();
    assert_eq!(line("cup\tx\tBoo\tA\tB\tC\tD\n"), Some(1));
    assert_eq!(line("\n\ncup\t1\tB o\tA\tB\tC\tD\n"), Some(3));
    assert_eq!(line("cup\t1\tBoo\tA\tB\tC\n"), Some(1));
    assert_eq!(line("cup\t4294967296\tBoo\tA\tB\tC\tD\n"), Some(1));
    assert_eq!(line("track\tA\t1\t-\tX\n"), Some(0)); // no cup
    assert_eq!(
        line("cup\t1\tBoo\tA\tA\tA\tB\ntrack\tA\t1\t-\tX\n"),
        Some(0)
    ); // B has no row
    assert_eq!(line(&"cup\t1\tBoo\tA\tB\tC\tD\n".repeat(17)), Some(17));
    assert_eq!(line(&"track\tA\t1\t-\tX\n".repeat(65)), Some(65));
}

#[test]
fn the_first_mod_folder_with_a_table_wins() {
    let (a, b) = (Folder::new("load-a"), Folder::new("load-b"));
    b.write("Peanuts/cups.tsv", CUPS_TSV);
    FAKE.with(|fake| fake.add_on.set(true));
    let load = || {
        let cups = Cups::new();
        gate(&cups, COURSE, &[(0, 0x1000)]);
        (cups.table().cups.len(), cups.table().has_pass)
    };
    assert_eq!(load(), (0, false)); // no mod folders
    set_env(
        c"DM_ROMFS_OVERLAY",
        Some(&format!("{}::{}", a.path(), b.path())),
    );
    assert_eq!(load(), (2, true));
    a.write("Peanuts/cups.tsv", "not a row\n");
    assert_eq!(load(), (0, false));
}

// ---- The gate's sites: each with the two cups and without a table

#[test]
fn cup_and_map_entries() {
    let course = [0u8; 0x20];
    let c = at(&course);
    for (cups, extra) in [(two_cups(), true), (cups(Table::EMPTY), false)] {
        gate(cups, COURSE, &[(0, c)]);
        let entry = |kind, base: u64, index: u64| {
            gate(cups, site(kind, [10, 8, 9, 0]), &[(8, base), (9, index)])[10]
        };
        assert_eq!(entry(CUP, c, 3), c + 3 * 0x80);
        assert_eq!(entry(CUP, c, 27), c); // past the last
        assert_eq!(entry(CUP, c + 8, 25), c + 8); // another object's
        assert_eq!(entry(MAP_RACE, c, 40), c + 40 * 8);
        assert_eq!(entry(MAP_RACE, c, 131), c);
        let (cup, race, arena) = (
            entry(CUP, c, 26),
            entry(MAP_RACE, c, 128),
            entry(MAP_ARENA, c, 128),
        );
        if extra {
            unsafe {
                assert_eq!(get::<[i32; 4]>(cup), [127, 1460, 12405, 0]);
                assert_eq!(get::<[i32; 2]>(race + 0xc80), [26, 1]);
                assert_eq!(get::<[i32; 2]>(arena + 0x1058), [-1, -1]);
            }
        } else {
            assert_eq!([cup, race, arena], [c; 3]);
        }
    }
}

#[test]
fn names_labels_and_pictures() {
    let own = c"Gu_FirstCircuit_00";
    let own_name = at(own);
    let labels: [u32; 26] = std::array::from_fn(|i| 1301 + i as u32);
    for (cups, extra) in [(two_cups(), true), (cups(Table::EMPTY), false)] {
        let some = |name| if extra { Some(name) } else { None };
        // an enum's name for its index, ID + 1 or cup + 1
        let name =
            |of_cup, index| name_at(gate(cups, site(NAME, [of_cup, 0, 0, 0]), &[(19, index)])[0]);
        assert_eq!((name(0, 125), name(0, 200)), (some("CT_31"), None));
        assert_eq!(
            (name(1, 27), name(1, 25), name(1, 34)),
            (some("Coin"), None, None)
        );

        let pass = |cup: i32| gate(cups, PASS, &[(1, at(&cup))])[9];
        assert_eq!((pass(26), pass(24)), (if extra { 0 } else { 3 }, 3));

        let label = |cup| gate(cups, CUP_LABEL, &[(8, at(&labels)), (9, cup)])[0];
        assert_eq!(
            (label(3), label(25)),
            (1304, if extra { 12301 } else { 1326 })
        );

        let picture = |id: i32| text(gate(cups, PICTURE, &[(8, at(&own_name)), (21, at(&id))])[20]);
        assert_eq!(
            picture(124),
            some("CT_31_00").unwrap_or("Gu_FirstCircuit_00")
        );
        assert_eq!(picture(27), "Gu_FirstCircuit_00");

        // the loop over the track IDs ends after the extra ones
        let end = if extra { 131 } else { 123 };
        for id in 120..140 {
            let flags = gate(cups, site(LOOP, [20, 0, 0, 0]), &[(20, id)])[NZCV];
            assert_eq!(flags & Z != 0, id == end);
        }
    }
}

#[test]
fn compare_sets_the_flags_of_cmp() {
    const N: u64 = 1 << 31;
    const C: u64 = 1 << 29;
    const V: u64 = 1 << 28;
    assert_eq!(compare(5, 5), Z | C);
    assert_eq!(compare(4, 5), N);
    assert_eq!(compare(6, 5), C);
    assert_eq!(compare(0x8000_0000, 1), C | V);
    assert_eq!(compare(0x7fff_ffff, 0xffff_ffff), N | V);
}

#[test]
fn icon_names_and_files() {
    let names = [c"Kinoko", c"Togezo"].map(at);
    let last = c"UI/cmn/race/ym_CupIconCharger11_Line^s.bntx";
    for (cups, extra) in [(two_cups(), true), (cups(Table::EMPTY), false)] {
        // the race intro's cup at [sp + 0x2c], Mario Kart TV's at [x29 - 0x54]
        let mut stack = [0i32; 0x40];
        stack[4 + 0x2c / 4] = 26;
        stack[0x20 - 0x54 / 4] = 25;
        let given = [
            (GATE_SP, at(&stack)),
            (29, at(&stack[0x20])),
            (8, at(&names)),
            (9, 1),
        ];
        let icon = |base, offset: i32| {
            let offset = offset as usize & 0x3ff;
            text(
                gate(
                    cups,
                    site(ICON, [base, offset & 31, offset >> 5, 0]),
                    &given,
                )[2],
            )
        };
        let want = if extra {
            ("Coin", "Boo")
        } else {
            ("Togezo", "Togezo")
        };
        assert_eq!((icon(31, 0x2c), icon(29, -0x54)), want);

        // the files the preload's loop goes over, twice
        for _ in 0..2 {
            let mut files = Vec::new();
            loop {
                let mut sp = [0u64; 2];
                let given = [
                    (GATE_SP, mutable(&mut sp) - 16),
                    (8, at(last)),
                    (19, 0x1900),
                    (20, 0x2000),
                ];
                let regs = gate(cups, PRELOAD, &given);
                if regs[NZCV] == Z {
                    break;
                }
                assert_eq!((regs[0], regs[1], sp[0]), (0x1900, at(&sp), 0x2000));
                files.push(text(sp[1]));
            }
            assert_eq!(files[0], last.to_str().unwrap());
            let ours: &[&str] = if extra {
                &[
                    "UI/cmn/race/ym_CupIconBoo_130x130^h.bntx",
                    "UI/cmn/race/ym_CupIconBoo_Line^s.bntx",
                    "UI/cmn/race/ym_CupIconCoin_130x130^h.bntx",
                    "UI/cmn/race/ym_CupIconCoin_Line^s.bntx",
                ]
            } else {
                &[]
            };
            assert_eq!(&files[1..], ours);
        }
    }
}

/// The course sound's set-up of a race.
fn race(cups: &Cups, id: i32) -> i32 {
    let mut sound = [0i32; 0x140];
    sound[0x494 / 4] = id;
    gate(cups, site(SOUND, [9, 19, 0, 0]), &[(19, at(&sound))])[9] as i32
}

#[test]
fn the_course_sound_has_the_standins_rows() {
    for (cups, extra) in [(two_cups(), true), (cups(Table::EMPTY), false)] {
        assert_eq!(
            (race(cups, 124), race(cups, 40)),
            (if extra { 16 } else { 124 }, 40)
        );
        // its sound object: a null one drops an extra track's row too
        let stored = |id: i32, object: u64| {
            let mut sound = [0u64; 0xa0];
            (sound[0x1d8 / 8], sound[0x494 / 8]) = (0x1234, (id as u64) << 32);
            gate(
                cups,
                SOUND_OBJECT,
                &[(0, object), (19, mutable(&mut sound))],
            );
            (sound[0x1d8 / 8], sound[0x1e0 / 8])
        };
        assert_eq!(stored(124, 0x5678), (0x1234, 0x5678));
        assert_eq!(stored(40, 0), (0x1234, 0));
        assert_eq!(stored(124, 0), (if extra { 0 } else { 0x1234 }, 0));
    }
}

// ---- The cup select's pages

const L: u32 = 11;
const R: u32 = 12;

fn turn(cups: &Cups, another: bool, button: u32) {
    gate(
        cups,
        site(PAGE_SITE, [another.into(), 0, 0, 0]),
        &[(20, 1 << button)],
    );
}
fn shown(cups: &Cups) -> u32 {
    cups.page.load(Relaxed)
}
/// The cup of one of the second page's buttons, 12 to 23.
fn button_cup(cups: &Cups, button: u64) -> i32 {
    gate(cups, BUTTON, &[(25, button)])[25] as i32
}
/// The state the screen goes to, 5 the one back to the first page, and its page byte.
fn next_state(cups: &Cups) -> (u64, u8) {
    let mut screen = [0u8; 0x5b0];
    let regs = gate(
        cups,
        site(PAGE_SITE, [2, 0, 0, 0]),
        &[(19, mutable(&mut screen))],
    );
    (regs[1], screen[0x5a3])
}

#[test]
fn the_second_page_has_the_extra_cups_without_the_pass() {
    let cups = two_cups();
    turn(cups, false, R);
    assert_eq!(
        (shown(cups), button_cup(cups, 13), button_cup(cups, 14)),
        (2, 26, -1)
    );
    assert_eq!(next_state(cups), (3, 1));
    turn(cups, true, R);
    assert_eq!((shown(cups), next_state(cups)), (0, (5, 0)));
    turn(cups, false, L);
    assert_eq!(shown(cups), 2);
    gate(cups, site(BUTTON, [1, 0, 0, 0]), &[(24, 4)]); // the first page is filled
    assert_eq!(shown(cups), 0);

    // a button without a cup is not shown, its cursor is
    for cup in -1..2 {
        let regs = gate(cups, site(BUTTON, [3, 0, 0, 0]), &[(20, at(&cup))]);
        assert_eq!(regs[1], u64::from(cup >= 0));
    }
    assert_eq!(
        text(gate(cups, site(BUTTON, [2, 0, 0, 0]), &[])[8]),
        "N_Btn_00"
    );
}

#[test]
fn without_a_table_the_pages_are_the_games() {
    let cups = cups(Table::EMPTY);
    turn(cups, false, R);
    assert_eq!(
        (shown(cups), button_cup(cups, 13), next_state(cups)),
        (0, 13, (5, 0))
    );
}

#[test]
fn with_the_pass_its_page_comes_before_the_extra_cups() {
    let cups = cups(many_cups(16, true));
    let ends = || (shown(cups), button_cup(cups, 12), button_cup(cups, 23));
    turn(cups, false, R);
    assert_eq!(ends(), (1, 12, 23));
    turn(cups, true, R);
    assert_eq!(ends(), (2, 25, 36));
    turn(cups, true, R);
    assert_eq!(ends(), (3, 37, -1));
    assert_eq!(button_cup(cups, 15), 40);
    turn(cups, true, R);
    assert_eq!(shown(cups), 0);
    turn(cups, false, L);
    for page in [3, 2, 1, 0] {
        assert_eq!(shown(cups), page);
        turn(cups, true, L);
    }
    turn(cups, false, 5); // the cursor goes as R
    assert_eq!(shown(cups), 1);
}

#[test]
fn the_screen_finds_the_page_of_a_cup() {
    for (has_pass, looks) in [
        (
            true,
            [
                (5, 0),
                (14, 1),
                (25, 2),
                (36, 2),
                (37, 3),
                (40, 3),
                (24, 0),
                (-1, 0),
            ],
        ),
        (
            false,
            [
                (5, 0),
                (14, 0),
                (25, 2),
                (36, 2),
                (37, 3),
                (40, 3),
                (24, 0),
                (-1, 0),
            ],
        ),
    ] {
        let cups = cups(many_cups(16, has_pass));
        for (cup, page) in looks {
            let sp = [0, 0, 0, 0, 0, 0, cup, 0i32];
            let regs = gate(
                cups,
                site(PAGE_SITE, [3, 0, 0, 0]),
                &[(8, 25), (GATE_SP, at(&sp))],
            );
            assert_eq!(
                (shown(cups), regs[8]),
                (page, if page == 0 { 12 } else { 0 }),
                "cup {cup}"
            );
        }
    }
}

#[test]
fn the_cursor_leaves_a_button_without_a_cup() {
    const MAIN: u64 = 0x10000;
    let cups = cups(many_cups(16, true));
    FAKE.with(|fake| *fake.main.borrow_mut() = MAIN..MAIN + 16);
    let buttons: [[i32; 0xf8]; 12] = std::array::from_fn(|i| {
        let mut button = [0; 0xf8];
        button[0x3d0 / 4] = if i < 4 { 37 + i as i32 } else { -1 };
        button
    });
    let run = |site_: usize, page, at_button: u64, state: u64| {
        let manager = [0, 0, 0, 0, 0, 0, at_button, 0];
        let mut screen = [0u64; 0x5b0 / 8];
        screen[0x120 / 8] = state << 32;
        screen[0x1a8 / 8] = 1 << 31;
        screen[0x1b0 / 8] = at(&manager);
        for (i, button) in buttons.iter().enumerate() {
            screen[0x4c0 / 8 + i] = at(button);
        }
        cups.page.store(page, Relaxed);
        let given = [(19, mutable(&mut screen))];
        let regs = gate(cups, site(PAGE_SITE, [site_, 0, 0, 0]), &given);
        (regs, at(&manager), screen[0x5a8 / 8])
    };
    // button, page, the state of the page: where the cursor goes
    for (button, page, state, to) in [
        (2, 3, 1, None),
        (11, 3, 1, Some(3)),
        (4, 3, 1, Some(3)),
        (7, 3, 1, Some(1)),
        (6, 3, 1, Some(0)),
        (7, 1, 1, None),
        (12, 3, 1, None),
        (11, 3, 4, None), // the page turns
    ] {
        let (regs, manager, _) = run(4, page, button, state);
        match to {
            Some(to) => {
                assert_eq!(regs[8], MAIN + 0x8af3f4);
                assert_eq!(regs[..6], [manager, 0, to, 0, 1, 0]);
            }
            None => assert_eq!(regs[8], MAIN + 0x8ade84),
        }
        let (regs, _, kept) = run(5, page, button, state);
        assert_eq!((regs[8], kept), (button, button));
    }
}

#[test]
fn local_wireless_with_another_console_has_no_extra_cups() {
    let cups = cups(many_cups(16, true));
    const MODS: Option<&str> = Some("5f1d3c2b9a8e7d60");
    for (coop, mods, there) in [
        (None, None, true),
        (Some("off"), None, true),
        (Some("0"), None, true),
        (Some(""), None, true),
        (Some("1"), None, false),
        (Some("auto"), None, false),
        (Some("host:11452"), None, false),
        (Some("auto"), MODS, true),
        (Some("auto"), Some("0000000000000000"), false),
        (Some("auto"), Some("unreadable"), false),
        (Some("auto"), Some("5f1d3c2b9a8e7d6"), false),
        (Some("auto"), Some("5f1d3c2b9a8e7d6g"), false),
        (Some("auto"), Some(""), false),
    ] {
        set_env(c"DM_COOP", coop);
        set_env(c"DM_COOP_MODS", mods);
        cups.page.store(0, Relaxed);
        turn(cups, false, L);
        let want = if there {
            (3, 37, (3, 1))
        } else {
            (0, 12, (5, 0))
        };
        let is = (shown(cups), button_cup(cups, 12), next_state(cups));
        assert_eq!(is, want, "{coop:?} {mods:?}");
    }
    // the screen's search stays the game's too
    assert_eq!(gate(cups, site(PAGE_SITE, [3, 0, 0, 0]), &[(8, 12)])[8], 12);
}

// ---- Records, ghosts and trophies

const SIZE: usize = 0x1a0;

/// A record's address, for a function of the game's whose sp is `sp` (0: one without a copy of a table).
fn record_at(cups: &Cups, place: u64, size: u64, table: u64, sp: u64) -> u64 {
    let sp = sp.max(16);
    let given = [(9, place), (10, size), (11, table), (GATE_SP, sp - 16)];
    gate(cups, site(RECORD_SITE, [12, 9, 10, 11]), &given)[12]
}

/// A table of the game's, each record's first word its place and its string's buffer in itself.
fn records(empty: Option<usize>) -> Box<[u64]> {
    let mut table = vec![0u64; 96 * SIZE / 8].into_boxed_slice();
    let base = at(&*table);
    for (i, record) in table.chunks_exact_mut(SIZE / 8).enumerate() {
        record[0] = i as u64;
        record[0x88 / 8] = base + (i * SIZE) as u64 + 0x94;
        record[0x90 / 8] = u64::from(b'g') << 32;
        if empty == Some(i) {
            record[1] = 0xffff_ffff << 32;
        }
    }
    table
}

#[test]
fn an_extra_tracks_record_is_an_empty_one_of_its_own() {
    let cups = two_cups();
    let full = records(None);
    let t = at(&*full);
    assert_eq!(record_at(cups, 5, 0x1a0, t, 0), t + 5 * 0x1a0);
    let read = |e: u64| unsafe {
        let (place, mark, name): (u64, i32, u64) = (get(e), get(e + 0xc), get(e + 0x88));
        assert_eq!(name, e + 0x94); // its string moved with it
        (place, mark, get::<u8>(name))
    };
    // no empty entry: the stand-in's, emptied
    let e = record_at(cups, 108, 0x1a0, t, 0);
    assert_eq!(read(e), (0, -1, 0));
    assert_eq!(full[0x90 / 8], u64::from(b'g') << 32); // not the game's own
    assert_eq!(record_at(cups, 108, 0x1a0, t, 0), e);
    assert_eq!(read(record_at(cups, 107, 0x1a0, t, 0)), (1, -1, 0));
    assert_eq!(read(record_at(cups, 114, 0x1a0, t, 0)).0, 80 - 27);
    // a table with an empty entry: a copy of that
    let some = records(Some(50));
    assert_eq!(
        read(record_at(cups, 107, 0x1a0, at(&*some), 0)),
        (50, -1, b'g')
    );

    let none = self::cups(Table::EMPTY);
    assert_eq!(record_at(none, 108, 0x1a0, t, 0), t + 108 * 0x1a0);
}

#[test]
fn a_record_register_may_be_the_guests_x18() {
    FAKE.with(|fake| fake.x18.set(0x1a0));
    let regs = gate(
        two_cups(),
        site(RECORD_SITE, [12, 9, 18, 11]),
        &[(9, 5), (11, 0x10000), (18, 7)],
    );
    assert_eq!(regs[12], 0x10000 + 5 * 0x1a0);
}

/// A save object and what the game has around it.
struct Save {
    /// main's word at 0x12fb388 and the objects on the way to the save.
    chain: Box<[u64; 0x200]>,
    object: Box<[u64]>,
    lists: Box<[u64; 0x40]>,
    ghosts: Box<[u8]>,
    users: [Box<[u64; 0x40]>; 2],
    blocks: [Box<[u8; 0x800]>; 2],
}
const GHOST_SIZE: usize = 0x5c;

impl Save {
    fn new() -> Self {
        let mut save = Self {
            chain: Box::new([0; 0x200]),
            object: vec![0; (0xb6530 + 2 * 96 * SIZE) / 8].into(),
            lists: Box::new([0; 0x40]),
            ghosts: vec![0; 2 * 96 * GHOST_SIZE].into(),
            users: [Box::new([0; 0x40]), Box::new([0; 0x40])],
            blocks: [Box::new([0; 0x800]), Box::new([0; 0x800])],
        };
        let chain = at(&*save.chain);
        save.chain[0] = chain + 8;
        save.chain[1] = chain + 16;
        save.chain[2 + 0x28 / 8] = chain + 0x80;
        save.chain[(0x80 + 0x190) / 8] = chain + 0x300;
        save.chain[(0x300 + 0x810) / 8] = at(&*save.object);
        save.object[0x160 / 8] = at(&*save.lists);
        save.lists[0x188 / 8] = at(&*save.ghosts);
        for (i, user) in save.users.iter_mut().enumerate() {
            user[0x188 / 8] = at(&*save.blocks[i]);
            save.object[0xf8 / 8 + i] = at(&**user);
        }
        for table in [0x530, 0x530 + 0x9c00, 0xb6530] {
            let base = at(&*save.object) + table as u64;
            for i in 0..96 {
                let record = (table + i * SIZE) / 8;
                save.object[record + 1] = 0xffff_ffff << 32;
                save.object[record + 0x88 / 8] = base + (i * SIZE) as u64 + 0x94;
            }
        }
        for ghost in save.ghosts.chunks_exact_mut(GHOST_SIZE) {
            ghost[..4].fill(0xff);
        }
        FAKE.with(|fake| *fake.main.borrow_mut() = chain - 0x12fb388..chain);
        save
    }
    /// The first user's 150cc table.
    fn table(&self) -> u64 {
        at(&*self.object) + 0x530
    }
    fn ghost_list(&self) -> u64 {
        at(&*self.ghosts)
    }
}

/// CT_32's place in the game's tables.
const CT_32: u64 = 109;

/// The registers after the fill's loop went over the game's 96 entries, from `class` of them.
fn fill(cups: &Cups, save: &Save, class: u64, regs: Option<Regs>) -> Regs {
    let regs = regs.unwrap_or_else(|| {
        let mut regs = [0; REGS];
        regs[25] = save.table() + class * 0x9c00 + 96 * 0x1a0 + 0x198;
        regs[26] = save.ghost_list() + (class * 96 + 95) * 0x5c + 0x2c;
        regs
    });
    let mut given = regs;
    unsafe { cups.gate(&mut given, site(BUTTON, [6, 0, 0, 0]) as u32) };
    given
}

#[test]
fn a_ghost_is_kept_in_the_save_and_its_record_made_of_it() {
    let (dir, save) = (Folder::new("records"), Save::new());
    set_env(c"DM_SAVE", Some(dir.path()));
    let ghost = |cups, place| record_at(cups, place, 0x5c, save.ghost_list(), 0);
    let commit = |cups: &Cups| cups.records.commit(cups.table(), dir.path());

    let cups = two_cups();
    let e = ghost(cups, CT_32);
    unsafe {
        put(e, CT_32 as i32);
        put(e + 0x24, [2u8, 45]);
    }
    assert!(!dir.has("peanuts_extra_cups.bin") && !cups.records.hidden(b"sg109.dat"));
    commit(cups);
    assert!(dir.has("peanuts_extra_cups.bin") && !dir.has("peanuts_extra_cups.bin.tmp"));

    // another run without the ghost's own file: none
    assert_eq!(unsafe { get::<i32>(ghost(two_cups(), CT_32)) }, -1);

    // with it, the fill goes on over the extra track after the game's last entry
    dir.write("sg109.dat", "");
    let cups = two_cups();
    let mut regs = [0; REGS];
    (regs[24], regs[25], regs[26]) = (3, 7, 8);
    assert_eq!(fill(cups, &save, 0, Some(regs)), regs); // not the last yet
    let mut regs = fill(cups, &save, 0, None);
    let (ghost_e, record) = (regs[26] + 0x5c - 0x2c, regs[25] - 0x198);
    unsafe {
        assert_eq!((regs[24], get::<i32>(ghost_e)), (1, CT_32 as i32));
        assert_eq!(get::<[u8; 2]>(ghost_e + 0x24), [2, 45]);
        assert_eq!(get::<i32>(record + 0xc), -1);
        assert_eq!(get::<u64>(record + 0x88), record + 0x94);
        put(record + 0xc, 5i32); // what the game's pass writes
    }
    regs[24] = 0;
    regs[25] += 0x1a0;
    regs[26] += 0x5c;
    assert_eq!(fill(cups, &save, 0, Some(regs))[24], 0); // no further one
    assert_eq!(fill(cups, &save, 1, None)[24], 0); // nor in the other class

    // the record is found through every address the game uses
    let of = |table, sp| record_at(cups, CT_32, 0x1a0, table, sp);
    let (object, stack) = (at(&*save.object), 0x700000);
    assert_eq!(of(save.table(), 0), record);
    assert_eq!(of(object, 0) + 0x530, record);
    assert_eq!(of(stack, stack - 0x13900), record);
    let staff = of(stack, stack - 0xd0);
    assert_ne!(staff, record);
    assert_eq!(unsafe { get::<i32>(staff + 0xc) }, -1);
    assert_eq!(of(object + 0xb6530, 0), staff);
    assert_eq!(record_at(cups, 5, 0x1a0, object, 0), object + 5 * 0x1a0);

    // the tables are emptied before the next fill
    gate(cups, site(BUTTON, [5, 0, 0, 0]), &[(19, save.table())]);
    assert_eq!(
        unsafe { get::<[i32; 7]>(record) },
        [-1, -1, -1, -1, 0, 4, 2]
    );

    // another track's entry is empty, and not kept
    assert_eq!(unsafe { get::<i32>(ghost(cups, 107)) }, -1);
    commit(cups);
    let file = fs::read(dir.0.join("peanuts_extra_cups.bin")).unwrap();
    assert_eq!((file.len(), file[8]), (8 + 4 + 40 + 0x5c + 12, 1));

    // a ghost deleted stays so
    let cups = two_cups();
    unsafe { put(ghost(cups, CT_32), -1i32) };
    commit(cups);
    assert_eq!(fill(two_cups(), &save, 0, None)[24], 0);
}

#[test]
fn the_ghost_lists_first_place_is_never_negative() {
    let place = |x8| gate(two_cups(), site(BUTTON, [4, 0, 0, 0]), &[(8, x8)])[8];
    assert_eq!((place(0xffff_ffff), place(3)), (0, 3));
}

#[test]
fn our_files_are_hidden_from_the_game() {
    let dir = Folder::new("hidden");
    set_env(c"DM_SAVE", Some(dir.path()));
    let records = Records::new();
    assert!(records.hidden(b"peanuts_extra_cups.bin"));
    assert!(!records.hidden(b"sg109.dat"));
    dir.write("peanuts_extra_cups.bin", "");
    assert!(records.hidden(b"sg109.dat") && records.hidden(b"fg170.dat"));
    for file in ["userdata.dat", "sg15.dat", "dg109.dat", "sg1a9.dat"] {
        assert!(!records.hidden(file.as_bytes()), "{file}");
    }
    // a commit moves the file aside for a moment
    fs::remove_file(dir.0.join("peanuts_extra_cups.bin")).unwrap();
    assert!(records.hidden(b"sg109.dat"));
}

#[test]
fn a_damaged_records_file_is_left_out() {
    let (dir, save) = (Folder::new("damaged"), Save::new());
    set_env(c"DM_SAVE", Some(dir.path()));
    let cups = two_cups();
    for (k, place) in [(0, 107i32), (2, 109)] {
        unsafe { put(record_at(cups, 107 + k, 0x5c, save.ghost_list(), 0), place) };
    }
    cups.records.commit(cups.table(), dir.path());
    dir.write("sg107.dat", "");
    let path = dir.0.join("peanuts_extra_cups.bin");
    let good = fs::read(&path).unwrap();
    let first = |file: &[u8]| {
        fs::write(&path, file).unwrap();
        unsafe { get::<i32>(record_at(two_cups(), 107, 0x5c, save.ghost_list(), 0)) }
    };
    assert_eq!(first(&good), 107);
    assert_eq!(first(&good[..good.len() - 1]), -1);
    assert_eq!(first(&[b"X", &good[1..]].concat()), -1);
    assert_eq!(
        first(&[&good[..8], &4097u32.to_le_bytes(), &good[12..]].concat()),
        -1
    );
    assert_eq!(first(&good[..10]), -1);
}

#[test]
fn an_extra_cups_trophies_are_each_users_own() {
    let (dir, save) = (Folder::new("trophies"), Save::new());
    set_env(c"DM_SAVE", Some(dir.path()));
    let block = |cups: &Cups, user: usize, cup: i32| unsafe {
        cups.records
            .trophy_block(cups.table(), at(&*save.blocks[user]), cup as usize - 25)
    };
    let (stars, trophy) = (0x588 + 4 * 32 + 26, 0x688 + 2 * 32 + 26);
    let cups = two_cups();
    unsafe {
        let b = block(cups, 1, 26);
        put(b + trophy, 2u8);
        put(b + stars, 3u8);
        assert_eq!(get::<u8>(block(cups, 1, 25) + trophy - 1), 0);
        assert_eq!(get::<u8>(block(cups, 0, 26) + trophy), 0);
    }
    assert!(
        save.blocks
            .iter()
            .all(|block| block.iter().all(|&b| b == 0))
    );
    cups.records.commit(cups.table(), dir.path());

    // another run, the blocks elsewhere
    drop(save);
    let save = Save::new();
    let cups = two_cups();
    unsafe {
        let b = cups
            .records
            .trophy_block(cups.table(), at(&*save.blocks[1]), 1);
        assert_eq!((get::<u8>(b + trophy), get::<u8>(b + stars)), (2, 3));
        assert_eq!(get::<u8>(b + 0x688 + 26), 0);
    }
}

#[test]
fn without_room_for_a_table_the_game_has_its_own_address() {
    let (cups, table) = (two_cups(), records(None));
    // 32 tables: each another size
    for i in 0..32 {
        let size = 8 * (i + 1);
        assert_ne!(
            record_at(cups, 107, size, at(&*table), 0),
            at(&*table) + 107 * size
        );
    }
    assert_eq!(
        record_at(cups, 107, 8 * 33, at(&*table), 0),
        at(&*table) + 107 * 8 * 33
    );
    let block = unsafe { cups.records.trophy_block(cups.table(), 0x1000, 1) };
    assert_eq!(
        unsafe { get::<[u8; 0x188]>(block + 0x588 + 26) },
        [0; 0x188]
    );
}

// ---- Music and songs

fn redirect(cups: &Cups, path: &str) -> Option<&'static str> {
    name_at(cups.music.redirect(cups.table(), path.as_bytes()) as u64)
}

const FIRST_CIRCUIT: &str = "/Audio/Resource/Stream/pBGM_WU_FIRST_CIRCUIT_N.bfstm";

#[test]
fn a_course_stream_is_the_extra_tracks_own() {
    let cups = two_cups();
    assert_eq!(redirect(cups, FIRST_CIRCUIT), None); // no race yet
    race(cups, 124);
    assert_eq!(
        redirect(cups, FIRST_CIRCUIT),
        Some("/Audio/Resource/Stream/pBGM_CT_31_N.bfstm")
    );
    assert_eq!(
        redirect(cups, "Audio/Resource/Stream/pBGM_WU_FIRST_CIRCUIT_F.bfstm"),
        Some("Audio/Resource/Stream/pBGM_CT_31_F.bfstm")
    );
    for other in [
        "/Audio/Resource/Stream/BGM_MENU_SINGLE_MULTI.bfstm",
        "/Audio/Resource/Stream/pBGM_WU_OCEAN_REPLAY.bfstm",
        "/Audio/Resource/Stream/pBGM_WU_SNOW_MOUNTAIN_LAP2.bfstm",
        "/Audio/Resource/Stream/pBGM__N.bfstm",
        "/Course/CT_31/Course.bars",
    ] {
        assert_eq!(redirect(cups, other), None);
    }
    race(cups, 40);
    assert_eq!(redirect(cups, FIRST_CIRCUIT), None);
}

#[test]
fn the_races_music_switches_to_its_second_version_and_back() {
    let (cups, dir) = (two_cups(), Folder::new("switch"));
    dir.write("Audio/Resource/Stream/pBGM_CT_31_B_N.bfstm", "");
    set_env(c"DM_ROMFS_OVERLAY", Some(dir.path()));
    let switch = |playing| cups.music.switch(cups.table(), playing);
    race(cups, 124);
    assert!(switch(c"pBGM_WU_FIRST_CIRCUIT_N"));
    assert_eq!(
        redirect(cups, FIRST_CIRCUIT),
        Some("/Audio/Resource/Stream/pBGM_CT_31_B_N.bfstm")
    );
    assert!(switch(c"pBGM_WU_FIRST_CIRCUIT_F"));
    assert!(!cups.music.is_second());
    for other in [c"BGM_START_GRID_GP", c"pBGM_WU_OCEAN_REPLAY", c""] {
        assert!(!switch(other));
    }
    assert!(switch(c"pBGM_WU_FIRST_CIRCUIT_N"));
    race(cups, 124); // a new race starts with the first
    assert!(!cups.music.is_second());
    for id in [123, 40, -1] {
        race(cups, id); // CT_30 has no second, the others are not extra tracks
        assert!(!switch(c"pBGM_WU_DOSSUN_N"));
    }
}

#[test]
fn songs_are_in_the_games_language() {
    let (cups, dir) = (two_cups(), Folder::new("songs"));
    dir.write(
        "Peanuts/songs.tsv",
        "EUde\tCT_32\tA\tN\tMeer\tKomponist\n\
         EUen\tCT_32\tA\tN\tOcean\tSomeone\n\
         EUen\tCT_32\tB\tN\tOcean B\tOther\n\
         EUen\tCT_31\tA\tN\tPok\u{e9}mon \u{1f3b5}\tNintendo\n\
         EUen\tCT_33\tA\tN\tLaps\tx\n\
         EUen\tCT_33\tA\tF\tLast\tx\n\
         not a row\n",
    );
    set_env(c"DM_ROMFS_OVERLAY", Some(dir.path()));
    let song = |playing, own| {
        let text = |line: Line| {
            let end = line.iter().position(|&c| c == 0).unwrap();
            String::from_utf16(&line[..end]).unwrap()
        };
        let song = cups.music.song(cups.table(), playing, own);
        song.map(|(title, author)| format!("{} by {}", text(title), text(author)))
    };
    let some = |text: &str| Some(text.to_owned());

    race(cups, 125);
    assert_eq!(song(c"pBGM_WU_OCEAN_N", false), None); // no language yet
    redirect(cups, "/UI/cmn/menu.sarc");
    redirect(cups, "UI/EUen/message.sarcx");
    assert_eq!(cups.music.language.get(), None);
    redirect(cups, "/UI/EUen/message.sarc");
    redirect(cups, "/UI/EUde/message.sarc");
    assert_eq!(cups.music.language.get().unwrap(), "EUen"); // the first one is the game's

    let serial = cups.music.race_serial();
    race(cups, 125);
    assert_eq!(cups.music.race_serial(), serial + 1);
    assert_eq!(song(c"pBGM_WU_OCEAN_N", false), some("Ocean by Someone"));
    assert_eq!(song(c"pBGM_WU_OCEAN_F", false), some("Ocean by Someone"));
    assert_eq!(song(c"pBGM_WU_OCEAN_F", true), None); // its last lap has none of its own
    cups.music.second.store(true, Relaxed);
    assert_eq!(song(c"pBGM_WU_OCEAN_N", false), some("Ocean B by Other"));

    race(cups, 126);
    assert_eq!(song(c"pBGM_WII_MINE_N", false), some("Laps by x"));
    for own in [false, true] {
        assert_eq!(song(c"pBGM_WII_MINE_F", own), some("Last by x"));
    }
    cups.music.second.store(true, Relaxed);
    assert_eq!(song(c"pBGM_WII_MINE_N", false), None);

    race(cups, 124);
    let want = some("Pok\u{e9}mon \u{1f3b5} by Nintendo");
    assert_eq!(song(c"pBGM_WU_FIRST_CIRCUIT_N", false), want);
    assert_eq!(song(c"BGM_TITLE", false), None);
    for id in [40, 123] {
        race(cups, id);
        assert_eq!(song(c"pBGM_WU_OCEAN_N", false), None);
    }
}

#[test]
fn a_long_song_is_cut() {
    let length = |text: &str| {
        let dir = Folder::new(&format!("long-{}", text.len()));
        dir.write(
            "Peanuts/songs.tsv",
            &format!("EUen\tCT_31\tA\tN\t{text}\tx"),
        );
        set_env(c"DM_ROMFS_OVERLAY", Some(dir.path()));
        let cups = two_cups();
        redirect(cups, "UI/EUen/message.sarc");
        race(cups, 124);
        let (title, _) = cups.music.song(cups.table(), c"pBGM_X_N", false).unwrap();
        title.iter().position(|&c| c == 0)
    };
    assert_eq!(length(&"x".repeat(199)), Some(SONG_LEN - 2));
    // a pair is not split
    assert_eq!(
        length(&format!("{}\u{1f3b5}x", "x".repeat(61))),
        Some(SONG_LEN - 1)
    );
}

#[test]
fn the_trophy_pictures_and_rows_without_a_table_are_the_games() {
    // the library's own cups, as the HUD has them: no mod folder, so no table
    assert!(menu_text().is_none());
    assert_eq!((trophy_cup(26), sound_row(124)), (26, 124));
    assert_eq!(unsafe { trophy_block(0x1000, 26) }, 0x1000);
    assert!(!music_switch(c"pBGM_WU_OCEAN_N") && song(c"pBGM_WU_OCEAN_N", false).is_none());
    assert_eq!((race_serial(), music_is_second()), (0, false));
}

#[test]
fn the_hosts_hooks() {
    let hidden = |file: CString| unsafe { mk8_cups_save_hidden(file.as_ptr()) };
    assert_eq!(hidden(c"peanuts_extra_cups.bin".into()), 1);
    assert_eq!(hidden(c"userdata.dat".into()), 0);
    assert!(unsafe { mk8_cups_rom_redirect(c"/UI/cmn/menu.sarc".as_ptr()) }.is_null());
}
