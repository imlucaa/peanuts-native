// SPDX-License-Identifier: GPL-3.0-only
//! What a gate's handler works on: the frame of registers it is given, and the guest's memory.

// x0 to x30, then these.
pub const NZCV: usize = 768 / 8;
pub const GATE_SP: usize = 792 / 8; // the guest's sp, less 16
pub const REGS: usize = GATE_SP + 1;
pub type Regs = [u64; REGS];
pub const Z: u64 = 1 << 30;

/// The word at a guest address; 0 for none or a misaligned one.
///
/// # Safety
/// An aligned `at` other than 0 is mapped.
pub unsafe fn rd(at: u64) -> u64 {
    if at == 0 || at % 8 != 0 {
        return 0;
    }
    // SAFETY: the caller's.
    unsafe { *(at as *const u64) }
}

/// What is at a guest address, aligned or not.
///
/// # Safety
/// `at` is mapped and holds a `T`.
pub unsafe fn get<T: Copy>(at: u64) -> T {
    // SAFETY: the caller's.
    unsafe { (at as *const T).read_unaligned() }
}

/// Writes at a guest address, aligned or not.
///
/// # Safety
/// `at` is mapped, writable and has room for a `T`.
pub unsafe fn put<T: Copy>(at: u64, value: T) {
    // SAFETY: the caller's.
    unsafe { (at as *mut T).write_unaligned(value) }
}
