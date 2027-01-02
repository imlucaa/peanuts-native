// SPDX-License-Identifier: GPL-3.0-only
//! An extra track's race music, its second version and the songs' names.
//!
//! The game picks a track's music by the track's row of its sound parameters (Audio/Bin/slink2.bslnk,
//! main+0x7f560), and an extra track has its stand-in's. While one is raced, a course stream is served
//! from its own: `pBGM_<folder>_N`, or `_F` for the last lap. Some of CTGP Deluxe's tracks have a
//! second version beside it, `_B_N` and `_B_F`, and src/hud.rs switches to it in the race.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::str::from_utf8;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::table::{Table, Track, name, overlay_file, overlay_has};
use crate::host;

pub const SONG_LEN: usize = 64;
pub type Line = [u16; SONG_LEN];

const STREAMS: &str = "Audio/Resource/Stream/";

pub struct Music {
    /// The track of the race being loaded or run.
    race: AtomicI32,
    /// Counts the races.
    serial: AtomicU32,
    pub(super) second: AtomicBool,
    /// The game's language, the folder of the first `UI/<folder>/message.sarc` it opens.
    pub(super) language: OnceLock<String>,
    songs: OnceLock<Vec<Song>>,
    /// The stream logged last.
    logged: Mutex<String>,
}

struct Song {
    folder: String,
    version: u8, // A or B
    lap: u8,     // N, or F for the last
    title: Line,
    author: Line,
}

/// The lap (`N` or `F`) of a course music's name, `pBGM_<name>_N`.
fn course_music(name: &[u8]) -> Option<u8> {
    match name.strip_prefix(b"pBGM_")? {
        [name @ .., b'_', lap @ (b'N' | b'F')] if (1..32).contains(&name.len()) => Some(*lap),
        _ => None,
    }
}

impl Music {
    pub const fn new() -> Self {
        Self {
            race: AtomicI32::new(-1),
            serial: AtomicU32::new(0),
            second: AtomicBool::new(false),
            language: OnceLock::new(),
            songs: OnceLock::new(),
            logged: Mutex::new(String::new()),
        }
    }

    fn track<'a>(&self, cups: &'a Table) -> Option<&'a Track> {
        cups.track(self.race.load(Relaxed).into())
    }

    /// The course sound's set-up for a race, which starts with its music's first version.
    pub fn start_race(&self, id: i32) {
        self.second.store(false, Relaxed);
        self.serial.fetch_add(1, Relaxed);
        if let Some(language) = self.language.get() {
            self.songs.get_or_init(|| load_songs(language));
        }
        self.race.store(id, Relaxed);
    }

    pub fn race_serial(&self) -> u32 {
        self.serial.load(Relaxed)
    }

    pub fn is_second(&self) -> bool {
        self.second.load(Relaxed)
    }

    /// Switches the race's music to its other version, if `playing` is the race's and it has one. The
    /// caller then restarts it.
    pub fn switch(&self, cups: &Table, playing: &CStr) -> bool {
        let (Some(_), Some(track)) = (course_music(playing.to_bytes()), self.track(cups)) else {
            return false;
        };
        let folder = track.folder.to_string_lossy();
        if !overlay_has(&format!("{STREAMS}pBGM_{folder}_B_N.bfstm")) {
            return false;
        }
        let second = !self.second.fetch_xor(true, Relaxed);
        host::log(&format!(
            "mk8 cups: the race music of {folder} switched to its version {}",
            if second { 'B' } else { 'A' }
        ));
        true
    }

    /// The title and the composer of the race's music, `playing`, in its version. A last lap without a
    /// song of its own has the race's, unless `own` asks only for its own.
    pub fn song(&self, cups: &Table, playing: &CStr, own: bool) -> Option<(Line, Line)> {
        let lap = course_music(playing.to_bytes())?;
        let folder = self.track(cups)?.folder.as_bytes();
        let version = if self.is_second() { b'B' } else { b'A' };
        let mut best = None;
        for song in self.songs.get()? {
            if song.folder.as_bytes() != folder || song.version != version {
                continue;
            }
            if song.lap == lap {
                return Some((song.title, song.author));
            }
            if song.lap == b'N' && !own {
                best = Some((song.title, song.author));
            }
        }
        best
    }

    /// Another path of the game's RomFS to look for in the mods' folders before `path`, valid until this
    /// thread's next call; null for none. host_os/fs.rs serves it only when a mod folder has it.
    pub fn redirect(&self, cups: &Table, path: &[u8]) -> *const c_char {
        thread_local! { static OWN: RefCell<CString> = RefCell::default(); }
        let (slashes, file) = path.split_at(path.iter().take_while(|&&b| b == b'/').count());
        if let [b'U', b'I', b'/', language @ .., b'/'] =
            file.strip_suffix(b"message.sarc").unwrap_or_default()
        {
            if let (4, Some(language)) = (language.len(), name(language, 8)) {
                let _ = self.language.set(language.to_owned()); // the first one is the game's
            }
        }
        let lap = file
            .strip_prefix(STREAMS.as_bytes())
            .and_then(|file| course_music(file.strip_suffix(b".bfstm")?));
        let (Some(lap), Some(track)) = (lap, self.track(cups)) else {
            return std::ptr::null();
        };
        let folder = track.folder.to_string_lossy();
        let own = format!(
            "{}{STREAMS}pBGM_{folder}{}_{}.bfstm",
            "/".repeat(slashes.len()),
            if self.is_second() { "_B" } else { "" },
            char::from(lap)
        );
        let mut logged = self.logged.lock().unwrap();
        if *logged != own {
            host::log(&format!(
                "mk8 cups: {} of {folder}'s race is {own} (when a mod has it)",
                String::from_utf8_lossy(file)
            ));
            logged.clone_from(&own);
        }
        OWN.with_borrow_mut(|place| {
            *place = CString::new(own).expect("no NUL in a folder");
            place.as_ptr()
        })
    }
}

/// The songs of `romfs/Peanuts/songs.tsv` in a language: language folder, stream name, version A or B,
/// N or F, title, composer.
fn load_songs(language: &str) -> Vec<Song> {
    let Some((_, text)) = overlay_file("Peanuts/songs.tsv") else {
        return Vec::new();
    };
    let (mut songs, mut bad) = (Vec::new(), false);
    for line in text.split_inclusive(|&b| b == b'\n') {
        let line = line.split(|b| b"\r\n".contains(b)).next().unwrap_or(line);
        let fields: Vec<&[u8]> = line.split(|&b| b == b'\t').collect();
        let row = match fields[..] {
            [of, folder, &[version], &[lap], title, author] => {
                name(folder, 32).map(|folder| (of, folder, version, lap, title, author))
            }
            _ => None,
        };
        match row {
            Some((of, folder, version, lap, title, author)) if of == language.as_bytes() => {
                songs.push(Song {
                    folder: folder.to_owned(),
                    version,
                    lap,
                    title: utf16(title),
                    author: utf16(author),
                });
            }
            Some(_) => {}
            None => bad = true,
        }
    }
    let (red, left_out) = if bad {
        ("[RED] ", " (rows that are none left out)")
    } else {
        ("", "")
    };
    host::log(&format!(
        "{red}mk8 cups: {} songs of the mod in {language}{left_out}",
        songs.len()
    ));
    songs
}

/// A text as the game has it: cut to fit, and where it is no UTF-8.
fn utf16(text: &[u8]) -> Line {
    let text = from_utf8(text).or_else(|bad| from_utf8(&text[..bad.valid_up_to()]));
    let (mut line, mut n) = ([0; SONG_LEN], 0);
    for c in text.unwrap_or_default().chars() {
        if n >= SONG_LEN - 2 {
            break;
        }
        n += c.encode_utf16(&mut line[n..]).len();
    }
    line
}
