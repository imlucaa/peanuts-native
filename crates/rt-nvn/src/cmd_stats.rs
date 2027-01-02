// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How much command memory recording takes (`DM_NVN_CMDSTAT`): every 300 frames one line with the bytes and records per frame,
//! the segments the game gives, its out-of-memory callbacks, the segments the host lends, and the bytes of the largest record
//! types, to find how much larger our records are than the console's commands. It only counts.

use rt_config::log::log;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

const OPS: usize = 64;
const FRAMES: u64 = 300;
/// The record types a line names.
const LARGEST: usize = 8;

#[derive(Clone, Copy)]
struct Counts {
    /// The frame of the last line.
    since: u64,
    bytes: u64,
    records: u64,
    /// Segments from the game, their bytes, the smallest and the largest.
    grants: u64,
    granted: u64,
    least: u64,
    most: u64,
    callbacks: u64,
    /// Grants the host lent memory for.
    lent: u64,
    /// Bytes left at the end of a segment a recording moved on from.
    dropped: u64,
    /// Records and bytes by type.
    ops: [(u64, u64); OPS],
}

const NONE: Counts = Counts {
    since: 0,
    bytes: 0,
    records: 0,
    grants: 0,
    granted: 0,
    least: 0,
    most: 0,
    callbacks: 0,
    lent: 0,
    dropped: 0,
    ops: [(0, 0); OPS],
};

impl Counts {
    fn grant(&mut self, bytes: u64) {
        self.grants += 1;
        self.granted += bytes;
        self.least = if self.least == 0 {
            bytes
        } else {
            self.least.min(bytes)
        };
        self.most = self.most.max(bytes);
    }

    /// The counts up to this frame, when a line is due: counting starts anew.
    fn due(&mut self, frame: u64) -> Option<Self> {
        if frame.wrapping_sub(self.since) < FRAMES {
            return None;
        }
        let since = frame;
        Some(std::mem::replace(self, Self { since, ..NONE }))
    }

    fn line(&self, frame: u64) -> String {
        let frames = (frame - self.since) as f64;
        let each = |n: u64| n as f64 / frames;
        let kb = |n: u64| n as f64 / 1024.0;
        let mut ops: Vec<_> = (0..)
            .zip(self.ops)
            .filter(|(_, (_, bytes))| *bytes > 0)
            .collect();
        ops.sort_by_key(|&(_, (_, bytes))| std::cmp::Reverse(bytes));
        let mut largest = String::new();
        for (op, (n, bytes)) in ops.into_iter().take(LARGEST) {
            let _ = write!(
                largest,
                " op {op}: {:.0} × {:.0} bytes = {:.1} KB;",
                each(n),
                bytes as f64 / n as f64,
                each(bytes) / 1024.0
            );
        }
        format!(
            "[nvn] command memory up to frame {frame}: recorded per frame {:.1} KB / {:.0} records; segments from the game per frame {:.2}, mean {:.1} KB each (min {:.1} / max {:.1}); out-of-memory callbacks per frame {:.2}; host-lent segments per frame {:.3}; segment tails dropped on a switch per frame {:.1} KB | per frame{largest}",
            each(self.bytes) / 1024.0,
            each(self.records),
            each(self.grants),
            if self.grants == 0 {
                0.0
            } else {
                self.granted as f64 / self.grants as f64 / 1024.0
            },
            kb(self.least),
            kb(self.most),
            each(self.callbacks),
            each(self.lent),
            each(self.dropped) / 1024.0
        )
    }
}

static ON: AtomicBool = AtomicBool::new(false);
static COUNTS: Mutex<Counts> = Mutex::new(NONE);

/// The counts, while they are on.
fn counts() -> Option<MutexGuard<'static, Counts>> {
    let on = ON.load(Relaxed);
    on.then(|| COUNTS.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(crate) fn granted(bytes: u64) {
    if let Some(mut c) = counts() {
        c.grant(bytes);
    }
}

pub(crate) fn lent() {
    if let Some(mut c) = counts() {
        c.lent += 1;
    }
}

pub(crate) fn called_back() {
    if let Some(mut c) = counts() {
        c.callbacks += 1;
    }
}

pub(crate) fn dropped(bytes: u64) {
    if let Some(mut c) = counts() {
        c.dropped += bytes;
    }
}

/// Whether they are on, before the first count.
pub extern "C" fn pn_nvn_cs_setup(on: bool) {
    ON.store(on, Relaxed);
}

/// A record's type is known.
pub(crate) fn op(op: u32, size: u32) {
    if let Some(mut c) = counts()
        && let Some(of) = c.ops.get_mut(op as usize)
    {
        of.0 += 1;
        of.1 += u64::from(size);
    }
}

/// A record takes `size` bytes.
pub(crate) fn record(size: u32) {
    if let Some(mut c) = counts() {
        c.records += 1;
        c.bytes += u64::from(size);
    }
}

/// The line, when it is due at this frame.
pub extern "C" fn pn_nvn_cs_frame(frame: u64) {
    let due = counts().and_then(|mut c| c.due(frame));
    if let Some(c) = due {
        log(format_args!("{}", c.line(frame)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_due_every_300_frames_and_counting_starts_anew() {
        let mut c = NONE;
        c.records = 7;
        assert!(c.due(299).is_none());
        assert_eq!(c.due(300).unwrap().records, 7);
        assert_eq!((c.since, c.records), (300, 0));
        assert!(c.due(599).is_none() && c.due(600).is_some());
    }

    #[test]
    fn the_smallest_and_the_largest_segment_are_kept() {
        let mut c = NONE;
        for bytes in [4096, 1024, 65536, 2048] {
            c.grant(bytes);
        }
        assert_eq!((c.grants, c.granted), (4, 72704));
        assert_eq!((c.least, c.most), (1024, 65536));
    }

    #[test]
    fn the_line_has_what_a_frame_takes_since_the_last_one() {
        let mut c = Counts {
            since: 300,
            bytes: 300 * 2048,
            records: 300 * 12,
            callbacks: 150,
            lent: 3,
            dropped: 300 * 512,
            ..NONE
        };
        c.grant(1024);
        c.grant(3072);
        c.ops[5] = (600, 600 * 64);
        assert_eq!(
            c.line(600),
            "[nvn] command memory up to frame 600: recorded per frame 2.0 KB / 12 records; \
             segments from the game per frame 0.01, mean 2.0 KB each (min 1.0 / max 3.0); \
             out-of-memory callbacks per frame 0.50; host-lent segments per frame 0.010; \
             segment tails dropped on a switch per frame 0.5 KB | per frame \
             op 5: 2 × 64 bytes = 0.1 KB;"
        );
    }

    #[test]
    fn the_line_names_the_eight_largest_types_by_their_bytes() {
        let mut c = NONE;
        for (op, of) in (0..).zip(&mut c.ops).take(11) {
            *of = (1, 100 * op);
        }
        let line = c.line(300);
        let named: Vec<_> = line.split(" op ").skip(1).collect();
        let named: Vec<_> = named.iter().map(|s| s.split(':').next().unwrap()).collect();
        assert_eq!(named, ["10", "9", "8", "7", "6", "5", "4", "3"]);
    }

    #[test]
    fn a_line_without_segments_has_no_mean() {
        assert!(
            NONE.line(300)
                .contains("mean 0.0 KB each (min 0.0 / max 0.0)")
        );
    }
}
