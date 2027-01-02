// SPDX-License-Identifier: GPL-3.0-only
//! The cups table a mod brings, `romfs/Peanuts/cups.tsv` (dev.peanuts.mods.ModPort writes it), made
//! into the entries the game reads.

use std::ffi::{CStr, CString, c_char};
use std::fs;
use std::path::Path;
use std::str::from_utf8;

use crate::host;

pub const BASE_CUPS: i64 = 25;
pub const BASE_IDS: i64 = 123;
/// As many as CTGP Deluxe has, and the limit in the gates' checks (cups 25 to 40).
const MAX_CUPS: usize = 16;
pub const MAX_TRACKS: usize = 4 * MAX_CUPS;
/// The track enum's names in main, comma-separated.
const TRACK_ENUM: u64 = 0xed765d;
const MARIO_CIRCUIT: i32 = 16;

/// The game reads the entries in place, so a table stays where it is once it is loaded.
pub struct Table {
    pub cups: Vec<Cup>,
    /// Four a cup, from ID 123.
    pub tracks: Vec<Track>,
    /// A text pane of the main menu's layout and the game text it shows.
    pub menu: Option<(CString, u32)>,
    /// The player has the Booster Course Pass.
    pub has_pass: bool,
}

pub struct Cup {
    pub label: u32,
    pub icon: CString,
    /// The race HUD's two files of the icon.
    pub icon_files: [CString; 2],
    /// The game's layout of a cup: up to 8 tracks of {ID, platform prefix label or -1, name label, flag}.
    pub entry: [[i32; 4]; 8],
}

pub struct Track {
    pub folder: CString,
    pub picture: CString,
    /// A track of the game's whose sound bank and record places this one goes by.
    pub standin: i32,
    /// The game's track -> {cup, place} entries; an extra track is in no battle cup.
    pub race_map: [i32; 2],
    pub arena_map: [i32; 2],
}

impl Table {
    pub const EMPTY: Self = Self {
        cups: Vec::new(),
        tracks: Vec::new(),
        menu: None,
        has_pass: false,
    };

    pub fn cup(&self, cup: i64) -> Option<&Cup> {
        self.cups
            .get(usize::try_from(cup.wrapping_sub(BASE_CUPS)).ok()?)
    }

    pub fn track(&self, id: i64) -> Option<&Track> {
        self.tracks
            .get(usize::try_from(id.wrapping_sub(BASE_IDS)).ok()?)
    }

    /// The table of the first mod folder that has one. A damaged one is left out whole.
    pub fn load() -> Self {
        // the gates are in 4.0.1's main only (its patches.py rows are keyed by its build)
        let Some((path, text)) = overlay_file("Peanuts/cups.tsv") else {
            return Self::EMPTY;
        };
        let main = host::main().start;
        // SAFETY: 4.0.1 has the names there, as one C string.
        let names = (main != 0)
            .then(|| unsafe { CStr::from_ptr((main + TRACK_ENUM) as *const c_char).to_bytes() });
        let mut table = match Self::parse(&text, names.unwrap_or_default()) {
            Ok(table) => table,
            Err(line) => {
                let at = if line > 0 { "line " } else { "" };
                host::log(&format!("[RED] mk8 cups: {path} {at}{line}: no extra cups"));
                return Self::EMPTY;
            }
        };
        table.has_pass = host::has_add_on(1); // 0100152000023001
        host::log(&format!(
            "mk8 cups: {} extra cups ({} tracks from ID {BASE_IDS}) from {path}; Booster Course Pass {}",
            table.cups.len(),
            table.tracks.len(),
            if table.has_pass {
                "owned"
            } else {
                "not owned: page 2 shows the extra cups"
            }
        ));
        table
    }

    /// The rows, of fields between tabs:
    /// - `cup <name label> <icon name> <folder 1..4>`, in page order
    /// - `track <folder> <name label> <prefix label or -> <sound bank track>`
    /// - at most one `menutext <pane> <label>`: the main menu's pane that shows the game text of that
    ///   label, in the game's language (who made the port)
    ///
    /// The error is the line that is none of these, or 0 for a table without cups or a track's row.
    pub fn parse(text: &[u8], track_names: &[u8]) -> Result<Self, usize> {
        struct Row<'a> {
            folder: &'a str,
            label: u32,
            prefix: i32,
            bank: &'a str,
        }
        let (mut cups, mut rows, mut menu) = (Vec::new(), Vec::new(), None);
        for (n, line) in text.split(|&b| b == b'\n').enumerate() {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() || line[0] == b'#' {
                continue;
            }
            let fields: Vec<&[u8]> = line.split(|&b| b == b'\t').collect();
            let mut row = || -> Option<()> {
                match fields[..] {
                    [b"cup", label, icon, a, b, c, d] if cups.len() < MAX_CUPS => {
                        let folders = [name(a, 32)?, name(b, 32)?, name(c, 32)?, name(d, 32)?];
                        cups.push((number(label)?, name(icon, 32)?, folders));
                    }
                    [b"track", folder, label, prefix, bank] if rows.len() < MAX_TRACKS => {
                        rows.push(Row {
                            folder: name(folder, 32)?,
                            label: number(label)?,
                            prefix: if prefix == b"-" {
                                -1
                            } else {
                                number(prefix)? as i32
                            },
                            bank: name(bank, 32)?,
                        });
                    }
                    [b"menutext", pane, label] if menu.is_none() => {
                        menu = Some((c_string(name(pane, 24)?), number(label)?));
                    }
                    _ => return None,
                }
                Some(())
            };
            row().ok_or(n + 1)?;
        }
        if cups.is_empty() {
            return Err(0);
        }
        let mut table = Self {
            menu,
            ..Self::EMPTY
        };
        for (r, (label, icon, folders)) in (0..).zip(cups) {
            let mut entry = [[0; 4]; 8];
            for (k, folder) in (0..).zip(folders) {
                let row = rows.iter().find(|row| row.folder == folder).ok_or(0usize)?;
                let id = BASE_IDS as i32 + table.tracks.len() as i32;
                entry[k as usize] = [id, row.prefix, row.label as i32, 0];
                table.tracks.push(Track {
                    folder: c_string(folder),
                    picture: c_string(&format!("{folder}_00")),
                    standin: standin(track_names, row.bank),
                    race_map: [BASE_CUPS as i32 + r, k],
                    arena_map: [-1; 2],
                });
            }
            let file = |kind| c_string(&format!("UI/cmn/race/ym_CupIcon{icon}_{kind}.bntx"));
            table.cups.push(Cup {
                label,
                icon: c_string(icon),
                icon_files: [file("130x130^h"), file("Line^s")],
                entry,
            });
        }
        Ok(table)
    }
}

/// A name of letters, digits and `_`, shorter than `max`.
pub fn name(field: &[u8], max: usize) -> Option<&str> {
    let ok = !field.is_empty()
        && field.len() < max
        && field
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_');
    if ok { from_utf8(field).ok() } else { None }
}

fn number(field: &[u8]) -> Option<u32> {
    from_utf8(field).ok()?.trim_start().parse().ok()
}

fn c_string(name: &str) -> CString {
    CString::new(name).expect("a checked name")
}

/// The ID of a track whose sounds an extra track uses: its place in the track enum, less 1. Only a race
/// track with a record will do, not the seasons or the arenas.
fn standin(track_names: &[u8], bank: &str) -> i32 {
    track_names
        .split(|&b| b == b',')
        .position(|name| name.trim_ascii() == bank.as_bytes())
        .map(|place| place as i32 - 1)
        .filter(|id| matches!(id, 16..64 | 75..123))
        .unwrap_or(MARIO_CIRCUIT)
}

/// The mods' folders (`DM_ROMFS_OVERLAY`), the one that wins first.
fn overlay() -> Vec<String> {
    let folders = host::env(c"DM_ROMFS_OVERLAY").unwrap_or_default();
    let folders = folders.split(':').filter(|folder| !folder.is_empty());
    folders.map(str::to_owned).collect()
}

/// The first mod folder's file of that name: its path and what it holds.
pub fn overlay_file(file: &str) -> Option<(String, Vec<u8>)> {
    overlay().iter().find_map(|folder| {
        let path = format!("{folder}/{file}");
        let text = fs::read(&path).ok()?;
        Some((path, text))
    })
}

/// A mod folder has the file, as host_os/fs.rs would find it.
pub fn overlay_has(file: &str) -> bool {
    overlay()
        .iter()
        .any(|folder| Path::new(&format!("{folder}/{file}")).exists())
}
