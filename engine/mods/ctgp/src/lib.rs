// SPDX-License-Identifier: GPL-3.0-only
//! The Rust half of the CTGP Deluxe mod library (`libpn_mod_ctgp.so`), for Mario Kart 8 Deluxe
//! 4.0.1. `mod_ctgp.c` is still its entry, `mk8_hud.c` registers the gate here and `mk8_cups.c` has the
//! extra cups.

mod host;
mod hud;
