// SPDX-License-Identifier: GPL-3.0-only
//! DRAGON BALL FighterZ (0100A250097F0000, main 1.33) at the picture's shape (Game settings ›
//! Aspect ratio: 21:9, 4:3, 10:9, 1:1 or Screen shape).
//!
//! Unreal Engine 4.19 sizes its window, its render targets, its cameras' aspect and its UI's anchors
//! from GSystemResolution, which the `r.SetRes` sink sets (patches.tsv `OBS_DBFZ_RES` at
//! main+0x1e63a34, right after the sink parsed `<w>x<h>`). [`dbfz_res_gate`] makes the width the
//! shape times the height, rounded to a multiple of 8 (docked: 1920x1440 at 4:3, 2520x1080 at
//! 21:9). The cameras (`OBS_DBFZ_RES | 1 << 8`, [`view_constrain`]): no letterbox; taller keeps the
//! horizontal reach and sees more above and below, wider keeps the 16:9 height of view and sees more
//! of the stage at the sides (its walls are the game's own). The UI: its layout comes from the
//! game's own widgets, re-anchored by the pack step (packer/ue_ui_aspect.py, a `RomFS` overlay); the
//! vertex hook ([`ui_hook`]) scales full-screen 16:9 pictures to cover the window.
//!
//! The shape: `DM_DBFZ_ASPECT=<w>:<h>` or a ratio, else `DM_VK_PICTURE_ASPECT` (the launcher's
//! Aspect ratio, Screen shape included); none or 16:9 leaves the game's size. Read once (the sink
//! runs at start and at each operation mode change).
//!
//! The state is atomics where the C had plain statics: the same loads and stores, no lock. The
//! `mul_add`s are where the phone's build of the C fused (clang's `-ffp-contract=on`): the same bits.

use std::f64::consts::PI;
use std::ffi::{CStr, c_char, c_int, c_ulonglong};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::host;

#[cfg_attr(windows, link(name = "legacy_stdio_definitions"))]
unsafe extern "C" {
    fn sscanf(s: *const c_char, format: *const c_char, ...) -> c_int;
}
// libc's own readers of numbers, so that every value is taken as the C took it
unsafe extern "C" {
    fn atof(s: *const c_char) -> f64;
    fn atoi(s: *const c_char) -> c_int;
    fn strtof(s: *const c_char, end: *mut *const c_char) -> f32;
    fn strtoull(s: *const c_char, end: *mut *const c_char, base: c_int) -> c_ulonglong;
}

/// One line of the host's log, formatted by the host's `printf`.
macro_rules! log {
    ($format:literal $(, $arg:expr)*) => {
        // SAFETY: each argument is of the type its conversion takes.
        unsafe { host::logger()($format.as_ptr() $(, $arg)*) }
    };
}

const RELAXED: Ordering = Ordering::Relaxed;

/// A `float` static.
struct F32(AtomicU32);
impl F32 {
    const fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(RELAXED))
    }
    fn set(&self, v: f32) {
        self.0.store(v.to_bits(), RELAXED);
    }
}

/// `n++`, as a plain static counts.
fn count_up(n: &AtomicU32) -> u32 {
    let was = n.load(RELAXED);
    n.store(was.wrapping_add(1), RELAXED);
    was
}

/// The first 15 characters of a live switch's value, to act once when it changes.
struct Last([std::sync::atomic::AtomicU8; 16]);
impl Last {
    const fn new() -> Self {
        Self([const { std::sync::atomic::AtomicU8::new(0) }; 16])
    }
    /// True, keeping `e`, when it differs from what was kept.
    fn changed(&self, e: &CStr) -> bool {
        let e = e.to_bytes();
        let e = &e[..e.len().min(15)];
        let kept = self
            .0
            .iter()
            .map(|c| c.load(RELAXED))
            .take_while(|&c| c != 0);
        if kept.eq(e.iter().copied()) {
            return false;
        }
        for (i, c) in self.0.iter().enumerate() {
            c.store(e.get(i).copied().unwrap_or(0), RELAXED);
        }
        true
    }
}

/// A live switch's text, empty when unset.
fn live_or_empty(key: &CStr, b: &mut [u8; 32]) -> *const c_char {
    let e = host::live_env(key.as_ptr(), b);
    if e.is_null() { c"".as_ptr() } else { e }
}

/// A live switch's number, `unset` without one.
fn live_f32(key: &CStr, unset: f32) -> f32 {
    let mut b = [0; 32];
    let e = host::live_env(key.as_ptr(), &mut b);
    if e.is_null() {
        unset
    } else {
        // SAFETY: a C string.
        unsafe { strtof(e, ptr::null_mut()) }
    }
}

/// `e && *e`.
///
/// # Safety
/// `e` is null or a C string.
unsafe fn set_to_something(e: *const c_char) -> bool {
    // SAFETY: the caller's.
    !e.is_null() && unsafe { *e } != 0
}

const DBFZ_MAIN_BUILD: &CStr = c"39adb54619956c8e93d3a37777f32ece";

// the game window's size as r.SetRes set it last (the UI hook moves only what is drawn into the window itself)
static WIN_W: AtomicI32 = AtomicI32::new(0);
static WIN_H: AtomicI32 = AtomicI32::new(0);
fn window() -> (i32, i32) {
    (WIN_W.load(Ordering::SeqCst), WIN_H.load(Ordering::SeqCst))
}

// ---- The shape, the window's size and the cameras

/// # Safety
/// `e` is null or a C string.
unsafe fn parse_shape(e: *const c_char) -> f64 {
    // SAFETY: the caller's.
    if !unsafe { set_to_something(e) } {
        return 0.0;
    }
    let (mut w, mut h) = (0.0f64, 0.0f64);
    // SAFETY: a C string, and a double for each of the two conversions.
    let read = unsafe { sscanf(e, c"%lf:%lf".as_ptr(), &raw mut w, &raw mut h) };
    if read == 2 && w > 0.0 && h > 0.0 {
        return w / h;
    }
    // SAFETY: a C string.
    let w = unsafe { atof(e) };
    if w > 0.0 { w } else { 0.0 }
}

static SHAPE: AtomicU64 = AtomicU64::new((-1.0f64).to_bits());

/// The picture's width over its height, 0 for the game's own.
fn shape() -> f64 {
    let s = f64::from_bits(SHAPE.load(RELAXED));
    if s >= 0.0 {
        return s;
    }
    let mut src = c"DM_DBFZ_ASPECT";
    let mut e = host::env_get(src.as_ptr());
    // SAFETY: the host's answers, null or C strings.
    let mut s = unsafe {
        if !set_to_something(e) {
            src = c"DM_VK_PICTURE_ASPECT";
            e = host::env_get(src.as_ptr());
        }
        parse_shape(e)
    };
    // not `contains`: "inf:inf" makes a NaN, which is neither below nor above
    #[allow(clippy::manual_range_contains)]
    if s != 0.0 && (s < 0.4 || s > 4.0) {
        log!(
            c"[RED] dbfz aspect: %s=%s is out of range (0.4 to 4): the game's own size",
            src.as_ptr(),
            e
        );
        s = 0.0;
    }
    if s != 0.0 && (s - 16.0 / 9.0).abs() < 0.01 {
        s = 0.0;
    }
    SHAPE.store(s.to_bits(), RELAXED);
    if s != 0.0 {
        log!(
            c"dbfz aspect: the game renders at %.4f (%s=%s)",
            s,
            src.as_ptr(),
            e
        );
    } else {
        log!(c"dbfz aspect: the game's own 16:9 size (no picture shape)");
    }
    s
}

/// # Safety
/// `at` is a mapped guest address.
unsafe fn rf(at: *const f32, i: usize) -> f32 {
    // SAFETY: the caller's.
    unsafe { at.add(i).read_unaligned() }
}

/// `DM_DBFZ_CAM_LOG=<n>` (live, `DM_CTL` env): logs the next n views (`FMinimalViewInfo`: location
/// +0, rotation +0xc, FOV +0x18, aspect ratio +0x28) with the frame number.
///
/// # Safety
/// `vi` is the gate's view info.
unsafe fn cam_log(vi: *const u8, axis: c_int) {
    static N: AtomicU32 = AtomicU32::new(0);
    static LAST: Last = Last::new();
    static LEFT: AtomicI32 = AtomicI32::new(0);
    if count_up(&N) & 63 == 0 {
        let mut b = [0; 32];
        let e = live_or_empty(c"DM_DBFZ_CAM_LOG", &mut b);
        // SAFETY: a C string.
        if LAST.changed(unsafe { CStr::from_ptr(e) }) {
            // SAFETY: as above.
            LEFT.store(unsafe { atoi(e) }, RELAXED);
        }
    }
    let left = LEFT.load(RELAXED);
    if left <= 0 {
        return;
    }
    LEFT.store(left - 1, RELAXED);
    let v = vi.cast::<f32>();
    // SAFETY: the view info's first eleven floats.
    let v = |i| f64::from(unsafe { rf(v, i) });
    log!(
        c"dbfz cam f%llu loc %.1f %.1f %.1f rot %.2f %.2f %.2f fov %.3f aspect %.4f axis %d",
        host::frame() as c_ulonglong,
        v(0),
        v(1),
        v(2),
        v(3),
        v(4),
        v(5),
        v(6),
        v(10),
        axis
    );
}

// live DM_DBFZ_VSCAM: the VS screen covers the window (1) or keeps its bands (0)
static VSCAM: AtomicBool = AtomicBool::new(true);

// The character select's dolly, its switches as read last
static CAM_N: AtomicU32 = AtomicU32::new(0);
static ZOOM: F32 = F32::new(1.15);
static D1: F32 = F32::new(680.0);
static D2: F32 = F32::new(3650.0);
static BACK: F32 = F32::new(-1.0);
static SHIFT: F32 = F32::new(-1.0);
static SAID: F32 = F32::new(0.0);

static AXIS: AtomicI32 = AtomicI32::new(-2);

/// The camera's aspect axis constraint, 255 without one.
///
/// # Safety
/// `ax` is null or a mapped byte.
unsafe fn constraint(ax: *const u8) -> c_int {
    // SAFETY: the caller's.
    if ax.is_null() {
        255
    } else {
        c_int::from(unsafe { *ax })
    }
}

/// Param 1: `FMinimalViewInfo::CalculateProjectionMatrixGivenView` about to read
/// `bConstrainAspectRatio` (bit 0 of [x20+0x2c]); x1 the aspect axis constraint (a byte: 0
/// `MaintainYFOV`, 1 `MaintainXFOV`, 2 `MajorAxisFOV`). At a picture shape the game's cameras ask
/// for 16:9 with the constraint on, which letterboxes the view inside the window; cleared, the
/// projection follows the window, and `MaintainXFOV` keeps the fighters' horizontal reach
/// (`DM_DBFZ_AXIS=0/1/2` picks another, -1 leaves it).
///
/// # Safety
/// `regs` are that site's registers.
unsafe fn view_constrain(regs: *mut u64) {
    // SAFETY: the gate's frame.
    let (vi, ax, org) = unsafe {
        (
            *regs.add(20) as *mut u8,
            *regs.add(1) as *mut u8,
            *regs.add(3) as *mut f32,
        )
    };
    if shape() == 0.0 {
        // SAFETY: the site's view info.
        unsafe { cam_log(vi, constraint(ax)) };
        return;
    }
    // SAFETY: the view info.
    unsafe {
        if *vi.add(0x2c) & 1 != 0 {
            *vi.add(0x2c) &= !1;
        }
    }
    let mut axis = AXIS.load(RELAXED);
    if axis == -2 {
        let e = host::env_get(c"DM_DBFZ_AXIS".as_ptr());
        // SAFETY: null or a C string.
        axis = unsafe { if set_to_something(e) { atoi(e) } else { 1 } };
        AXIS.store(axis, RELAXED);
        log!(
            c"dbfz aspect: camera letterbox off, aspect axis %d (DM_DBFZ_AXIS)",
            axis
        );
    }
    // SAFETY: x1 is null or the constraint's byte, here and in `constraint`.
    unsafe {
        if (0..=2).contains(&axis) && !ax.is_null() && c_int::from(*ax) != axis {
            *ax = axis as u8;
        }
        cam_log(vi, constraint(ax));
    }
    // Character select: its backdrop is a flat 16:9 card filling the fixed menu camera's view (loc
    // 0 800 0, yaw -90, FOV 54) far behind the fighters, so another shape sees black past the card
    // (above and below it when taller, beside it when wider). Zooming until the card covers would
    // cut the team's third fighter at the side (taller) or make the fighters too big for the roster
    // (wider), so the camera dollies: it backs off along its axis
    // (FSceneViewProjectionData::ViewOrigin, x3) and narrows its field of view by the same factor at
    // the fighters' depth d1, which keeps the fighters' size and place while the card, at depth d2,
    // grows until it covers. The fighters keep a 1.15 zoom against 16:9 when taller
    // (DM_DBFZ_COVER, live; the third fighter just inside), their 16:9 framing when wider. What the
    // dolly cannot cover (d2 too near) is left at the bottom: the view shifts up with the view info's
    // off-centre projection offset (+0x550) until the card's top meets the window's top. Depths
    // measured at 21:9 (the card's width at 100, 200 and 300 back: d2 3644, 3646, 3700; the
    // fighters' drift: 550 for a team's back member to 720 for the front ones, d1 680 between). The
    // back member then drifts at most 2 % of the width toward the middle. Live: DM_DBFZ_CS_D1 / _D2
    // (depths), _BACK (a fixed dolly, for measuring), _SHIFT. The view info is a copy made for each
    // projection, so its fields are set afresh every time (the cam log shows the game's own values,
    // never these)
    if count_up(&CAM_N) & 63 == 0 {
        ZOOM.set(live_f32(c"DM_DBFZ_COVER", 1.15));
        D1.set(live_f32(c"DM_DBFZ_CS_D1", 680.0));
        D2.set(live_f32(c"DM_DBFZ_CS_D2", 3650.0));
        BACK.set(live_f32(c"DM_DBFZ_CS_BACK", -1.0));
        SHIFT.set(live_f32(c"DM_DBFZ_CS_SHIFT", -1.0));
    }
    let (zoom, d1, d2, back, shift) = (ZOOM.get(), D1.get(), D2.get(), BACK.get(), SHIFT.get());
    let v = vi.cast::<f32>();
    // SAFETY: the view info's floats, here and below.
    let (off, f) = unsafe { (vi.add(0x550).cast::<f32>(), |i| rf(v, i)) };
    let (w, h) = window();
    let win = if w > 0 && h > 0 {
        f64::from(w) / f64::from(h)
    } else {
        shape()
    };
    let fw = win / (16.0 / 9.0); // fw > 1: wider than 16:9
    let pose =
        f(0) == 0.0 && f(1) == 800.0 && f(2) == 0.0 && f(3) == 0.0 && f(4) == -90.0 && f(5) == 0.0;
    let fov = f(6);
    let set_fov = |to: f64| {
        // SAFETY: the view info's field of view.
        unsafe { v.add(6).write_unaligned(to as f32) };
    };
    if pose && fov == 54.0 && win > 0.0 && (fw - 1.0).abs() > 0.005 && zoom >= 1.0 {
        // the fighters' zoom against 16:9; the card's growth that covers
        let z = if fw < 1.0 { f64::from(zoom) } else { 1.0 / fw };
        let need = if fw < 1.0 {
            1.0 / (fw * f64::from(zoom))
        } else {
            fw
        };
        let dz = if back >= 0.0 {
            f64::from(back)
        } else if f64::from(d2) > need * f64::from(d1) * 1.001 {
            // d1 * d2 in floats, as the C
            f64::from(d1 * d2) * (need - 1.0) / (-need).mul_add(f64::from(d1), f64::from(d2))
        } else {
            0.0
        };
        let (d1, d2) = (f64::from(d1), f64::from(d2));
        let got = if dz > 0.0 && d2 > 0.0 {
            (d1 + dz) * d2 / (d1 * (d2 + dz))
        } else {
            1.0
        };
        if dz > 0.0 && !org.is_null() {
            // (yaw -90: the camera looks down -Y; backing off is +Y)
            // SAFETY: the view origin.
            unsafe {
                org.add(1)
                    .write_unaligned(org.add(1).read_unaligned() + dz as f32)
            };
        }
        let k = if dz > 0.0 && !org.is_null() {
            d1 / (d1 + dz)
        } else {
            1.0
        };
        set_fov(2.0 * ((27.0 * PI / 180.0).tan() / z * k).atan() * 180.0 / PI);
        // (taller: the card's half-height in NDC)
        let half = if fw < 1.0 {
            fw * f64::from(zoom) * got
        } else {
            1.0
        };
        let sh = if shift >= 0.0 {
            f64::from(shift)
        } else if half < 1.0 {
            1.0 - half
        } else {
            0.0
        };
        if sh > 0.0 {
            // SAFETY: the off-centre offset's y.
            unsafe { off.add(1).write_unaligned(-sh as f32) };
        }
        if SAID.get() != (fw + dz + sh) as f32 {
            SAID.set((fw + dz + sh) as f32);
            // SAFETY: the field just set.
            let now = f64::from(unsafe { rf(v, 6) });
            log!(
                c"dbfz aspect: character select camera at %.3f: fighters zoom %.3f, %.0f back (card %.3f of %.3f needed), FOV 54 \xe2\x86\x92 %.2f, shifted up %.3f (DM_DBFZ_COVER, DM_DBFZ_CS_*)",
                fw,
                z,
                dz,
                got,
                need,
                now,
                sh
            );
        }
    }
    // Wider than 16:9: the game's cameras keep their 16:9 height of view (MaintainXFOV with the
    // horizontal FOV widened by the shape's factor), so the fight is framed as at 16:9 and more of
    // the stage shows at the sides; the walls and the camera's limits are the game's own
    else if fw > 1.005 && !pose && fov > 1.0 && fov < 170.0 {
        set_fov(2.0 * ((f64::from(fov) * PI / 360.0).tan() * fw).atan() * 180.0 / PI);
    }
    // Taller: the VS screen (the teams' line-up before a battle) is a scene of its own seen by a
    // camera at the origin with no rotation and a FOV of 90; at a taller window it left bands of
    // about 100 rows above and below. It keeps the 16:9 height of view instead (its horizontal FOV
    // narrowed by f), so its picture covers the window with its sides cut, about as much as 16:9
    // itself cuts of the plates (ui_element scales the VS screen's dragon balls the same way).
    // DM_DBFZ_VSCAM=0 (live) leaves it
    else if fw < 0.995
        && f(0) == 0.0
        && f(1) == 0.0
        && f(2) == 0.0
        && f(3) == 0.0
        && f(4) == 0.0
        && f(5) == 0.0
        && fov == 90.0
        && VSCAM.load(RELAXED)
    {
        set_fov(2.0 * ((45.0 * PI / 180.0).tan() * fw).atan() * 180.0 / PI);
    }
}

static WANT_H: AtomicI32 = AtomicI32::new(-1);
static LAST_SIZE: AtomicI32 = AtomicI32::new(0);

/// The gate's handler, which dbfz_aspect.c registers: x29 = sp + 0x30 in the sink, the parsed width
/// at [sp+0xc], the height at [sp+8]. Param 1 is the cameras' ([`view_constrain`]).
///
/// # Safety
/// The host calls it at a site of games/0100A250097F0000/patches.tsv with that site's registers.
#[unsafe(no_mangle)]
unsafe extern "C" fn dbfz_res_gate(regs: *mut u64, param: c_int) {
    // SAFETY: the host's C string.
    if unsafe { CStr::from_ptr(host::main_build()) } != DBFZ_MAIN_BUILD {
        return;
    }
    ui_attach_once();
    if param == 1 {
        // SAFETY: the cameras' site.
        unsafe { view_constrain(regs) };
        return;
    }
    let s = shape();
    if s == 0.0 {
        return;
    }
    // SAFETY: the sink's frame.
    let x29 = unsafe { *regs.add(29) };
    let (pw, ph) = (
        x29.wrapping_sub(0x24) as *mut i32,
        x29.wrapping_sub(0x28) as *mut i32,
    );
    // SAFETY: the two parsed numbers.
    let (w, mut h) = unsafe { (pw.read_unaligned(), ph.read_unaligned()) };
    // only the game's 16:9 sizes
    if w <= 0 || h <= 0 || (f64::from(w) / f64::from(h) - 16.0 / 9.0).abs() > 0.02 {
        return;
    }
    // Docked, the game renders 1440 rows instead of 1080 at a picture shape (1920x1440 at 4:3,
    // downsampled to the screen): the Retroid Pocket Nova's Adreno 740 draws a battle in 7-8 ms
    // there (5 ms at 1440x1080), 60 fps held. DM_DBFZ_HEIGHT=<rows> picks another height (1080: the
    // game's own)
    let mut want_h = WANT_H.load(RELAXED);
    if want_h < 0 {
        let e = host::env_get(c"DM_DBFZ_HEIGHT".as_ptr());
        // SAFETY: null or a C string.
        want_h = unsafe { if set_to_something(e) { atoi(e) } else { 1440 } };
        if !(360..=2160).contains(&want_h) {
            want_h = 1080;
        }
        WANT_H.store(want_h, RELAXED);
        log!(c"dbfz aspect: docked height %d (DM_DBFZ_HEIGHT)", want_h);
    }
    // (wider: the game's 1080 rows, already more pixels than its 1920x1080)
    if want_h != 0 && h == 1080 && s < 16.0 / 9.0 {
        h = want_h;
        // SAFETY: as above.
        unsafe { ph.write_unaligned(h) };
    }
    // lround, then the C's (int32_t) and its int arithmetic
    let nw = ((f64::from(h) * s / 8.0).round() as i64 as i32).wrapping_mul(8);
    if nw < 64 {
        return;
    }
    // SAFETY: as above.
    unsafe { pw.write_unaligned(nw) };
    WIN_W.store(nw, Ordering::SeqCst);
    WIN_H.store(h, Ordering::SeqCst);
    let size = nw.wrapping_mul(4096).wrapping_add(h);
    if LAST_SIZE.load(RELAXED) != size {
        LAST_SIZE.store(size, RELAXED);
        log!(
            c"dbfz aspect: r.SetRes %dx%d \xe2\x86\x92 %dx%d",
            w,
            h,
            nw,
            h
        );
    }
}

// ---- The UI at the picture's shape
//
// The layout itself comes from the game's widgets: every screen is laid out on a fixed 3840x2160
// frame in the middle of the window, and the pack step re-anchors the game's own widget packages so
// that a taller window lays the UI out to its edges (packer/ue_ui_aspect.py: a patch pak, the RomFS
// overlay the launcher passes at any shape but 16:9). What the widgets cannot do is make a 16:9
// picture cover another shape: a frame-sized Image (the title's art, the menus' backgrounds) keeps
// its 16:9 size, centred. Those are scaled here about the window's centre until they cover it (their
// sides cut when taller, their top and bottom when wider), before the GPU reads them. Slate draws
// them with a plain ortho of the window (FSlateVertex: 40 bytes, the position at +24); an element is
// a run of triangles over a contiguous range of vertices. Slate rebuilds its vertices every frame;
// the y written last for an address is remembered, so a vertex is never scaled twice (a batch drawn
// again, a buffer kept). DM_DBFZ_UI=0 (live) leaves the pictures as the game draws them;
// DM_DBFZ_UI_LOG=<n> (live) logs the next n elements' boxes; DM_DBFZ_UI_VS adds vertex shader keys
// (hex, comma-separated)

const UI_VS_MAX: usize = 16;
const SLATE_VS: [u64; 2] = [0x7856_974b_eed8_b7ac, 0x90e6_2c0c_44b5_e135];
static UI_VS: [AtomicU64; UI_VS_MAX] = {
    let mut keys = [const { AtomicU64::new(0) }; UI_VS_MAX];
    keys[0] = AtomicU64::new(SLATE_VS[0]);
    keys[1] = AtomicU64::new(SLATE_VS[1]);
    keys
};
static UI_NVS: AtomicUsize = AtomicUsize::new(SLATE_VS.len());
static UI_ON: AtomicBool = AtomicBool::new(true);
static UI_LOGLEFT: AtomicI32 = AtomicI32::new(0);
static LIVE_N: AtomicU32 = AtomicU32::new(0);
static LOG_LAST: Last = Last::new();

fn ui_live() {
    if count_up(&LIVE_N) & 255 != 0 {
        return;
    }
    let mut b = [0; 32];
    let zero = |e: *const c_char| {
        // SAFETY: null or a C string.
        !e.is_null() && unsafe { *e } == b'0' as c_char
    };
    UI_ON.store(
        !zero(host::live_env(c"DM_DBFZ_UI".as_ptr(), &mut b)),
        RELAXED,
    );
    let e = live_or_empty(c"DM_DBFZ_UI_LOG", &mut b);
    // SAFETY: a C string.
    unsafe {
        if LOG_LAST.changed(CStr::from_ptr(e)) && atoi(e) > 0 {
            UI_LOGLEFT.store(atoi(e), RELAXED);
        }
    }
    VSCAM.store(
        !zero(host::live_env(c"DM_DBFZ_VSCAM".as_ptr(), &mut b)),
        RELAXED,
    );
}

/// Takes one of the element log's lines, if any is left.
fn ui_log_line() -> bool {
    let left = UI_LOGLEFT.load(RELAXED);
    if left > 0 {
        UI_LOGLEFT.store(left - 1, RELAXED);
    }
    left > 0
}

const UI_SEEN_LEN: usize = 1 << 16;
// address >> 2 << 32 | the y bits written there
static UI_SEEN: [AtomicU64; UI_SEEN_LEN] = [const { AtomicU64::new(0) }; UI_SEEN_LEN];

fn ui_is_slate(vs: u64) -> bool {
    UI_VS[..UI_NVS.load(RELAXED)]
        .iter()
        .any(|k| k.load(RELAXED) == vs)
}

fn ui_slot(a: u64) -> &'static AtomicU64 {
    &UI_SEEN[(a >> 3) as usize & (UI_SEEN_LEN - 1)]
}

fn ui_done(a: u64, ybits: u32) -> bool {
    let e = ui_slot(a).load(RELAXED);
    (e >> 32) as u32 == (a >> 2) as u32 && e as u32 == ybits
}

fn ui_mark(a: u64, ybits: u32) {
    ui_slot(a).store(u64::from((a >> 2) as u32) << 32 | u64::from(ybits), RELAXED);
}

/// The box around the points given so far. Compared one by one, as the C: a NaN moves nothing.
#[derive(Clone, Copy)]
struct NBox {
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
}

impl NBox {
    const EMPTY: Self = Self {
        x0: 1e30,
        x1: -1e30,
        y0: 1e30,
        y1: -1e30,
    };

    fn add(&mut self, x: f32, y: f32) {
        if x < self.x0 {
            self.x0 = x;
        }
        if x > self.x1 {
            self.x1 = x;
        }
        if y < self.y0 {
            self.y0 = y;
        }
        if y > self.y1 {
            self.y1 = y;
        }
    }
}

/// One element's vertices, `lo` to `hi`, in a window of `w_win` by `h_win`; `s` is the window's shape
/// over 16:9 (below 1 taller, above 1 wider).
///
/// # Safety
/// Vertices `lo` to `hi` of `vb` are the draw's, 40 bytes each.
unsafe fn ui_element(vb: u64, lo: i64, hi: i64, w_win: f32, h_win: f32, s: f32) {
    if lo < 0 || hi < lo || hi.wrapping_sub(lo) > 4096 {
        return;
    }
    // the position of vertex v, at +24
    let at = |v: i64| {
        vb.wrapping_add((v as u64).wrapping_mul(40))
            .wrapping_add(24) as *mut f32
    };
    // SAFETY: a vertex of the draw, here and in the loops.
    let (y0p, b0) = unsafe {
        let y0p = at(lo).add(1);
        (y0p as u64, y0p.cast::<u32>().read_unaligned())
    };
    if ui_done(y0p, b0) {
        return;
    }
    let mut b = NBox::EMPTY;
    for v in lo..=hi {
        // SAFETY: as above.
        let (y, x) = unsafe { (at(v).add(1).read_unaligned(), at(v).read_unaligned()) };
        if y.is_nan() || x.is_nan() || y < -4.0 * h_win || y > 5.0 * h_win {
            return;
        }
        b.add(x, y);
    }
    let NBox { x0, x1, y0, y1 } = b;
    // A 16:9 picture: taller, the window's width and 16:9 tall, anywhere up the window (a movie's
    // image is anchored at the top left: it showed at the top with black below); it is scaled about
    // its own centre and moved to the window's. Up to 1.1 times 16:9 tall and 1.35 times as wide:
    // the Arcade map's field is drawn 3840x2304 and its grid 5000x2304 (left as they were, they
    // ended 0.1 of the window short of the top and bottom edges)
    let bw = if s > 1.0 { h_win * 16.0 / 9.0 } else { w_win };
    let bh = if s > 1.0 { h_win } else { w_win * 9.0 / 16.0 };
    let k = if s > 1.0 { s } else { 1.0 / s };
    let (cx, cy, w, h) = (w_win * 0.5, h_win * 0.5, x1 - x0, y1 - y0);
    // Wider, a full-height picture about 16:9 wide (up to 1.2 times: the title's art is drawn 2048
    // wide at 1080 rows) that spans the centred 16:9 band, or one the size of the 16:9 frame
    // anywhere across (a frame-sized image anchored at the left: the title's sky), is scaled about
    // its own centre to the window's
    let (py, px) = ((y0 + y1) * 0.5, (x0 + x1) * 0.5);
    let pic = UI_ON.load(RELAXED)
        && if s > 1.0 {
            w >= 0.98 * bw
                && w <= 1.2 * bw
                && h >= 0.95 * h_win
                && ((x0 <= (-0.49f32).mul_add(bw, cx) && x1 >= 0.49f32.mul_add(bw, cx))
                    || (w <= 1.02 * bw && h <= 1.05 * h_win && y0 >= -0.02 * h_win))
        } else {
            w >= 0.98 * bw
                && w <= 1.35 * bw
                && h >= 0.97 * bh
                && h <= 1.1 * bh
                && (px - cx).abs() < 0.03 * w_win
                && y0 >= -0.02 * h_win
                && y1 <= 1.02 * h_win
        };
    if ui_log_line() {
        log!(
            c"dbfz ui el %c %.0fx%.0f %#llx v%lld+%lld x %.1f-%.1f y %.1f-%.1f",
            c_int::from(if pic { b'C' } else { b'-' }),
            f64::from(w_win),
            f64::from(h_win),
            vb as c_ulonglong,
            lo,
            hi - lo + 1,
            f64::from(x0),
            f64::from(x1),
            f64::from(y0),
            f64::from(y1)
        );
    }
    if !pic {
        return;
    }
    for v in lo..=hi {
        // SAFETY: as above; the vertices are the game's to rewrite here.
        unsafe {
            let xp = at(v);
            let yp = xp.add(1);
            let y = (yp.read_unaligned() - py).mul_add(k, cy);
            xp.write_unaligned((xp.read_unaligned() - px).mul_add(k, cx));
            yp.write_unaligned(y);
            ui_mark(yp as u64, y.to_bits());
        }
    }
}

/// The draw's vertex `t`: counted from `first`, or through the index buffer (`itype` 1: u16, 2:
/// u32, else u8) from `bv`.
///
/// # Safety
/// `ib` is 0 or the draw's index buffer and `t` one of its indices.
unsafe fn vertex(ib: u64, itype: c_int, bv: i32, first: i32, t: i32) -> i64 {
    if ib == 0 {
        return i64::from(first) + i64::from(t);
    }
    let at = |size: u64| ib.wrapping_add((i64::from(t) as u64).wrapping_mul(size));
    // SAFETY: the caller's.
    let i = unsafe {
        match itype {
            1 => i64::from((at(2) as *const u16).read_unaligned()),
            2 => i64::from((at(4) as *const u32).read_unaligned()),
            _ => i64::from(*(at(1) as *const u8)),
        }
    };
    i64::from(bv) + i
}

/// The x and y of vertex `v`, `stride` bytes each.
///
/// # Safety
/// The vertex is the draw's.
unsafe fn position(vb: u64, v: i64, stride: u32) -> (f32, f32) {
    let p = vb.wrapping_add((v as u64).wrapping_mul(u64::from(stride))) as *const f32;
    // SAFETY: the caller's.
    unsafe { (p.read_unaligned(), p.add(1).read_unaligned()) }
}

// The game's own 2D layer (not Slate: the help bar, the title's Play online / offline menu, the team
// lists, the loading icon drawn while a screen loads, fades) is laid out on 16:9 and drawn stretched
// to the window: at 4:3 its letters, icons and windows stood 4/3 too tall (the loading icon's circle
// an upright oval). Its draws are scaled back to 16:9 proportions: taller, its height about the
// centre of the group the draw belongs to (below), or about the help line for the help bar, so every
// piece stays where the game puts it and a menu's pieces stay together; wider, its width about the
// window's centre, so the layer keeps its 16:9 layout in the middle band like the menus (each draw
// about its own centre pulled a help line's text away from the button icons drawn between its
// words). A single draw over 0.3 of the height, or one over 0.9 of the width that is no help bar's
// band (a fade, the loading screen's black) is left as the game draws it: anchoring the layer's
// pieces at edges instead (v64: the top half to the top, the rest to the help line) split lists and
// menus and left fades with gaps.
// Its space is the window over 10 (192x144 at 1920x1440). Taken once from the widest draw seen (v83
// and before), it grew for good when a piece slid in past the right edge, somewhere in a long
// session: every later decision used a wrong height (fades no longer across the window joined menus
// and were squeezed into partial black, the pause menu stayed stretched, help bars sat 30-40 rows
// too high over the rosters above them).
// The draw is not rewritten: the game may write a buffer for its next frame before the GPU has read
// the one scaled for this frame (v64-v72 rewrote the vertices: the button icons of the help lines
// showed at their stretched size every other frame and trembled). The hook reads the draw's box and
// asks the renderer for this draw's viewport squeezed about the box's centre (the host table's
// vp_adjust, dm_mod.h), which travels with the draw in the command buffer. Vertices: 48 bytes, x y
// at +0.
const NATIVE_STRIDE: u32 = 48;
const NATIVE_VS: u64 = 0xa703_6837_0bfa_7097;
static NATIVE_WIDE: AtomicU32 = AtomicU32::new(0); // draws past the layer's width named so far

// Groups: a menu is several draws (the pause menu: its panel, the list's text, the highlight bar,
// the cursor's orb, the title), and the list's text comes as one draw or in pieces from frame to
// frame. Scaled each about its own centre, the pieces parted (the bar off its row) and a tall list
// was left stretched in one frame and scaled in the next (the pause menu trembled). Draws whose boxes
// touch form a group, made from the previous frame's draws (a menu stands still from one frame to the
// next; its first frame scales each draw about its own centre), and every draw of a group is scaled
// about the group's centre, as one picture: the menu keeps its 16:9 layout and proportions in its
// place. Draws across the window (fades, the bands behind a help line, wipes) never join a group:
// they would tie the whole layer together. A group over 0.7 of the height is not one menu: its draws
// keep the rule for single draws.
// The help bar: the band across the window behind the help line, its text and button icons. The UI's
// widgets keep the pieces set above the help bar (the character select's roster) at their 16:9
// distance from a line at 0.855 of the window's height (game.tsv ue_ui_bottom_line), so the help bar
// is scaled about that line too: the band and the text keep their 16:9 distances to the roster (the
// band left as drawn stood 4/3 as tall and its top lay over the roster's last row; each about its own
// centre, the text sat lower than at 16:9). A band is a draw across the window under 0.15 of the
// height, its centre between 0.75 and 0.97; one touching another thin draw across the window just as
// wide in the previous frame is a strip of a wipe and stays as drawn (the character select's buttons
// have a narrower bar of their own under the band: both are the help bar's). A group lying on such a
// band takes the line, and so does a group centred across the window in the help bar's rows
// (0.83-0.98 of the height, under 0.12 tall, a line at least a quarter as wide: the results' small
// Next keeps its own centre, under the dialogue) without one: the battle's Attention dialog has a
// help line with no band, and the pause menu's band fades out a few frames before its text (as a
// group of its own the text dropped 17 rows for those frames).
const NATIVE_LINE: f32 = 0.855;
const NB_MAX: usize = 512;
const NA_MAX: usize = 32;

/// A frame's boxes.
struct Boxes<const N: usize> {
    boxes: [[AtomicU32; 4]; N],
    n: AtomicUsize,
}

impl<const N: usize> Boxes<N> {
    const fn new() -> Self {
        Self {
            boxes: [const { [const { AtomicU32::new(0) }; 4] }; N],
            n: AtomicUsize::new(0),
        }
    }
    fn len(&self) -> usize {
        self.n.load(RELAXED)
    }
    fn get(&self, i: usize) -> NBox {
        let [x0, x1, y0, y1] =
            std::array::from_fn(|k| f32::from_bits(self.boxes[i][k].load(RELAXED)));
        NBox { x0, x1, y0, y1 }
    }
    fn iter(&self) -> impl Iterator<Item = NBox> {
        (0..self.len()).map(|i| self.get(i))
    }
    /// Keeps the box if there is room.
    fn push(&self, b: NBox) {
        let n = self.len();
        if n < N {
            for (to, v) in self.boxes[n].iter().zip([b.x0, b.x1, b.y0, b.y1]) {
                to.store(v.to_bits(), RELAXED);
            }
            self.n.store(n + 1, RELAXED);
        }
    }
    fn clear(&self) {
        self.n.store(0, RELAXED);
    }
}

static NB_CUR: Boxes<NB_MAX> = Boxes::new();
static NB_GRP: Boxes<NB_MAX> = Boxes::new();
static NB_FRAME: AtomicU64 = AtomicU64::new(0);
// draws across the window, this frame and the previous one
static NA_CUR: Boxes<NA_MAX> = Boxes::new();
static NA_PREV: Boxes<NA_MAX> = Boxes::new();

fn nbox_touch(a: &NBox, b: &NBox, m: f32) -> bool {
    !(a.x0 > b.x1 + m || b.x0 > a.x1 + m || a.y0 > b.y1 + m || b.y0 > a.y1 + m)
}

fn nbox_same(a: &NBox, b: &NBox) -> bool {
    (a.x0 - b.x0).abs() < 0.2
        && (a.x1 - b.x1).abs() < 0.2
        && (a.y0 - b.y0).abs() < 0.2
        && (a.y1 - b.y1).abs() < 0.2
}

/// A help bar's band (above), from the previous frame's draws across the window.
fn native_band(b: &NBox, ws: f32, hs: f32) -> bool {
    let (h, c) = (b.y1 - b.y0, (b.y0 + b.y1) * 0.5);
    if b.x1 - b.x0 < 0.9 * ws || h >= 0.15 * hs || c < 0.75 * hs || c > 0.97 * hs {
        return false;
    }
    // (a full-window layer, the pause's dimming, is no strip)
    !NA_PREV.iter().any(|p| {
        p.y1 - p.y0 < 0.5 * hs
            && (p.x0 - b.x0).abs() < 0.5
            && (p.x1 - b.x1).abs() < 0.5
            && !nbox_same(b, &p)
            && nbox_touch(b, &p, 0.005 * hs)
    })
}

/// A group or draw lying on a band of the previous frame.
fn native_on_band(g: &NBox, ws: f32, hs: f32) -> bool {
    NA_PREV
        .iter()
        .any(|p| nbox_touch(g, &p, 0.0) && native_band(&p, ws, hs))
}

/// The previous frame's boxes ([`NB_CUR`]) made into its groups ([`NB_GRP`]).
fn native_groups(m: f32) {
    NA_PREV.clear();
    for b in NA_CUR.iter() {
        NA_PREV.push(b);
    }
    NA_CUR.clear();
    let n = NB_CUR.len();
    let mut par = [0u16; NB_MAX];
    for (i, p) in par.iter_mut().enumerate().take(n) {
        *p = i as u16;
    }
    let root = |par: &[u16; NB_MAX], mut i: usize| {
        while usize::from(par[i]) != i {
            i = usize::from(par[i]);
        }
        i
    };
    for i in 0..n {
        let a = NB_CUR.get(i);
        for j in i + 1..n {
            if !nbox_touch(&a, &NB_CUR.get(j), m) {
                continue;
            }
            let (ra, rb) = (root(&par, i), root(&par, j));
            if ra != rb {
                par[ra] = rb as u16;
            }
        }
    }
    NB_GRP.clear();
    for i in 0..n {
        if root(&par, i) != i {
            continue;
        }
        let mut g = NB_CUR.get(i);
        for j in 0..n {
            if root(&par, j) != i {
                continue;
            }
            let b = NB_CUR.get(j);
            g.add(b.x0, b.y0);
            g.add(b.x1, b.y1);
        }
        NB_GRP.push(g);
    }
    NB_CUR.clear();
}

/// A draw of the 2D layer: its viewport squeezed back to 16:9 proportions when it is one to squeeze.
///
/// # Safety
/// The vertex hook's own arguments for a draw of [`NATIVE_VS`].
#[allow(clippy::too_many_arguments)]
unsafe fn native_draw(
    vb: u64,
    ib: u64,
    itype: c_int,
    bv: i32,
    first: i32,
    count: i32,
    vpw: f32,
    vph: f32,
) {
    ui_live();
    let s = shape();
    if !UI_ON.load(RELAXED) || s == 0.0 || (s - 16.0 / 9.0).abs() < 0.01 || vph < 64.0 {
        return;
    }
    let (win_w, win_h) = window();
    if (vpw - win_w as f32).abs() > 1.5 || (vph - win_h as f32).abs() > 1.5 {
        return;
    }
    let (mut lo, mut hi) = (i64::MAX, -1i64);
    for t in 0..count {
        // SAFETY: one of the draw's indices.
        let v = unsafe { vertex(ib, itype, bv, first, t) };
        lo = lo.min(v);
        hi = hi.max(v);
    }
    if hi < lo || hi.wrapping_sub(lo) > 65536 {
        return;
    }
    let taller = s < 16.0 / 9.0;
    let mut me = NBox::EMPTY;
    for v in lo..=hi {
        // SAFETY: a vertex in the draw's range.
        let (x, y) = unsafe { position(vb, v, NATIVE_STRIDE) };
        if x.is_nan() || y.is_nan() {
            return;
        }
        me.add(x, y);
    }
    let NBox { x0, x1, y0, y1 } = me;
    let (ws, hs) = (vpw / 10.0, vph / 10.0);
    // a draw reaching past the layer's right edge (a piece sliding in): named a few times
    if x1 > 1.02 * ws && NATIVE_WIDE.load(RELAXED) < 8 {
        count_up(&NATIVE_WIDE);
        log!(
            c"dbfz ui native: a draw reaches x %.1f-%.1f y %.1f-%.1f, past the layer's width %.0f",
            f64::from(x0),
            f64::from(x1),
            f64::from(y0),
            f64::from(y1),
            f64::from(ws)
        );
    }
    let across = x1 - x0 >= 0.9 * ws || y1 - y0 >= 0.9 * hs;
    let fr = host::frame();
    if fr != NB_FRAME.load(RELAXED) {
        NB_FRAME.store(fr, RELAXED);
        native_groups(0.01 * hs);
    }
    if across {
        NA_CUR.push(me);
    } else {
        NB_CUR.push(me);
    }
    let mut group = None;
    let mut best = 0.0f32;
    if taller && !across {
        // the previous frame's group this draw lies in (most overlap: a menu sliding in has moved a
        // little since)
        for g in NB_GRP.iter() {
            let ow = x1.min(g.x1) - x0.max(g.x0);
            let oh = y1.min(g.y1) - y0.max(g.y0);
            if ow >= 0.0 && oh >= 0.0 {
                let over = ow.mul_add(oh, 1e-3);
                if over > best && g.y1 - g.y0 <= 0.7 * hs {
                    best = over;
                    group = Some(g);
                }
            }
        }
    }
    let mut how = if group.is_some() { b'G' } else { b'O' };
    if group.is_none() && (y1 - y0 >= 0.3 * hs || across) {
        how = b'-';
    }
    let gb = group.unwrap_or(me);
    let helprow = gb.y0 >= 0.83 * hs
        && gb.y1 <= 0.98 * hs
        && gb.y1 - gb.y0 < 0.12 * hs
        && gb.x1 - gb.x0 >= 0.25 * ws
        && (gb.x0 + gb.x1).mul_add(0.5, -(0.5 * ws)).abs() < 0.1 * ws;
    if taller
        && (if across {
            native_band(&me, ws, hs)
        } else {
            native_on_band(&gb, ws, hs) || helprow
        })
    {
        how = b'L';
    }
    if ui_log_line() {
        log!(
            c"dbfz ui native %c f%llu %#llx v%lld %llu verts x %.1f-%.1f y %.1f-%.1f in %.0fx%.0f%s",
            c_int::from(how),
            fr as c_ulonglong,
            vb as c_ulonglong,
            lo,
            (hi - lo + 1) as c_ulonglong,
            f64::from(x0),
            f64::from(x1),
            f64::from(y0),
            f64::from(y1),
            f64::from(ws),
            f64::from(hs),
            if group.is_some() { c"" } else { c" (own)" }.as_ptr()
        );
        if let Some(g) = group {
            log!(
                c"dbfz ui native   group y %.1f-%.1f x %.1f-%.1f",
                f64::from(g.y0),
                f64::from(g.y1),
                f64::from(g.x0),
                f64::from(g.x1)
            );
        }
    }
    if how == b'-' {
        return;
    }
    let k = if taller {
        (s / (16.0 / 9.0)) as f32
    } else {
        ((16.0 / 9.0) / s) as f32
    };
    let a = if !taller {
        0.5 * ws
    } else if how == b'L' {
        NATIVE_LINE * hs
    } else if let Some(g) = group {
        (g.y0 + g.y1) * 0.5
    } else {
        (y0 + y1) * 0.5
    };
    // this thread's request for the draw (one call, only for a draw it squeezes)
    let vp = host::vp_adjust();
    // SAFETY: the host's own for this thread.
    unsafe {
        vp.write(host::VpAdjust {
            on: 1,
            fx: if taller { 0.5 } else { a / ws },
            fy: if taller { a / hs } else { 0.5 },
            kx: if taller { 1.0 } else { k },
            ky: if taller { k } else { 1.0 },
        });
    }
}

// other 40-byte shaders named so far
static TOLD: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static NTOLD: AtomicUsize = AtomicUsize::new(0);

/// `dm_mod_vertex_hook_t`: each draw the renderer replays.
///
/// # Safety
/// The host calls it with a draw's guest buffers.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn ui_hook(
    vs: u64,
    vb: u64,
    stride: u32,
    ib: u64,
    itype: c_int,
    bv: i32,
    first: i32,
    count: i32,
    vpw: f32,
    vph: f32,
) {
    // other vertices while the element log runs: the draw's x y box
    if stride != 40 && vb != 0 && count >= 3 && (16..=64).contains(&stride) && ui_log_line() {
        let mut b = NBox::EMPTY;
        for t in 0..count.min(4096) {
            // SAFETY: one of the draw's indices and its vertex.
            let (x, y) = unsafe { position(vb, vertex(ib, itype, bv, first, t), stride) };
            b.add(x, y);
        }
        log!(
            c"dbfz ui other vs %016llx stride %u n %d%s into %.0fx%.0f: x %.1f-%.1f y %.1f-%.1f",
            vs as c_ulonglong,
            stride,
            count,
            if ib != 0 { c" indexed" } else { c"" }.as_ptr(),
            f64::from(vpw),
            f64::from(vph),
            f64::from(b.x0),
            f64::from(b.x1),
            f64::from(b.y0),
            f64::from(b.y1)
        );
    }
    if vs == NATIVE_VS && stride == NATIVE_STRIDE && vb != 0 && count >= 3 {
        // SAFETY: this draw's arguments.
        unsafe { native_draw(vb, ib, itype, bv, first, count, vpw, vph) };
        return;
    }
    if stride != 40 || vb == 0 || count < 3 {
        return;
    }
    // another shader on 40-byte vertices: named once while the element log runs (a Slate shader to
    // add to the list)
    if !ui_is_slate(vs) {
        let n = NTOLD.load(RELAXED);
        if UI_LOGLEFT.load(RELAXED) > 0
            && n < TOLD.len()
            && !TOLD[..n].iter().any(|k| k.load(RELAXED) == vs)
        {
            TOLD[n].store(vs, RELAXED);
            NTOLD.store(n + 1, RELAXED);
            log!(
                c"dbfz ui: vertex shader %016llx draws 40-byte vertices into %.0fx%.0f (not hooked)",
                vs as c_ulonglong,
                f64::from(vpw),
                f64::from(vph)
            );
        }
        return;
    }
    ui_live();
    let s = shape();
    if s == 0.0 || (s - 16.0 / 9.0).abs() < 0.01 || vph < 64.0 {
        return;
    }
    // an offscreen target (the character select's 16:9 picture): its own layout
    let (win_w, win_h) = window();
    if (vpw - win_w as f32).abs() > 1.5 || (vph - win_h as f32).abs() > 1.5 {
        return;
    }
    let fs = (s / (16.0 / 9.0)) as f32;
    let (mut lo, mut hi) = (-1i64, -1i64);
    let mut t = 0i32;
    while t.wrapping_add(2) < count {
        // SAFETY: three of the draw's indices.
        let v: [i64; 3] =
            std::array::from_fn(|k| unsafe { vertex(ib, itype, bv, first, t + k as i32) });
        let (tl, th) = (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]));
        t = t.wrapping_add(3);
        // shares the run's range: the same element
        if lo >= 0 && tl <= hi && th >= lo {
            lo = lo.min(tl);
            hi = hi.max(th);
            continue;
        }
        if lo >= 0 {
            // SAFETY: the run's vertices.
            unsafe { ui_element(vb, lo, hi, vpw, vph, fs) };
        }
        (lo, hi) = (tl, th);
    }
    if lo >= 0 {
        // SAFETY: as above.
        unsafe { ui_element(vb, lo, hi, vpw, vph, fs) };
    }
}

fn ui_init() {
    let mut p = host::env_get(c"DM_DBFZ_UI_VS".as_ptr());
    // SAFETY: null or a C string, which strtoull moves along.
    unsafe {
        if set_to_something(p) {
            let mut n = UI_NVS.load(RELAXED);
            while *p != 0 && n < UI_VS_MAX {
                let mut q = ptr::null();
                let k = strtoull(p, &raw mut q, 16);
                if q == p {
                    break;
                }
                UI_VS[n].store(k, RELAXED);
                n += 1;
                UI_NVS.store(n, RELAXED);
                p = if *q == b',' as c_char { q.add(1) } else { q };
            }
        }
    }
    host::vertex_hook(ui_hook);
}

static ATTACHED: AtomicBool = AtomicBool::new(false);

/// The UI hook is attached at the first r.SetRes of main 1.33 (the library is opened for any build
/// whose modules name the gate).
fn ui_attach_once() {
    if !ATTACHED.load(RELAXED) {
        ATTACHED.store(true, RELAXED);
        ui_init();
    }
}

#[cfg(test)]
pub mod tests;
