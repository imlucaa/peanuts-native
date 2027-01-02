// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! ZBIC segments (NSO flag bit 7, system 22.0.0 on) through libzbicdec (`third_party/zstd-zbic`), as `packer/nso.py` reads them. The library is
//! loaded when a module has such a segment: linked in, its zstd would meet the stock one `archives` links.

/// The library's path, or a name the dynamic linker finds. One that does not load is an error, never another decoder.
pub const LIB_ENV: &str = "DM_ZBIC_LIB";

/// A segment's `raw` bytes decompressed to `size`, the header's.
pub(crate) fn decompress(raw: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let named = std::env::var_os(LIB_ENV).filter(|p| !p.is_empty());
    let Some(lib) = named.or_else(|| cfg!(target_os = "android").then(|| "libzbicdec.so".into()))
    else {
        return Err(format!(
            "ZBIC (zstd) compression needs libzbicdec ({LIB_ENV}=<a build of third_party/zstd-zbic>)"
        ));
    };
    decompress_with(&lib, raw, size)
}

#[cfg(unix)]
fn decompress_with(lib: &std::ffi::OsStr, raw: &[u8], size: usize) -> Result<Vec<u8>, String> {
    use std::ffi::{CStr, CString, c_char, c_long, c_void};
    use std::os::unix::ffi::OsStrExt;

    type Decompress = unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> c_long;
    type ErrorName = unsafe extern "C" fn(c_long) -> *const c_char;

    let unusable =
        |why: &str| format!("{LIB_ENV}: {} does not load ({why})", lib.to_string_lossy());
    let path = CString::new(lib.as_bytes()).map_err(|e| unusable(&e.to_string()))?;
    // SAFETY: a zero-terminated path. The library has no constructors, and it stays loaded: each segment asks for it again.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        // SAFETY: the last error's text, read before the next dl call of this thread.
        let why = unsafe { libc::dlerror() };
        if why.is_null() {
            return Err(unusable("no reason given"));
        }
        // SAFETY: a zero-terminated text.
        return Err(unusable(&unsafe { CStr::from_ptr(why) }.to_string_lossy()));
    }
    // SAFETY: a loaded library and zero-terminated names.
    let (decompress, name) = unsafe {
        (
            libc::dlsym(handle, c"zbic_decompress".as_ptr()),
            libc::dlsym(handle, c"zbic_error_name".as_ptr()),
        )
    };
    if decompress.is_null() || name.is_null() {
        // SAFETY: valid handle returned by dlopen above; release on lookup failure.
        unsafe {
            libc::dlclose(handle);
        }
        return Err(unusable("it is not libzbicdec"));
    }
    // SAFETY: the signatures of third_party/zstd-zbic/zbic/zbic.c.
    let (decompress, name) = unsafe {
        (
            std::mem::transmute::<*mut c_void, Decompress>(decompress),
            std::mem::transmute::<*mut c_void, ErrorName>(name),
        )
    };
    let mut out = vec![0u8; size];
    // SAFETY: both buffers with their lengths; the decoder writes no further than `size`.
    let n = unsafe {
        decompress(
            out.as_mut_ptr().cast(),
            size,
            raw.as_ptr().cast(),
            raw.len(),
        )
    };
    match usize::try_from(n) {
        Ok(n) if n == size => Ok(out),
        Ok(n) => Err(format!(
            "ZBIC decompresses to {n:#x} bytes, not the {size:#x} of the header: the file is damaged"
        )),
        Err(_) => {
            // SAFETY: a static zero-terminated text for every error, or null if unknown.
            let p = unsafe { name(n) };
            let why = if p.is_null() {
                std::borrow::Cow::Borrowed("unknown error")
            } else {
                // SAFETY: non-null static zero-terminated string.
                unsafe { CStr::from_ptr(p) }.to_string_lossy()
            };
            Err(if why.contains("too small") {
                format!(
                    "ZBIC decompresses to more than the {size:#x} bytes of the header: the file is damaged"
                )
            } else {
                format!("ZBIC does not decompress ({why})")
            })
        }
    }
}

#[cfg(not(unix))]
fn decompress_with(_: &std::ffi::OsStr, _: &[u8], _: usize) -> Result<Vec<u8>, String> {
    Err("ZBIC (zstd) compression is not read on this system".into())
}
