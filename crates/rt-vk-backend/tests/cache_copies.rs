// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Starts of one game whose shaders the engine edits in another way from one start to the next: the old pipelines stay in
//! the cache file and are counted, and once they are too many the file is started over. (Each start is a process of its own:
//! there is one cache in one.)
use rt_vk_backend::pipeline::cache::*;
use rt_vk_backend::pipeline::compile::{enter, leave, pn_compile_lock_install};
use rt_vk_backend::pipeline::modmap;
use rt_vk_backend::pipeline::vk::{Graphics, stage};
use std::ffi::{CString, c_int, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

const MB: usize = 1 << 20;
/// What one pipeline takes of the file.
const EACH: usize = MB;
const LIBRARY: u64 = 0x1234;

static MADE: AtomicU64 = AtomicU64::new(0);
static CLOCK: AtomicU64 = AtomicU64::new(1);
/// What the driver's cache holds: its header, then a megabyte for each pipeline, which starts with its module's words.
static HELD: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// `VkPipelineCacheCreateInfo`
#[repr(C)]
struct Info {
    kind: c_int,
    next: *const c_void,
    flags: u32,
    size: usize,
    data: *const u8,
}

type MakeGraphics =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const Graphics, *const c_void, *mut u64) -> c_int;

unsafe extern "C" fn create(
    _: *mut c_void,
    info: *const Info,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    unsafe {
        let i = &*info;
        *HELD.lock().unwrap() = match i.size {
            0 => header(),
            n => std::slice::from_raw_parts(i.data, n).to_vec(),
        };
        *out = 7;
    }
    0
}

unsafe extern "C" fn data(_: *mut c_void, _: u64, n: *mut usize, out: *mut u8) -> c_int {
    let held = HELD.lock().unwrap();
    unsafe {
        if !out.is_null() {
            out.copy_from_nonoverlapping(held.as_ptr(), held.len());
        }
        *n = held.len();
    }
    0
}

/// The driver: a pipeline its cache does not hold is added to it.
unsafe extern "C" fn compile(
    _: *mut c_void,
    cache: u64,
    _: u32,
    info: *const Graphics,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    assert_eq!(cache, 7);
    let module = unsafe { (*(*info).stages).module };
    let id = modmap::get(module).unwrap().to_le_bytes();
    let mut held = HELD.lock().unwrap();
    if !held[32..].chunks(EACH).any(|c| c[..8] == id) {
        held.extend(id);
        held.extend(vec![0; EACH - 8]);
    }
    unsafe { *out = 9 };
    0
}

extern "C" fn library() -> u64 {
    LIBRARY
}
extern "C" fn clock() -> u64 {
    CLOCK.fetch_add(100_000_000_000, SeqCst)
}

/// Version one, vendor, device and UUID 0.
fn header() -> Vec<u8> {
    let mut h = vec![0; 32];
    (h[0], h[4]) = (32, 1);
    h
}

/// A start that makes the pipelines of `shaders`, those below `edited` with their modules edited, and saves. The bytes read
/// from the file.
fn start(path: &Path, shaders: u64, edited: u64) -> usize {
    let file = CString::new(path.to_str().unwrap()).unwrap();
    let host = PnVkbCacheHost {
        device: null_mut(),
        create: create as *mut c_void,
        data: data as *mut c_void,
        merge: null_mut(),
        destroy: null_mut(),
        vendor: 0,
        device_id: 0,
        uuid: [0; 16],
        file: file.as_ptr(),
        folder: null(),
        driver: null(),
        generation: null(),
        off: false,
        guest_fp: false,
        keep: 50,
        made: MADE.as_ptr(),
        library: Some(library),
        list_keep: None,
        now: Some(clock),
        thread: None,
    };
    let mut graphics = compile as MakeGraphics as *mut c_void;
    let mut others = [null_mut(); 4];
    let mut read = 0;
    unsafe {
        let [a, b, c, d] = &mut others;
        pn_compile_lock_install(true, &mut graphics, a, b, c, d);
        pn_vkb_cache_open(&host);
        assert_eq!(pn_vkb_cache_read(&mut read), 7);
    }
    let entry = unsafe { std::mem::transmute::<*mut c_void, MakeGraphics>(graphics) };
    for key in 1..=shaders {
        let module = 0x100 + key;
        let words = key << 1 | u64::from(key <= edited);
        modmap::add(module, modmap::content_id(&[words as u32]));
        let stage = stage(1, module);
        let info = Graphics {
            stage_count: 1,
            stages: &stage,
            ..Graphics::default()
        };
        let token = enter(0, &[key], &[]);
        let mut pipeline = 0;
        let r = unsafe { entry(null_mut(), 7, 1, &info, null(), &mut pipeline) };
        leave(token, true);
        assert_eq!((r, pipeline), (0, 9));
        MADE.fetch_add(1, SeqCst);
    }
    pn_vkb_cache_save(1, 20, 150);
    read
}

/// The file's pipelines, and by its stamp how many are in use and how many are old.
fn holds(path: &Path) -> (usize, usize, usize) {
    let len = std::fs::metadata(path).unwrap().len() as usize;
    let s = rt_pso::stamp::load(&path.with_extension("bin.lib"));
    assert_eq!(s.lib, LIBRARY);
    let (used, old) = s.counts();
    ((len - 32) / EACH, used, old)
}

const RUN: &str = "CACHE_COPIES_RUN";

#[test]
fn old_copies_are_counted_and_dropped_at_a_later_start() {
    if let Ok(run) = std::env::var(RUN) {
        let mut it = run.splitn(4, ' ');
        let mut n = || it.next().unwrap().parse::<u64>().unwrap();
        let (shaders, edited, want) = (n(), n(), n());
        let read = start(Path::new(it.next().unwrap()), shaders, edited);
        assert_eq!(
            read,
            if want == 0 {
                0
            } else {
                32 + want as usize * EACH
            }
        );
        return;
    }
    let dir = std::env::temp_dir().join(format!("pipeline-cache-copies-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("own.bin");
    // `want`: the pipelines the start reads from the file
    let run = |shaders: u64, edited: u64, want: u64| {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .env(RUN, format!("{shaders} {edited} {want} {}", path.display()))
            .arg("old_copies_are_counted_and_dropped_at_a_later_start")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        holds(&path)
    };
    assert_eq!(run(40, 0, 0), (40, 40, 0));
    // the same again adds nothing
    assert_eq!(run(40, 0, 40), (40, 40, 0));
    // a short run with some of them edited, then the edits are off again: only the edited copies are old
    assert_eq!(run(15, 15, 40), (55, 40, 15));
    assert_eq!(run(40, 0, 55), (55, 40, 15));
    // edited again, all of them now: too many are old, so the next start reads nothing and makes each once
    assert_eq!(run(40, 40, 55), (80, 40, 40));
    assert_eq!(run(40, 40, 0), (40, 40, 0));
    std::fs::remove_dir_all(dir).unwrap();
}
