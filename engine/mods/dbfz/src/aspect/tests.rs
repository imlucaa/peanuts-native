// SPDX-License-Identifier: GPL-3.0-only
//! The gate and the vertex hook against a host table of the test's, one shape at a time as the
//! launcher passes it (`DM_VK_PICTURE_ASPECT`). At main 1.33 the r.SetRes gate makes the width the
//! shape times the height (1440 rows docked when taller), the camera gate clears the letterbox and
//! picks `MaintainXFOV`, the first r.SetRes sets the vertex hook, and a 2D-layer draw asks for its
//! viewport through `vp_adjust`; at another build, 16:9 or no shape nothing changes. `dm_mod_init`
//! and the gate's number are mod_dbfz.c's: tests/test_dbfz_aspect_old_c.py has them.

use std::cell::{Cell, UnsafeCell};
use std::ffi::{CStr, c_char, c_int};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::*;
use crate::host::{Host, VertexHook, VpAdjust};

/// What the host answers.
#[derive(Clone, Copy)]
struct Fake {
    picture: Option<&'static CStr>,
    build: &'static CStr,
    hook: Option<VertexHook>,
    vp_calls: u32,
}
thread_local! {
    static FAKE: Cell<Fake> = const {
        Cell::new(Fake {
            picture: None,
            build: DBFZ_MAIN_BUILD,
            hook: None,
            vp_calls: 0,
        })
    };
    static VP: UnsafeCell<VpAdjust> = const {
        UnsafeCell::new(VpAdjust { on: 0, fx: 0.0, fy: 0.0, kx: 0.0, ky: 0.0 })
    };
}

fn set(change: impl FnOnce(&mut Fake)) {
    let mut fake = FAKE.get();
    change(&mut fake);
    FAKE.set(fake);
}

pub fn table() -> *const Host {
    #[cfg_attr(windows, link(name = "legacy_stdio_definitions"))]
    unsafe extern "C" {
        fn printf(format: *const c_char, ...);
    }
    unsafe extern "C" fn main_build() -> *const c_char {
        FAKE.get().build.as_ptr()
    }
    unsafe extern "C" fn frame() -> u64 {
        1
    }
    unsafe extern "C" fn vertex_hook(hook: VertexHook) -> c_int {
        set(|f| f.hook = Some(hook));
        0
    }
    unsafe extern "C" fn vp_adjust() -> *mut VpAdjust {
        set(|f| f.vp_calls += 1);
        VP.with(UnsafeCell::get)
    }
    unsafe extern "C" fn env_get(key: *const c_char) -> *const c_char {
        match FAKE.get().picture {
            Some(v) if unsafe { CStr::from_ptr(key) } == c"DM_VK_PICTURE_ASPECT" => v.as_ptr(),
            _ => ptr::null(),
        }
    }
    static HOST: Host = Host {
        abi: 1,
        size: size_of::<Host>() as u32,
        log: printf,
        module_base: None,
        guest_x18: None,
        pad_raw: None,
        aoc_usable: None,
        gate: None,
        hooks: None,
        main_build,
        frame,
        vertex_hook,
        vp_adjust,
        env_str: None,
        env_get: Some(env_get),
    };
    &HOST
}

/// The library as it is when the host has just opened it, this test's alone until the guard goes.
fn fresh(picture: Option<&'static CStr>, build: &'static CStr) -> MutexGuard<'static, ()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    set(|f| (f.picture, f.build, f.hook, f.vp_calls) = (picture, build, None, 0));
    SHAPE.store((-1.0f64).to_bits(), RELAXED);
    for n in [&WIN_W, &WIN_H, &LAST_SIZE] {
        n.store(0, RELAXED);
    }
    AXIS.store(-2, RELAXED);
    WANT_H.store(-1, RELAXED);
    ATTACHED.store(false, RELAXED);
    CAM_N.store(0, RELAXED);
    LIVE_N.store(0, RELAXED);
    NB_FRAME.store(0, RELAXED);
    for boxes in [&NB_CUR, &NB_GRP] {
        boxes.clear();
    }
    for boxes in [&NA_CUR, &NA_PREV] {
        boxes.clear();
    }
    guard
}

/// The sink's frame: x29 - 0x24 the width, x29 - 0x28 the height.
fn set_res(w: i32, h: i32) -> (i32, i32) {
    let mut frame = [0i32; 16];
    frame[3] = w;
    frame[2] = h;
    let mut regs = [0u64; 32];
    regs[29] = frame.as_mut_ptr() as u64 + 0x30;
    unsafe { dbfz_res_gate(regs.as_mut_ptr(), 0) };
    (frame[3], frame[2])
}

/// The cases of one shape: what handheld 1280x720 and docked 1920x1080, as the game asks, become.
fn case(
    picture: Option<&'static CStr>,
    build: &'static CStr,
    handheld: (i32, i32),
    docked: (i32, i32),
) {
    let _alone = fresh(picture, build);
    assert_eq!(set_res(1280, 720), handheld);
    assert_eq!(set_res(1920, 1080), docked);
    assert_eq!(set_res(1024, 1024), (1024, 1024)); // not one of the game's 16:9 sizes: left alone

    // the camera gate (parameter 1): a fight's view, the letterbox bit set and MaintainYFOV asked
    let mut vi = [0u32; 0x600 / 4];
    vi[0] = 100f32.to_bits();
    vi[1] = (-300f32).to_bits();
    vi[6] = 60f32.to_bits();
    vi[0x2c / 4] = 1;
    let mut axis = 0u8;
    let mut org = [0f32, 800.0, 0.0];
    let mut regs = [0u64; 32];
    regs[20] = vi.as_mut_ptr() as u64;
    regs[1] = &raw mut axis as u64;
    regs[3] = org.as_mut_ptr() as u64;
    unsafe { dbfz_res_gate(regs.as_mut_ptr(), 1) };
    let fov = f32::from_bits(vi[6]);
    if build != DBFZ_MAIN_BUILD || docked == (1920, 1080) {
        assert_eq!((vi[0x2c / 4], axis, fov), (1, 0, 60.0));
        assert_eq!(FAKE.get().hook.is_some(), build == DBFZ_MAIN_BUILD);
        return;
    }
    assert_eq!((vi[0x2c / 4], axis), (0, 1));
    if picture == Some(c"21:9") {
        // wider: the horizontal FOV widened by the window over 16:9 (the same 16:9 height of view)
        let wider = 2.0 * ((PI / 6.0).tan() * (2520.0 / 1080.0 / (16.0 / 9.0))).atan() * 180.0 / PI;
        assert!((f64::from(fov) - wider).abs() < 1e-3);
    } else {
        assert_eq!(fov, 60.0);
    }

    // the vertex hook, set at the first r.SetRes; a 2D-layer draw (48-byte vertices) in the help
    // bar's rows asks for its viewport once, squeezed about the help line
    let hook = FAKE.get().hook.expect("no vertex hook");
    let (w, h) = set_res(1920, 1080);
    let (w, h) = (w as f32, h as f32);
    let (x0, x1, y0, y1) = (
        0.3 * w / 10.0,
        0.7 * w / 10.0,
        0.87 * h / 10.0,
        0.92 * h / 10.0,
    );
    let (xs, ys) = ([x0, x1, x1, x0, x1, x0], [y0, y0, y1, y0, y1, y1]);
    let mut vb = [0f32; 6 * 12];
    for k in 0..6 {
        (vb[k * 12], vb[k * 12 + 1]) = (xs[k], ys[k]);
    }
    let vb = vb.as_ptr() as u64;
    let draw = |vs: u64, stride: u32| unsafe { hook(vs, vb, stride, 0, -1, 0, 0, 6, w, h) };
    let asked = || unsafe { VP.with(|v| (*v.get()).on) };
    set(|f| f.vp_calls = 0);
    draw(NATIVE_VS, NATIVE_STRIDE);
    assert_eq!((FAKE.get().vp_calls, asked()), (1, 1));
    let vp = unsafe { VP.with(|v| v.get().read()) };
    let s = f64::from(w) / f64::from(h);
    if s < 16.0 / 9.0 {
        assert_eq!(vp.kx, 1.0);
        assert!((vp.ky - (s / (16.0 / 9.0)) as f32).abs() < 1e-6);
        assert!((vp.fy - NATIVE_LINE).abs() < 1e-5);
    } else {
        assert_eq!(vp.ky, 1.0);
        assert!((vp.kx - ((16.0 / 9.0) / s) as f32).abs() < 1e-6);
        assert!((vp.fx - 0.5).abs() < 1e-5);
    }
    // a draw of other vertices: no request
    VP.with(|v| unsafe { (*v.get()).on = 0 });
    set(|f| f.vp_calls = 0);
    draw(1, 32);
    assert_eq!((FAKE.get().vp_calls, asked()), (0, 0));
}

#[test]
fn four_by_three() {
    case(Some(c"4:3"), DBFZ_MAIN_BUILD, (960, 720), (1920, 1440));
}

#[test]
fn twenty_one_by_nine() {
    case(Some(c"21:9"), DBFZ_MAIN_BUILD, (1680, 720), (2520, 1080));
}

#[test]
fn square() {
    case(Some(c"1:1"), DBFZ_MAIN_BUILD, (720, 720), (1440, 1440));
}

#[test]
fn the_games_own_shape() {
    case(Some(c"16:9"), DBFZ_MAIN_BUILD, (1280, 720), (1920, 1080));
}

#[test]
fn no_shape() {
    case(None, DBFZ_MAIN_BUILD, (1280, 720), (1920, 1080));
}

#[test]
fn another_build() {
    case(Some(c"4:3"), c"another build", (1280, 720), (1920, 1080));
}
