// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The host's floating-point environment on the Vulkan replay's side (Android).
//!
//! The game's code runs natively with the FPCR its SDK sets (Ocarina of Time's threads: 0x1000000, FZ = flush-to-zero), and the
//! gate saves and restores it around the host (`engine/host/entry.S`) but does not change it: the host's code a gate runs (NVN,
//! HLE) runs with the game's FPCR, and a thread created there inherits it (Linux copies the creating thread's FP state on clone).
//! The replay's threads are created from the game's NVN calls, and the driver's shader compiler runs on them (or on a game thread
//! for an inline replay): with flush-to-zero, Qualcomm's compiler makes pipelines whose results differ from the same SPIR-V
//! compiled with FPCR 0 (`peanuts-docs/reference/rendering.md` "Vulkan compiles and replay threads ran with the game's
//! flush-to-zero FPCR"). So every Vulkan-side thread the host creates sets the host's FPCR (0: round to nearest, no flush-to-zero,
//! IEEE NaNs) when it starts, and the calls that compile (device creation, shader modules, pipelines) and an inline replay set it
//! around themselves on any thread and put the caller's back afterwards.
//!
//! `DM_VK_GUEST_FPCR=1` (diagnostic, restart) keeps the inherited FPCR everywhere, as before 2026-11-08. The idea and the
//! measurement are Swap2-Native's (MIT); this is our own implementation.

use std::ffi::c_int;

/// A Linux process starts with FPCR 0, and so do the threads ART makes.
const HOST: u64 = 0;

#[cfg(target_arch = "aarch64")]
fn get() -> u64 {
    let v: u64;
    // SAFETY: reads this thread's FPCR.
    unsafe {
        std::arch::asm!("mrs {}, fpcr", out(reg) v, options(nomem, nostack, preserves_flags))
    };
    v
}

#[cfg(target_arch = "aarch64")]
fn set(v: u64) {
    // SAFETY: writes this thread's FPCR. Not `nomem`, so no load or store moves across it.
    unsafe { std::arch::asm!("msr fpcr, {}", in(reg) v, options(nostack, preserves_flags)) };
}

#[cfg(not(target_arch = "aarch64"))]
fn get() -> u64 {
    HOST
}

#[cfg(not(target_arch = "aarch64"))]
fn set(_: u64) {}

/// The host's FPCR on this thread unless `guest` (`DM_VK_GUEST_FPCR=1`); returns the FPCR the thread had, for [`vka_fp_back`].
#[unsafe(no_mangle)]
pub extern "C" fn vka_fp_enter(guest: c_int) -> u64 {
    let was = get();
    if guest == 0 && was != HOST {
        set(HOST);
    }
    was
}

/// Puts back what [`vka_fp_enter`] returned; written only where it differs, as a write is slow.
#[unsafe(no_mangle)]
pub extern "C" fn vka_fp_back(was: u64) {
    if get() != was {
        set(was);
    }
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::*;
    use std::hint::black_box;

    /// Ocarina of Time's threads: FZ.
    const GAME: u64 = 0x100_0000;

    /// 1e-40 is a denormal; 0 under flush-to-zero. Told by its bits, as a compare under flush-to-zero flushes its inputs too.
    fn keeps_denormals() -> bool {
        (black_box(1e-20f32) * black_box(1e-20f32)).to_bits() != 0
    }

    /// Runs `f` with the game's FPCR, as a gate handler does.
    fn as_game(f: impl FnOnce()) {
        let was = get();
        set(GAME);
        f();
        set(was);
    }

    #[test]
    fn a_compile_runs_with_the_hosts_and_the_games_comes_back() {
        as_game(|| {
            assert!(!keeps_denormals());
            let was = vka_fp_enter(0);
            assert_eq!((was, get()), (GAME, HOST));
            assert!(keeps_denormals());
            // a compile inside an inline replay
            let inner = vka_fp_enter(0);
            assert_eq!(inner, HOST);
            vka_fp_back(inner);
            assert_eq!(get(), HOST);
            vka_fp_back(was);
            assert_eq!(get(), GAME);
            assert!(!keeps_denormals());
        });
    }

    #[test]
    fn the_diagnostic_keeps_the_games() {
        as_game(|| {
            let was = vka_fp_enter(1);
            assert_eq!((was, get()), (GAME, GAME));
            vka_fp_back(was);
            assert_eq!(get(), GAME);
        });
    }

    #[test]
    fn a_thread_made_by_the_game_runs_with_the_hosts() {
        as_game(|| {
            std::thread::spawn(|| {
                set(GAME); // inherited on Linux; Darwin starts a thread with 0
                vka_fp_enter(0);
                assert_eq!(get(), HOST);
                assert!(keeps_denormals());
            })
            .join()
            .unwrap();
            assert_eq!(get(), GAME, "the creating thread keeps its own");
        });
    }
}
