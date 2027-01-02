// SPDX-License-Identifier: GPL-3.0-only
//! The host's table (`dm_mod_host_t`, engine/host/dm_mod.h): all a mod library sees of the host.

use std::ffi::{c_char, c_int};
use std::mem::offset_of;
use std::ptr::{self, addr_of};

pub type Log = unsafe extern "C" fn(*const c_char, ...);
pub type VertexHook = unsafe extern "C" fn(u64, u64, u32, u64, c_int, i32, i32, i32, f32, f32);
type EnvStr = unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> c_int;
type EnvGet = unsafe extern "C" fn(*const c_char) -> *const c_char;
/// A function of the table this library never calls: only its place matters.
type Uncalled = Option<unsafe extern "C" fn()>;

/// `dm_mod_vp_adjust_t`.
#[repr(C)]
pub struct VpAdjust {
    pub on: c_int,
    pub fx: f32,
    pub fy: f32,
    pub kx: f32,
    pub ky: f32,
}

/// The table as far as this library reads it. `dm_mod_init` has checked that the host's reaches
/// `env_str`; that field and what follows it are read only once `size` covers them.
#[repr(C)]
pub struct Host {
    pub abi: u32,
    pub size: u32,
    pub log: Log,
    pub module_base: Uncalled,
    pub guest_x18: Uncalled,
    pub pad_raw: Uncalled,
    pub aoc_usable: Uncalled,
    pub gate: Uncalled,
    pub hooks: Uncalled,
    pub main_build: unsafe extern "C" fn() -> *const c_char,
    pub frame: unsafe extern "C" fn() -> u64,
    pub vertex_hook: unsafe extern "C" fn(VertexHook) -> c_int,
    pub vp_adjust: unsafe extern "C" fn() -> *mut VpAdjust,
    pub env_str: Option<EnvStr>,
    pub env_get: Option<EnvGet>,
}

// SAFETY: function pointers, which nothing writes.
unsafe impl Sync for Host {}

#[cfg(not(test))]
fn table() -> *const Host {
    unsafe extern "C" {
        static dbfz_host: *const Host; // mod_dbfz.c
    }
    // SAFETY: dm_mod_init sets it before it registers the gate, to a table the host never frees.
    unsafe { dbfz_host }
}
#[cfg(test)]
use crate::aspect::tests::table;

// A field of the table, by value: a reference to the whole would reach past a shorter host's.
macro_rules! field {
    ($name:ident) => {
        // SAFETY: the host's table, as far as the caller knows it to reach.
        unsafe { addr_of!((*table()).$name).read() }
    };
}

fn has(end: usize) -> bool {
    field!(size) as usize >= end
}

// The two appended fields, None when the table stops short of them or the host leaves them empty
fn env_str_of_the_table() -> Option<EnvStr> {
    if has(offset_of!(Host, env_str) + size_of::<Option<EnvStr>>()) {
        field!(env_str)
    } else {
        None
    }
}

fn env_get_of_the_table() -> Option<EnvGet> {
    if has(offset_of!(Host, env_get) + size_of::<Option<EnvGet>>()) {
        field!(env_get)
    } else {
        None
    }
}

/// The host's log, a `printf` of one line.
pub fn logger() -> Log {
    field!(log)
}

pub fn main_build() -> *const c_char {
    let get = field!(main_build);
    // SAFETY: a function of the table.
    unsafe { get() }
}

pub fn frame() -> u64 {
    let get = field!(frame);
    // SAFETY: a function of the table.
    unsafe { get() }
}

pub fn vertex_hook(hook: VertexHook) {
    let set = field!(vertex_hook);
    // SAFETY: a hook of the type the host calls.
    unsafe { set(hook) };
}

pub fn vp_adjust() -> *mut VpAdjust {
    let get = field!(vp_adjust);
    // SAFETY: a function of the table.
    unsafe { get() }
}

/// The switch's value as the environment has it, null when unset or on a host without `env_get`.
pub fn env_get(key: *const c_char) -> *const c_char {
    match env_get_of_the_table() {
        // SAFETY: a C string.
        Some(get) => unsafe { get(key) },
        None => ptr::null(),
    }
}

/// A switch marked live: the host's live control table first (`env_str`: an "env KEY=VALUE" line in
/// DM_CTL never reaches the process environment), the environment on a host without it. Null when
/// unset or empty, else the text in `b`. Through the table, not a symbol: the host opens this
/// library `RTLD_LOCAL` and it links nothing of libnxhost.
pub fn live_env(key: *const c_char, b: &mut [u8; 32]) -> *const c_char {
    let out = b.as_mut_ptr().cast::<c_char>();
    if let Some(get) = env_str_of_the_table() {
        // SAFETY: a C string and room for the value.
        return if unsafe { get(key, out, b.len()) } != 0 {
            out
        } else {
            ptr::null()
        };
    }
    let e = env_get(key);
    // SAFETY: a C string when not null.
    if e.is_null() || unsafe { *e } == 0 {
        return ptr::null();
    }
    // SAFETY: as above. snprintf(b, n, "%s", e): cut at n - 1 characters.
    let text = unsafe { std::ffi::CStr::from_ptr(e) }.to_bytes();
    let n = text.len().min(b.len() - 1);
    b[..n].copy_from_slice(&text[..n]);
    b[n] = 0;
    b.as_ptr().cast()
}

#[cfg(test)]
mod tests {
    use super::{Host, VpAdjust};
    use std::mem::offset_of;

    #[test]
    fn the_table_is_where_dm_mod_h_has_it() {
        // engine/host/tests/t_mod.c asserts the same places of the C struct
        let at = |n: usize| 8 + n * size_of::<*const ()>();
        assert_eq!((offset_of!(Host, size), offset_of!(Host, log)), (4, at(0)));
        assert_eq!(offset_of!(Host, main_build), at(7));
        assert_eq!(offset_of!(Host, frame), at(8));
        assert_eq!(offset_of!(Host, vertex_hook), at(9));
        assert_eq!(offset_of!(Host, vp_adjust), at(10));
        assert_eq!(offset_of!(Host, env_str), at(11));
        assert_eq!(offset_of!(Host, env_get), at(12));
        assert_eq!((size_of::<VpAdjust>(), offset_of!(VpAdjust, ky)), (20, 16));
    }
}
