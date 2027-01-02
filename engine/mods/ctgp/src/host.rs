// SPDX-License-Identifier: GPL-3.0-only
//! The host's table (`dm_mod_host_t`, engine/host/dm_mod.h): all a mod library sees of the host.

use std::ffi::{CString, c_char};
use std::ptr;

/// The table as far as this library reads it. `dm_mod_init` has checked that the host's is no smaller.
#[repr(C)]
pub struct Host {
    pub abi: u32,
    pub size: u32,
    pub log: unsafe extern "C" fn(*const c_char, ...),
    pub module_base: unsafe extern "C" fn(*const c_char, *mut u64) -> *mut u8,
    pub guest_x18: unsafe extern "C" fn() -> u64,
    pub pad_raw: unsafe extern "C" fn(*mut u32, *mut u64, *mut i32),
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
use crate::hud::tests::host;

/// One line of the host's log.
pub fn log(line: &str) {
    let line = CString::new(line).unwrap_or_default();
    // SAFETY: a format and the C string it takes.
    unsafe { (host().log)(c"%s".as_ptr(), line.as_ptr()) };
}

/// Where the game's main module is, 0 without one.
pub fn main_base() -> u64 {
    // SAFETY: a C string; the size may be null.
    unsafe { (host().module_base)(c"main".as_ptr(), ptr::null_mut()) as u64 }
}

/// Player 1's buttons.
pub fn buttons() -> u64 {
    let mut buttons = 0;
    // SAFETY: each of the three may be null.
    unsafe { (host().pad_raw)(ptr::null_mut(), &mut buttons, ptr::null_mut()) };
    buttons
}

#[cfg(test)]
mod tests {
    use super::Host;
    use std::mem::offset_of;

    #[test]
    fn the_table_is_where_dm_mod_h_has_it() {
        // engine/host/tests/t_mod.c asserts the same places of the C struct
        let p = size_of::<*const ()>();
        assert_eq!(
            (
                offset_of!(Host, abi),
                offset_of!(Host, size),
                offset_of!(Host, log)
            ),
            (0, 4, 8)
        );
        assert_eq!(
            (offset_of!(Host, module_base), offset_of!(Host, guest_x18)),
            (8 + p, 8 + 2 * p)
        );
        assert_eq!(offset_of!(Host, pad_raw), 8 + 3 * p);
    }
}
