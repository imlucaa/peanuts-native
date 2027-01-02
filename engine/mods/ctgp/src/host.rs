// SPDX-License-Identifier: GPL-3.0-only
//! The host's table (`dm_mod_host_t`, engine/host/dm_mod.h): all a mod library sees of the host.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ops::Range;
use std::ptr;

/// The table. `dm_mod_init` has checked that the host's is no smaller than dm_mod.h's.
#[repr(C)]
pub struct Host {
    pub abi: u32,
    pub size: u32,
    pub log: unsafe extern "C" fn(*const c_char, ...),
    pub module_base: unsafe extern "C" fn(*const c_char, *mut u64) -> *mut u8,
    pub guest_x18: unsafe extern "C" fn() -> u64,
    pub pad_raw: unsafe extern "C" fn(*mut u32, *mut u64, *mut i32),
    pub aoc_usable: unsafe extern "C" fn(c_int) -> c_int,
    /// gate, hooks, main_build, frame, vertex_hook, vp_adjust and env_str: not for this half.
    pub unused: [*const c_void; 7],
    pub env_get: Option<unsafe extern "C" fn(*const c_char) -> *const c_char>,
}

// SAFETY: function pointers, which nothing writes.
unsafe impl Sync for Host {}

#[cfg(not(test))]
fn host() -> &'static Host {
    unsafe extern "C" {
        static ctgp_host: *const Host; // mod_ctgp.c
    }
    // SAFETY: dm_mod_init sets it before it registers a gate, to a table the host never frees.
    unsafe { &*ctgp_host }
}
#[cfg(test)]
pub mod tests;
#[cfg(test)]
use tests::host;

/// One line of the host's log.
pub fn log(line: &str) {
    let line = CString::new(line).unwrap_or_default();
    // SAFETY: a format and the C string it takes.
    unsafe { (host().log)(c"%s".as_ptr(), line.as_ptr()) };
}

/// Where the game's main module is; at 0 without one.
pub fn main() -> Range<u64> {
    let mut size = 0;
    // SAFETY: a C string, and a place for the size.
    let base = unsafe { (host().module_base)(c"main".as_ptr(), &mut size) } as u64;
    base..base + if base != 0 { size } else { 0 }
}

/// The guest's x18, which the rewriter keeps in the thread's slot (the frame's is the host's).
pub fn x18() -> u64 {
    // SAFETY: a function without arguments.
    unsafe { (host().guest_x18)() }
}

/// The player has this add-on content and it opens.
pub fn has_add_on(index: c_int) -> bool {
    // SAFETY: any index will do.
    unsafe { (host().aoc_usable)(index) != 0 }
}

/// A setting of the run's environment. None of those read here is anything but UTF-8.
pub fn env(key: &CStr) -> Option<String> {
    // SAFETY: a C string, and null or another for an answer.
    unsafe {
        let value = host().env_get?(key.as_ptr());
        (!value.is_null()).then(|| CStr::from_ptr(value).to_string_lossy().into_owned())
    }
}

/// Player 1's buttons.
pub fn buttons() -> u64 {
    let mut buttons = 0;
    // SAFETY: each of the three may be null.
    unsafe { (host().pad_raw)(ptr::null_mut(), &mut buttons, ptr::null_mut()) };
    buttons
}
