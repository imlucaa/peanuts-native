// SPDX-License-Identifier: GPL-3.0-only
//! The host as the tests have it, one for each test's thread.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int};
use std::mem::offset_of;
use std::ops::Range;
use std::ptr;

use super::Host;

#[derive(Default)]
pub struct Fake {
    pub main: RefCell<Range<u64>>,
    pub buttons: Cell<u64>,
    pub x18: Cell<u64>,
    pub add_on: Cell<bool>,
    env: RefCell<HashMap<&'static CStr, CString>>,
}
thread_local! { pub static FAKE: Fake = Fake::default(); }

pub fn set_env(key: &'static CStr, value: Option<&str>) {
    FAKE.with(|fake| {
        let mut env = fake.env.borrow_mut();
        match value {
            Some(value) => env.insert(key, CString::new(value).unwrap()),
            None => env.remove(key),
        }
    });
}

pub fn host() -> &'static Host {
    #[cfg_attr(windows, link(name = "legacy_stdio_definitions"))]
    unsafe extern "C" {
        fn printf(format: *const c_char, ...);
    }
    unsafe extern "C" fn module_base(name: *const c_char, size: *mut u64) -> *mut u8 {
        assert_eq!(unsafe { CStr::from_ptr(name) }, c"main");
        let main = FAKE.with(|fake| fake.main.borrow().clone());
        unsafe { *size = main.end - main.start };
        main.start as *mut u8
    }
    unsafe extern "C" fn guest_x18() -> u64 {
        FAKE.with(|fake| fake.x18.get())
    }
    unsafe extern "C" fn pad_raw(_: *mut u32, buttons: *mut u64, _: *mut i32) {
        unsafe { *buttons = FAKE.with(|fake| fake.buttons.get()) };
    }
    unsafe extern "C" fn aoc_usable(index: c_int) -> c_int {
        FAKE.with(|fake| index == 1 && fake.add_on.get()).into()
    }
    unsafe extern "C" fn env_get(key: *const c_char) -> *const c_char {
        let key = unsafe { CStr::from_ptr(key) };
        FAKE.with(|fake| {
            let env = fake.env.borrow();
            env.get(key).map_or(ptr::null(), |value| value.as_ptr())
        })
    }
    static HOST: Host = Host {
        abi: 1,
        size: size_of::<Host>() as u32,
        log: printf,
        module_base,
        guest_x18,
        pad_raw,
        aoc_usable,
        unused: [ptr::null(); 7],
        env_get: Some(env_get),
    };
    &HOST
}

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
    assert_eq!(
        (offset_of!(Host, pad_raw), offset_of!(Host, aoc_usable)),
        (8 + 3 * p, 8 + 4 * p)
    );
    assert_eq!(
        (offset_of!(Host, env_get), size_of::<Host>()),
        (8 + 12 * p, 8 + 13 * p)
    );
}
