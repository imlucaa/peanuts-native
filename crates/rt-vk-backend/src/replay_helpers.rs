// SPDX-License-Identifier: GPL-3.0-or-later
//! Small decisions the replay's C still asks for: the present's pin, a profile default and the completion thread's sleep.
use std::ffi::c_void;
use std::ptr::null_mut;

/// The present's pin (`DM_VK_PRESENT_BY_STORAGE`): null for a texture whose serial has an image (`serial`), which is presented
/// by its serial; else what `search` finds over the same storage and shape. The replay holds the texture lock.
///
/// # Safety
/// `search` must accept `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_present_pin(
    serial: *const c_void,
    search: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ctx: *mut c_void,
) -> *mut c_void {
    if serial.is_null() {
        // SAFETY: the caller supplies the matching context for this synchronous search.
        unsafe { search(ctx) }
    } else {
        null_mut()
    }
}

/// `sparse_plain_all off` as `games/game.py` writes it (0: not set, 1: on).
const SPARSE_PLAIN_OFF: u32 = 2;

/// What `DM_VK_SPARSE_PLAIN_ALL` falls back to, from `DM_GAME_SPARSE_PLAIN_ALL`: on unless the profile says off. A `profile.bin`
/// from before the default changed holds 0, so it takes the new default too.
#[unsafe(no_mangle)]
pub extern "C" fn sparse_plain_all_default(profile: u32) -> i32 {
    i32::from(profile != SPARSE_PLAIN_OFF)
}

/// The completion thread, holding `mu`: sleeps while every submitted fence is done; `idle` is set while it sleeps. `cv` is its
/// `pthread_cond_t`, `mu` the fences' `pthread_mutex_t`.
///
/// # Safety
/// The caller holds `mu`, which guards `idle`, `done` and `submitted`; `cv` and `mu` are initialized.
// The counts stay raw pointers: the replay changes them while the wait has the lock released.
#[cfg(unix)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vkcw_sleep(
    cv: *mut c_void,
    mu: *mut c_void,
    idle: *mut i32,
    done: *const u64,
    submitted: *const u64,
) {
    // SAFETY: the mutex guards all three fields, including after spurious wakes.
    unsafe {
        loop {
            if *done < *submitted {
                break;
            }
            *idle = 1;
            libc::pthread_cond_wait(cv.cast(), mu.cast());
            *idle = 0;
        }
    }
}

/// The replay, holding the fences' mutex, after raising the submitted count: wakes the completion thread only if it sleeps (a
/// futex call at every submission cost ~14 % of the replay thread in one game). Returns whether it woke it.
///
/// # Safety
/// `cv` is the initialized `pthread_cond_t` that [`vkcw_sleep`] waits on, and the caller holds its mutex.
#[cfg(unix)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vkcw_wake(cv: *mut c_void, idle: i32) -> i32 {
    if idle != 0 {
        // SAFETY: the caller holds the mutex for this initialized condition.
        unsafe {
            libc::pthread_cond_broadcast(cv.cast());
        }
    }
    idle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_search_only_on_miss() {
        struct Search {
            calls: u32,
            found: *mut c_void,
        }
        unsafe extern "C" fn search(ctx: *mut c_void) -> *mut c_void {
            // SAFETY: every call below passes a live Search.
            let s = unsafe { &mut *ctx.cast::<Search>() };
            s.calls += 1;
            s.found
        }
        let image = std::ptr::dangling_mut::<c_void>();
        for (serial, found, pin, calls) in [
            (image, image, null_mut(), 0),
            (null_mut(), image, image, 1),
            (null_mut(), null_mut(), null_mut(), 1),
        ] {
            let mut s = Search { calls: 0, found };
            // SAFETY: search takes the Search it is given.
            let got = unsafe { vka_present_pin(serial, search, (&raw mut s).cast()) };
            assert_eq!((got, s.calls), (pin, calls));
        }
    }

    #[test]
    fn sparse_plain_is_on_unless_the_profile_says_off() {
        assert_eq!([0, 1, 2].map(|v| sparse_plain_all_default(v)), [1, 1, 0]);
    }

    /// The replay posts fences one by one while the completion thread takes them in batches, at times busy in between: it reaches
    /// the last one, and is not woken for each.
    #[cfg(unix)]
    #[test]
    fn no_fence_is_missed() {
        use std::cell::UnsafeCell;
        use std::sync::mpsc::channel;
        use std::time::Duration;

        const FENCES: u64 = 200_000;
        struct Fences {
            mu: UnsafeCell<libc::pthread_mutex_t>,
            cv: UnsafeCell<libc::pthread_cond_t>,
            idle: UnsafeCell<i32>,
            done: UnsafeCell<u64>,
            submitted: UnsafeCell<u64>,
        }
        // SAFETY: mu guards every other field.
        unsafe impl Sync for Fences {}
        static F: Fences = Fences {
            mu: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
            cv: UnsafeCell::new(libc::PTHREAD_COND_INITIALIZER),
            idle: UnsafeCell::new(0),
            done: UnsafeCell::new(0),
            submitted: UnsafeCell::new(0),
        };

        let (reached, last) = channel();
        std::thread::spawn(move || {
            for batch in 1u32.. {
                // SAFETY: the fields are used under mu only.
                let done = unsafe {
                    libc::pthread_mutex_lock(F.mu.get());
                    vkcw_sleep(
                        F.cv.get().cast(),
                        F.mu.get().cast(),
                        F.idle.get(),
                        F.done.get(),
                        F.submitted.get(),
                    );
                    let done = *F.submitted.get();
                    *F.done.get() = done;
                    libc::pthread_mutex_unlock(F.mu.get());
                    done
                };
                if done == FENCES {
                    break;
                }
                if batch % 7 == 0 {
                    std::thread::sleep(Duration::from_micros(20));
                }
            }
            reached.send(()).unwrap();
        });
        let mut wakes = 0;
        for fence in 1..=FENCES {
            // SAFETY: the fields are used under mu only.
            unsafe {
                libc::pthread_mutex_lock(F.mu.get());
                *F.submitted.get() = fence;
                wakes += i64::from(vkcw_wake(F.cv.get().cast(), *F.idle.get()));
                libc::pthread_mutex_unlock(F.mu.get());
            }
            if fence % 64 == 0 {
                std::thread::yield_now();
            }
        }
        last.recv_timeout(Duration::from_secs(30))
            .expect("the completion thread sleeps with fences left");
        assert!(wakes < FENCES as i64, "{wakes} wakes");
    }
}
