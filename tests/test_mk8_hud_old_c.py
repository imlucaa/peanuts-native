# SPDX-License-Identifier: GPL-3.0-only
"""The CTGP mod library's HUD gate (engine/mods/ctgp/src/hud.rs) against the C it was (archive/c-reference/engine/mods/ctgp/mk8_hud.c): the same guest
memory at the same addresses, the same gates in the same random order, and after each the same registers, memory, texts and log lines."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CC = shutil.which("cc") or shutil.which("clang")
CARGO = shutil.which("cargo")
STEPS = 100_000

DRIVER = r"""
#include "ctgp.h"
#include <stdarg.h>
#include <sys/mman.h>
#include <time.h>
enum { MENU_MAIN = 2, MENU_LABEL, MENU_NEXT, ROW, CTRL, SWITCH, RENAME_LABEL, RENAME, TROPHY, TROPHY_BLOCK };
static uint32_t seed = 1;
static uint32_t rnd(uint32_t n) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed % n; }

/* time as both read it, and what the host and mk8_cups.c answer */
static int64_t now = 1000;
int clock_gettime(clockid_t id, struct timespec *t) { (void)id; t->tv_sec = now; t->tv_nsec = 0; return 0; }
static uint8_t *main_base; static uint64_t buttons; static void (*gate)(uint64_t *, int);
static int menu_on, second, songs, last_songs, version; static unsigned serial;
static void t_log(const char *fmt, ...) { va_list a; va_start(a, fmt); vprintf(fmt, a); va_end(a); puts(""); }
static uint8_t *t_module(const char *name, uint64_t *size) { if (size) *size = 16; return strcmp(name, "main") ? NULL : main_base; }
static void t_pad(uint32_t *n, uint64_t *b, int32_t axes[4]) { (void)n; (void)axes; if (b) *b = buttons; }
static int t_gate(const char *name, int number, void (*fn)(uint64_t *, int)) { printf("%s %d\n", name, number); gate = fn; return 0; }
static const dm_mod_host_t table = {.abi = DM_MOD_ABI, .size = sizeof table, .log = t_log, .module_base = t_module, .pad_raw = t_pad, .gate = t_gate};
const dm_mod_host_t *ctgp_host = &table;
int mk8_cups_menu_text(const char **pane, uint32_t *label) { if (menu_on) { *pane = "T_PortBy_00"; *label = 12600; } return menu_on; }
int mk8_cups_sound_row(int id) { return id >= 123 ? id - 100 : id; }
int mk8_cups_trophy_cup(int cup) { return cup >= 25 ? cup - 25 : cup; }
uint64_t mk8_cups_trophy_block(uint64_t block, int cup) { return cup >= 25 ? 0x7000 + (uint64_t)cup : block; }
int mk8_cups_music_switch(const char *playing) { return second && playing && *playing == 'p'; }
unsigned mk8_cups_race_serial(void) { return serial; }
int mk8_cups_music_version(void) { return version; }
int mk8_cups_song(const char *playing, int own, uint16_t *title, uint16_t *author) {
    if (!playing || !songs || (own && !last_songs)) return 0;
    memset(title, 0, 128); memset(author, 0, 128);
    for (int i = 0; i < 63; i++) title[i] = (uint16_t)('A' + (serial + version + own + i) % 26);
    if (serial % 3) author[0] = (uint16_t)('a' + serial % 26);
    return 1;
}

/* the guest's memory, at one address in both programs */
#define GUEST ((uint64_t *)0x300000000)
enum { WORDS = 0x2000, PARTS = 11 };
static uint64_t *part(int i) { return GUEST + 0x100 + i * 0x20; }
#define STACK (GUEST + 0x20)
#define CONTROLLER (GUEST + 0x400)
#define MANAGER (GUEST + 0x600)
#define RACE (GUEST + 0x800)
#define RACERS (GUEST + 0x900)
#define LIST (GUEST + 0xa00)
#define RACER(i) (GUEST + 0xb00 + (i) * 0x10)
#define KART(i) (GUEST + 0xc00 + (i) * 0xb0)
#define P(x) ((uint64_t)(uintptr_t)(x))
static int in_guest(uint64_t p) { return p >= P(GUEST) && p < P(GUEST + WORDS); }

static uint64_t regs[100];
static void text(const char *what, uint64_t p) { printf(" %s \"", what); for (const uint16_t *t = (const uint16_t *)(uintptr_t)p; *t; t++) printf("%x ", *t); printf("\""); }
/* the gate, then all it did; a pointer into the library prints as what it points to, as each program has its own */
static void go(int param) {
    uint64_t was[100]; memcpy(was, regs, sizeof was);
    gate(regs, param);
    int kind = param & 15;
    printf("%d %x:", kind, param);
    if (kind == 1 && regs[0]) { text("text", regs[1]); regs[1] = was[1]; }
    if (kind == SWITCH && !in_guest(regs[0])) {
        printf(" muted %d", ((const uint8_t *)*(const uintptr_t *)(uintptr_t)(regs[0] + 0x28))[0xa8]); regs[0] = was[0];
    }
    if (kind == RENAME && regs[0] != was[0]) { text("name", regs[0]); regs[0] = was[0]; }
    if ((kind == 0 || kind == MENU_NEXT) && !(regs[96] >> 30 & 1)) { printf(" find %s", (const char *)(uintptr_t)STACK[1]); STACK[1] = 0; }
    for (int i = 0; i < 100; i++) if (regs[i] != was[i]) printf(" x%d=%llx", i, (unsigned long long)regs[i]);
    uint64_t h = 14695981039346656037u; for (int i = 0; i < WORDS; i++) h = (h ^ GUEST[i]) * 1099511628211u;
    printf(" memory %llx\n", (unsigned long long)h);
}
static void fill(void) { for (int i = 0; i < 99; i++) regs[i] = 0x5000u + rnd(0x1000) * 8; regs[99] = P(STACK) - 16; }

static void set_up(int i) {   /* now and then left in the middle, for another part's */
    fill(); regs[19] = P(part(i));
    for (int pass = 0; pass < 4; pass++) {
        regs[0] = rnd(4) ? 0x9000 + rnd(64) * 8 : 0;
        go(0);
        if (regs[96] >> 30 & 1 || !rnd(40)) return;
    }
}
static void change(void) {
    static const float SPEEDS[] = {-1, 0, 0.049f, 0.05f, 5.33f, 24.96f, 99.94f, 99.95f, 250, 1000};
    uint64_t sounds[] = {0, 0x11110, 0x22220, 0x33330};
    switch (rnd(13)) {
    case 0: serial += rnd(2); break;
    case 1: version = (int)rnd(2); break;
    case 2: songs = rnd(4) != 0; last_songs = (int)rnd(2); break;
    case 3: now += rnd(4); break;
    case 4: menu_on = (int)rnd(2); second = rnd(4) != 0; break;
    case 5: MANAGER[0x1a8 / 8] = sounds[rnd(4)]; break;
    case 6: MANAGER[0x308 / 8] = sounds[rnd(8) ? 1 : 0]; MANAGER[0x3d0 / 8] = sounds[rnd(8) ? 2 : 0]; break;
    case 7: MANAGER[0x2f8 / 8] = rnd(8) != 0; MANAGER[0x3c0 / 8] = rnd(8) != 0; break;
    case 8: CONTROLLER[0x880 / 8] = rnd(3) ? P(MANAGER) : 0; break;
    case 9: RACE[0x180 / 8] = rnd(6) ? 4 : 3; break;
    case 10: main_base = rnd(8) ? (uint8_t *)(uintptr_t)(P(GUEST + 1) - 0x12fb388) : NULL; break;
    case 11: { float f = SPEEDS[rnd(10)]; memcpy((uint8_t *)KART(rnd(12)) + 0x574, &f, 4); break; }
    case 12: { int i = (int)rnd(12); RACER(i)[0x50 / 8] = rnd(6) ? P(KART(i)) : rnd(2) ? 0 : P(KART(i)) + 2; break; }
    }
}

int main(int argc, char **argv) {
    (void)argc;
    if (mmap(GUEST, WORDS * 8, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0) != (void *)GUEST) return 2;
    strcpy((char *)(GUEST + 0x40), "pBGM_WU_OCEAN_N");
    MANAGER[0x108 / 8] = P(GUEST + 0x40);
    GUEST[1] = P(GUEST + 2); GUEST[2] = P(GUEST + 4); GUEST[4 + 4] = P(GUEST + 10); GUEST[11] = P(RACE);
    RACE[0x1b0 / 8] = P(RACERS); RACERS[0x238 / 8] = P(LIST);
    for (int i = 0; i < 12; i++) { LIST[10 + i] = P(RACER(i)); RACER(i)[10] = P(KART(i)); KART(i)[0x578 / 8] = 0x4120; }   /* read misaligned: 10 */
    for (int i = 0; i < PARTS; i++) { part(i)[0x70 / 8] = 0xa110 + (uint64_t)i; part(i)[0xd0 / 8] = (uint64_t)rnd(14) << 24; }
    mk8_hud_attach();
    for (int n = atoi(argv[1]); n > 0; n--) {
        if (!rnd(3)) { change(); continue; }
        int i = (int)rnd(PARTS);
        switch (rnd(12)) {
        case 0: set_up(rnd(3) ? i % 4 : i); break;
        case 1: case 2: case 3: for (uint32_t k = rnd(5); k; k--) { fill(); regs[19] = P(part(i % 4)); go(1); } break;
        case 4: fill(); regs[19] = P(part(i)); go(1); break;
        case 5: case 6: case 7:
            for (uint32_t k = 1 + rnd(20); k; k--) {
                if (!rnd(6)) CONTROLLER[0x880 / 8] = rnd(2) ? P(MANAGER) : 0;
                buttons = rnd(0x10000);
                fill(); regs[0] = P(CONTROLLER); go(CTRL);
                fill(); go(SWITCH);
            }
            break;
        case 8:
            if (rnd(4)) { fill(); go(MENU_MAIN); }
            for (uint32_t k = rnd(4); k; k--) { fill(); go(MENU_LABEL); fill(); go(MENU_NEXT); }
            break;
        case 9: {
            int w = (int)rnd(28), at = (int)rnd(0x100) * 4 - 0x200;
            fill(); regs[w] = (rnd(2) ? 0xffffffff00000000u : 0) | rnd(160); regs[29] = P(GUEST + 0x1000); regs[99] = P(GUEST + 0x1800) - 16;
            go(ROW | (at & 0x3ff) << 4 | w << 14 | (int)rnd(4) << 19); break;
        }
        case 10: {
            static const uint32_t LABELS[] = {2101, 2105, 2108, 2109};
            if (rnd(2)) { fill(); go(RENAME_LABEL | (int)LABELS[rnd(4)] << 4); }
            fill(); regs[19] = LABELS[rnd(4)]; go(RENAME | (int)rnd(2) << 4); break;
        }
        case 11:
            fill(); regs[9] = rnd(41); go(TROPHY);
            fill(); regs[0] = P(GUEST + 0x1400); regs[19] = P(GUEST + 0x1500); regs[20] = P(GUEST + 0x1501);
            GUEST[0x1400 + 0x188 / 8] = 0x4000; GUEST[0x1500] = (uint64_t)rnd(41) << 32 | 7; GUEST[0x1501] = rnd(41);
            go(TROPHY_BLOCK | (int)rnd(31) << 4 | (int)rnd(2) << 9);
            fill(); go(12 + (int)rnd(4)); break;
        }
    }
    return 0;
}
"""


@unittest.skipUnless(os.name == "posix" and CC and CARGO, "a C compiler and cargo on Linux or macOS required")
class TestMk8HudOldC(unittest.TestCase):
    def test_same_registers_memory_and_texts_as_the_old_c(self) -> None:
        mod, old_c = ROOT / "engine/mods/ctgp", ROOT / "archive/c-reference/engine/mods/ctgp/mk8_hud.c"
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run([CARGO, "build", "--release", "--locked", "--quiet", "--manifest-path", mod / "Cargo.toml", "--target-dir", tmp],
                           cwd=ROOT / "crates", check=True)
            (Path(tmp) / "driver.c").write_text(DRIVER, encoding="utf-8")
            out = []
            for name, *hud in (("old", old_c), ("new", mod / "mk8_hud.c", Path(tmp) / "release/libmod_ctgp.a")):
                exe = Path(tmp) / name
                subprocess.run([CC, "-O1", "-D_GNU_SOURCE", f"-I{mod}", f"-I{ROOT / 'engine/host'}", Path(tmp) / "driver.c", *hud, "-o", exe,
                                "-lpthread", "-ldl", "-lm"], check=True)
                out.append(subprocess.run([exe, str(STEPS)], check=True, capture_output=True, text=True).stdout.splitlines())
        old, new = out
        for n, (a, b) in enumerate(zip(old, new, strict=False)):
            self.assertEqual(a, b, f"line {n}")
        self.assertEqual(len(old), len(new))
        # the run reached what there is to compare
        for what in ("mk8 hud: ", " text \"ff1", " text \"\"", " text \"4", " name ", " find T_PortBy_00", " muted 1", "7 7: x0="):
            self.assertTrue(any(what in line for line in old), what)


if __name__ == "__main__":
    unittest.main()
