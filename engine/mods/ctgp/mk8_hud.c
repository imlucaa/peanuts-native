// Mario Kart 8 Deluxe 4.0.1's race HUD and menu lines: only the gate's registration is C, its handler is the crate's (src/hud.rs)
#include "ctgp.h"

void mk8_hud_gate(uint64_t *regs, int param);
void mk8_hud_attach(void) { ctgp_host->gate("OBS_MK8_HUD", OBS_MK8_HUD, mk8_hud_gate); }   // mod_ctgp.c's init
