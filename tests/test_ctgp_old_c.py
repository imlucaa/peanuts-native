# SPDX-License-Identifier: GPL-3.0-only
"""The CTGP mod library's two gates and its host hooks (engine/mods/ctgp/src) against the C they were (archive/c-reference/engine/mods/ctgp): the same guest
memory at the same addresses, the same mod files, the same gates in the same random order, and after each the same registers, memory, texts, entries and log
lines. At the end the save's records files are the same too."""

import os
import random
import shutil
import subprocess
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MOD, OLD = ROOT / "engine/mods/ctgp", ROOT / "archive/c-reference/engine/mods/ctgp"
CC = shutil.which("cc") or shutil.which("clang")
CARGO = shutil.which("cargo")

DRIVER = r"""
#include "ctgp.h"
#include <stdarg.h>
#include <sys/mman.h>
#include <time.h>
enum { MENU_MAIN = 2, MENU_LABEL, MENU_NEXT, ROW, CTRL, SWITCH, RENAME_LABEL, RENAME, TROPHY, TROPHY_BLOCK };
enum { K_CTOR, K_CUP, K_MAP_RACE, K_MAP_ARENA, K_NAME, K_PASS, K_CUPLABEL, K_PICT, K_PAGE, K_PAGE2, K_REC, K_LOOP, K_ICON, K_SOUND, K_SNDOBJ, K_PRELOAD };
static uint32_t seed = 1;
static uint32_t rnd(uint32_t n) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed % n; }
#define PICK(a) (a)[rnd(sizeof(a) / sizeof *(a))]

/* time as both read it, and the host */
static int64_t now = 1000;
int clock_gettime(clockid_t id, struct timespec *t) { (void)id; t->tv_sec = now; t->tv_nsec = 0; return 0; }
static uint8_t *main_base; static uint64_t buttons, x18; static int pass; static const char *coop, *coop_mods;
static void (*hud)(uint64_t *, int), (*cups)(uint64_t *, int); static const dm_mod_hooks_t *hooks;
static void t_log(const char *fmt, ...) {
    char line[2048]; va_list a; va_start(a, fmt); vsnprintf(line, sizeof line, fmt, a); va_end(a);
    if (strstr(line, "could not write")) *strchr(line, '(') = 0;   /* the two name an error in other words */
    puts(line);
}
static uint8_t *t_module(const char *name, uint64_t *size) { if (size) *size = 0x1300000; return strcmp(name, "main") ? NULL : main_base; }
static uint64_t t_x18(void) { return x18; }
static void t_pad(uint32_t *n, uint64_t *b, int32_t axes[4]) { (void)n; (void)axes; if (b) *b = buttons; }
static int t_aoc(int index) { return index == 1 && pass; }
static int t_gate(const char *name, int number, void (*fn)(uint64_t *, int)) { printf("%s %d\n", name, number); *(number == OBS_MK8_HUD ? &hud : &cups) = fn; return 0; }
static int t_hooks(const dm_mod_hooks_t *h) { hooks = h; return 0; }
static const char *t_env(const char *key) {
    return !strcmp(key, "DM_ROMFS_OVERLAY") ? "none::mods" : !strcmp(key, "DM_SAVE") ? "save" : !strcmp(key, "DM_COOP") ? coop : !strcmp(key, "DM_COOP_MODS") ? coop_mods : NULL;
}
static const dm_mod_host_t table = {.abi = DM_MOD_ABI, .size = sizeof table, .log = t_log, .module_base = t_module, .guest_x18 = t_x18, .pad_raw = t_pad,
                                    .aoc_usable = t_aoc, .gate = t_gate, .hooks = t_hooks, .env_get = t_env};
const dm_mod_host_t *ctgp_host = &table;

/* the guest's memory, at one address in both programs */
#define GUEST ((uint64_t *)0x300000000)
#define AT(offset) ((uint64_t *)((uint8_t *)GUEST + (offset)))
#define SAVE AT(0x100000)   /* the save object: 8 users' blocks, the staff ghosts' tables after them */
#define DEEP AT(0x200000)   /* the stack of the ghost menu, which has copies of the tables */
#define LISTS AT(0x280000)   /* the ghost list and the users' trophies */
#define MAIN AT(0x400000)
enum { WORDS = 0x2000, PARTS = 11, GUEST_SIZE = 0x1800000, USER_SIZE = 0x16c00, CLASS = 0x9c00, STAFF = 0xb6530 };
static uint64_t *part(int i) { return GUEST + 0x100 + i * 0x20; }
#define STACK (GUEST + 0x20)
#define CONTROLLER (GUEST + 0x400)
#define MANAGER (GUEST + 0x600)
#define RACE (GUEST + 0x800)
#define RACERS (GUEST + 0x900)
#define LIST (GUEST + 0xa00)
#define RACER(i) (GUEST + 0xb00 + (i) * 0x10)
#define KART(i) (GUEST + 0xc00 + (i) * 0xb0)
#define SCREEN (GUEST + 0x1600)
#define SOUND (GUEST + 0x1700)
#define CUP_BUTTON(i) (GUEST + 0x1900 + (i) * 0x80)   /* to 0x1f00; each read at + 0x3d0 only */
#define SCRATCH (GUEST + 0x1f80)
#define P(x) ((uint64_t)(uintptr_t)(x))
#define BLOCK(u) (P(LISTS) + 0x10000 + (u) * 0x800)
static int in_guest(uint64_t p) { return p >= P(GUEST) - 0x10000 && p < P(GUEST) + GUEST_SIZE; }
static void put32(uint64_t at, uint32_t v) { memcpy((void *)(uintptr_t)at, &v, 4); }
static uint64_t hash(uint64_t h, uint64_t v) { return (h ^ v) * 1099511628211u; }

static uint64_t regs[100];
static void text(const char *what, uint64_t p) { printf(" %s \"", what); for (const uint16_t *t = (const uint16_t *)(uintptr_t)p; *t; t++) printf("%x ", *t); printf("\""); }
/* an entry of the library's: pointers into it print as places in it */
static void entry(const char *what, uint64_t p, int size) {
    uint64_t h = 1; const uint8_t *e = (const uint8_t *)(uintptr_t)p;
    for (int i = 0; i + 8 <= size; i += 8) { uint64_t v; memcpy(&v, e + i, 8); h = hash(h, v >= p && v < p + size ? v - p + 1 : v); }
    for (int i = size & ~7; i < size; i++) h = hash(h, e[i]);
    printf(" %s %llx", what, (unsigned long long)h);
}
/* the gate, then all it did; a pointer into the library prints as what it points to, as each program has its own */
static uint64_t was[100];
static void name(int reg) { if (regs[reg] && !in_guest(regs[reg])) { printf(" x%d \"%s\"", reg, (const char *)(uintptr_t)regs[reg]); regs[reg] = was[reg]; } }
static void done(void) {
    for (int i = 0; i < 100; i++) if (regs[i] != was[i]) printf(" x%d=%llx", i, (unsigned long long)regs[i]);
    uint64_t h = 14695981039346656037u; for (int i = 0; i < WORDS; i++) h = hash(h, GUEST[i]);
    printf(" memory %llx\n", (unsigned long long)h);
}
static void go(int param) {
    memcpy(was, regs, sizeof was);
    hud(regs, param);
    int kind = param & 15;
    printf("%d %x:", kind, param);
    if (kind == 1 && regs[0]) { text("text", regs[1]); regs[1] = was[1]; }
    if (kind == SWITCH && !in_guest(regs[0])) {
        printf(" muted %d", ((const uint8_t *)*(const uintptr_t *)(uintptr_t)(regs[0] + 0x28))[0xa8]); regs[0] = was[0];
    }
    if (kind == RENAME && regs[0] != was[0]) { text("name", regs[0]); regs[0] = was[0]; }
    if ((kind == 0 || kind == MENU_NEXT) && !(regs[96] >> 30 & 1)) { printf(" find %s", (const char *)(uintptr_t)STACK[1]); STACK[1] = 0; }
    if (kind == TROPHY_BLOCK) {
        int to = param >> 4 & 31; uint32_t cup; memcpy(&cup, (void *)(uintptr_t)(param >> 9 & 1 ? was[19] + 4 : was[20]), 4);
        if (!in_guest(regs[to])) {
            uint64_t e = regs[to] + 0x588 + cup; entry("trophies", e, 0x188); regs[to] = was[to];
            if (rnd(2)) *(uint8_t *)(uintptr_t)(e + rnd(0x188)) = (uint8_t)rnd(4);
        }
    }
    done();
}
/* the cups' gate; a result that is a name or an entry of the library's is printed as such */
static int site(int kind, int a, int b, int c, int d) { return kind | a << 4 | b << 9 | c << 14 | d << 19; }
static void cup(int param) {
    memcpy(was, regs, sizeof was);
    cups(regs, param);
    printf("cups %d %x:", param & 15, param >> 4);
}
static void fill(void) { for (int i = 0; i < 99; i++) regs[i] = 0x5000u + rnd(0x1000) * 8; regs[99] = P(STACK) - 16; }

static void set_up(int i) {   /* now and then left in the middle, for another part's */
    fill(); regs[19] = P(part(i));
    for (int n = 0; n < 4; n++) {
        regs[0] = rnd(4) ? 0x9000 + rnd(64) * 8 : 0;
        go(0);
        if (regs[96] >> 30 & 1 || !rnd(40)) return;
    }
}
static void race(void) {   /* the course sound's set-up of a race, and its sound object */
    int id = rnd(3) ? 123 + (int)rnd(12) : (int)rnd(200) - 2;
    put32(P(SOUND) + 0x494, (uint32_t)id);
    fill(); regs[19] = P(SOUND); cup(site(K_SOUND, 9, 19, 0, 0)); done();
    fill(); regs[19] = P(SOUND); SOUND[0x1d8 / 8] = 0x1234; if (rnd(2)) regs[0] = 0; cup(K_SNDOBJ); done();
}
static void change(void) {
    static const float SPEEDS[] = {-1, 0, 0.049f, 0.05f, 5.33f, 24.96f, 99.94f, 99.95f, 250, 1000};
    static const char *const PLAYING[] = {"pBGM_WU_OCEAN_N", "pBGM_WU_OCEAN_F", "pBGM_WU_OCEAN_F", "BGM_GOAL", "pBGM_WU_OCEAN_REPLAY", ""};
    static const char *const COOP[] = {NULL, NULL, "", "off", "0", "auto", "host:11452", "1"};
    static const char *const MODS[] = {NULL, "5f1d3c2b9a8e7d60", "5F1D3C2B9A8E7D60", "0000000000000000", "5f1d3c2b9a8e7d6", "5f1d3c2b9a8e7d6g", ""};
    uint64_t sounds[] = {0, 0x11110, 0x22220, 0x33330};
    switch (rnd(14)) {
    case 0: case 1: race(); break;
    case 2: strcpy((char *)(GUEST + 0x40), PICK(PLAYING)); MANAGER[0x108 / 8] = rnd(20) ? P(GUEST + 0x40) : 0; break;
    case 3: now += rnd(4); break;
    case 4: coop = PICK(COOP); coop_mods = PICK(MODS); break;
    case 5: MANAGER[0x1a8 / 8] = sounds[rnd(4)]; break;
    case 6: MANAGER[0x308 / 8] = sounds[rnd(8) ? 1 : 0]; MANAGER[0x3d0 / 8] = sounds[rnd(8) ? 2 : 0]; break;
    case 7: MANAGER[0x2f8 / 8] = rnd(8) != 0; MANAGER[0x3c0 / 8] = rnd(8) != 0; break;
    case 8: CONTROLLER[0x880 / 8] = rnd(3) ? P(MANAGER) : 0; break;
    case 9: RACE[0x180 / 8] = rnd(6) ? 4 : 3; break;
    case 10: main_base = rnd(8) ? (uint8_t *)MAIN : NULL; break;
    case 11: { float f = SPEEDS[rnd(10)]; memcpy((uint8_t *)KART(rnd(12)) + 0x574, &f, 4); break; }
    case 12: { int i = (int)rnd(12); RACER(i)[0x50 / 8] = rnd(6) ? P(KART(i)) : rnd(2) ? 0 : P(KART(i)) + 2; break; }
    case 13: {   /* a ghost's file comes or goes */
        char path[64]; snprintf(path, sizeof path, "save/%cg%02d.dat", rnd(2) ? 's' : 'f', 107 + (int)rnd(9));
        if (rnd(3)) { FILE *f = fopen(path, "wb"); if (f) fclose(f); } else remove(path);
    }
    }
}

static void hud_step(void) {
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
        fill(); regs[w] = (rnd(2) ? 0xffffffff00000000u : 0) | rnd(160); regs[29] = P(GUEST + 0x1000); regs[99] = P(GUEST + 0x1480) - 16;
        go(ROW | (at & 0x3ff) << 4 | w << 14 | (int)rnd(4) << 19); break;
    }
    case 10: {
        static const uint32_t LABELS[] = {2101, 2105, 2108, 2109};
        if (rnd(2)) { fill(); go(RENAME_LABEL | (int)LABELS[rnd(4)] << 4); }
        fill(); regs[19] = LABELS[rnd(4)]; go(RENAME | (int)rnd(2) << 4); break;
    }
    case 11:
        fill(); regs[9] = rnd(43); go(TROPHY);
        fill(); regs[0] = P(GUEST + 0x1400); regs[19] = P(GUEST + 0x1500); regs[20] = P(GUEST + 0x1501);
        GUEST[0x1400 + 0x188 / 8] = BLOCK(rnd(8)); GUEST[0x1500] = (uint64_t)rnd(43) << 32 | 7; GUEST[0x1501] = rnd(43);
        go(TROPHY_BLOCK | (int)rnd(31) << 4 | (int)rnd(2) << 9);
        fill(); go(12 + (int)rnd(4)); break;
    }
}

static void page_step(void) {
    switch (rnd(9)) {
    case 0: fill(); regs[20] = 1u << (rnd(3) ? 11 + rnd(2) : 5); cup(site(K_PAGE, (int)rnd(2), 0, 0, 0)); done(); break;
    case 1: case 2: {   /* the cursor, where its button may have no cup */
        for (int i = 0; i < 12; i++) put32(P(CUP_BUTTON(i)) + 0x3d0, rnd(2) ? rnd(41) : (uint32_t)-1);
        for (int i = 0; i < 12; i++) SCREEN[0x4c0 / 8 + i] = rnd(20) ? P(CUP_BUTTON(i)) : 0;
        SCREEN[0x1b0 / 8] = P(SCRATCH); put32(P(SCRATCH) + 0x30, rnd(14));
        put32(P(SCREEN) + 0x124, rnd(5) ? 1 : 4); put32(P(SCREEN) + 0x1a8, rnd(5) ? 1u << 31 : 1);
        for (int after = 0; after < 2; after++) { fill(); regs[19] = P(SCREEN); cup(site(K_PAGE, 4 + after, 0, 0, 0)); done(); }
        break;
    }
    case 3: fill(); regs[19] = P(SCREEN); SCREEN[0x5a0 / 8] = 0; cup(site(K_PAGE, 2, 0, 0, 0)); done(); break;
    case 4: fill(); put32(P(STACK) + 8, rnd(43) - 1); cup(site(K_PAGE, 3, 0, 0, 0)); done(); break;
    case 5: case 6: for (uint32_t i = 12; i < 24; i++) { fill(); regs[25] = i; cup(K_PAGE2); done(); } break;
    case 7: fill(); cup(site(K_PAGE2, 1, 0, 0, 0)); done(); fill(); cup(site(K_PAGE2, 2, 0, 0, 0)); name(8); done(); break;
    case 8: fill(); SCRATCH[0] = rnd(3) - 1; regs[20] = P(SCRATCH); cup(site(K_PAGE2, 3, 0, 0, 0)); done();
            fill(); regs[8] = rnd(2) ? 0xffffffff : 5; cup(site(K_PAGE2, 4, 0, 0, 0)); done(); break;
    }
}

static const char *const ICONS[] = {"Kinoko", "Flower", "Star"};
static void value_step(void) {
    switch (rnd(8)) {
    case 0: {
        int kind = K_CUP + (int)rnd(3); uint64_t b = P(GUEST) + (rnd(5) ? 0 : 8);
        fill(); regs[8] = b; regs[9] = (kind == K_CUP ? 20 + rnd(25) : 118 + rnd(75)); if (!rnd(8)) regs[9] = (uint64_t)-3; if (!rnd(8)) regs[9] |= 1ull << 32;
        cup(site(kind, 10, 8, 9, 0));
        if (!in_guest(regs[10])) { entry("entry", regs[10] + (kind == K_CUP ? 0 : kind == K_MAP_RACE ? 0xc80 : 0x1058), kind == K_CUP ? 0x80 : 8); regs[10] = was[10]; }
        done(); break;
    }
    case 1: { int c = (int)rnd(2); fill(); regs[19] = c ? 25 + rnd(20) : 124 + rnd(70); cup(site(K_NAME, c, 0, 0, 0)); name(0); done(); break; }
    case 2: fill(); SCRATCH[0] = rnd(45); regs[1] = P(SCRATCH); cup(K_PASS); done(); break;
    case 3: fill(); regs[8] = P(GUEST); regs[9] = rnd(45); cup(K_CUPLABEL); done(); break;
    case 4: fill(); SCRATCH[0] = rnd(200); SCRATCH[1] = P(GUEST + 0x40); regs[8] = P(SCRATCH + 1); regs[21] = P(SCRATCH); cup(K_PICT); name(20); done(); break;
    case 5: fill(); regs[20] = 100 + rnd(100); cup(site(K_LOOP, 20, 0, 0, 0)); done(); fill(); regs[20] = rnd(4) * 0x7fffffffu; cup(site(K_LOOP, 20, 0, 0, 0)); done(); break;
    case 6: {
        int base = rnd(2) ? 31 : 29, at = (int)rnd(0x80) * 4 - 0x100;
        for (int i = 0; i < 3; i++) SCRATCH[i + 4] = P(ICONS[i]);
        fill(); regs[29] = P(GUEST + 0x1000); regs[99] = P(GUEST + 0x1000) - 16; put32(P(GUEST + 0x1000) + (uint64_t)(int64_t)at, rnd(45));
        regs[8] = P(SCRATCH + 4); regs[9] = rnd(3); cup(site(K_ICON, base, at & 31, at >> 5 & 31, 0)); name(2); SCRATCH[4] = SCRATCH[5] = SCRATCH[6] = 0; done(); break;
    }
    case 7: for (int i = 0; i < 40 && rnd(200); i++) {
            fill(); regs[8] = rnd(50) ? P(ICONS[1]) : 0; cup(K_PRELOAD);
            if (!(regs[96] >> 30 & 1)) { printf(" file %s", (const char *)(uintptr_t)STACK[1]); STACK[1] = 0; }
            done(); if (regs[96] >> 30 & 1) break;
        }
        break;
    }
}

/* what the game writes into an entry it was given */
static void play(uint64_t e, int size, int place) {
    if (size == 0x5c) {
        uint64_t v = rnd(2) ? P(MAIN) + rnd(0x1000) * 8 : e + rnd(0x5c);   /* kept relative to main or to the entry */
        put32(e, rnd(4) ? (uint32_t)place : (uint32_t)-1); put32(e + 0x24, rnd(1000)); memcpy((void *)(uintptr_t)(e + 0x30), &v, 8);
    }
    if (size == 0x1a0) {
        put32(e + 0xc, rnd(4) ? rnd(6) : (uint32_t)-1); put32(e + 0x14, rnd(99));
        uint64_t v = P(MAIN) + rnd(0x1000) * 8; memcpy((void *)(uintptr_t)(e + 0x80), &v, 8); memcpy((void *)(uintptr_t)(e + 0x94), "sg1", 4);
    }
}
static uint64_t records(uint32_t which) { return P(SAVE) + (which < 16 ? which / 2 * USER_SIZE + 0x530 + which % 2 * CLASS : STAFF + which % 2 * CLASS); }
static void record_step(void) {
    static const int ODD[] = {0x40, 0x48, 0x50};
    int place = rnd(4) ? 107 + (int)rnd(10) : (int)rnd(190) - 2, size = rnd(3) ? 0x1a0 : 0x5c; uint64_t at, lacks = 0, sp = P(DEEP);
    if (size == 0x5c) at = P(LISTS) + rnd(2) * 96 * 0x5c;
    else switch (rnd(4)) {
        case 0: at = records(rnd(18)); break;
        case 1: at = records(rnd(16)) - 0x530; lacks = 0x530; break;
        case 2: at = sp + 0x13900 + rnd(2) * CLASS; break;
        default: at = sp + 0xd0 + rnd(2) * CLASS; break;
    }
    if (!rnd(300)) { size = PICK(ODD); lacks = 0; at = records(rnd(18)); }
    if (!main_base) lacks = 0;   /* no save object */
    fill(); regs[9] = (uint32_t)place; regs[10] = (uint32_t)size; regs[11] = at; regs[99] = sp - 16;
    int p = 9, s = 10, b = 11;
    switch (rnd(12)) { case 0: p = 18; x18 = (uint32_t)place; break; case 1: s = 18; x18 = (uint32_t)size; break; case 2: b = 18; x18 = at; break; case 3: regs[10] = (uint32_t)-size; break; }
    cup(site(K_REC, 12, p, s, b));
    if (!in_guest(regs[12])) { uint64_t e = regs[12] + lacks; entry("record", e, size); regs[12] = was[12]; if (rnd(2)) play(e, size, place); }
    done();
}
static void fill_step(void) {   /* the game empties a user's records and fills them from the ghost list */
    uint32_t user = rnd(8), class = rnd(2);
    fill(); regs[19] = records(2 * user); cup(site(K_PAGE2, 5, 0, 0, 0)); done();
    fill(); regs[24] = 3; cup(site(K_PAGE2, 6, 0, 0, 0)); done();
    fill(); regs[24] = 0; regs[25] = records(2 * user + class) + CLASS + 0x198; regs[26] = P(LISTS) + (class * 96 + 95) * 0x5c + 0x2c;
    for (;;) {
        cup(site(K_PAGE2, 6, 0, 0, 0));
        if (!regs[24]) break;
        uint64_t r = regs[25] - 0x198, g = regs[26] + 0x5c - 0x2c;
        entry("ghost", g, 0x5c); entry("record", r, 0x1a0); play(r, 0x1a0, 0);
        uint64_t x25 = regs[25] + 0x1a0, x26 = regs[26] + 0x5c; regs[24] = was[24]; regs[25] = was[25]; regs[26] = was[26]; done();
        if (!rnd(60)) return;   /* left in the middle */
        regs[24] = 0; regs[25] = x25; regs[26] = x26;
    }
    regs[25] = was[25]; regs[26] = was[26]; done();
}
static const char *const FILES[] = {"peanuts_extra_cups.bin", "sg109.dat", "fg170.dat", "sg15.dat", "dg109.dat", "sg1a9.dat", "sg109.dax", "userdata.dat", ""};
static void hidden(const char *file) { printf("%s hidden %d\n", file, hooks->save_hidden(file)); }
static void host_step(void) {
    static const char *const PATHS[] = {
        "/Audio/Resource/Stream/pBGM_WU_OCEAN_N.bfstm", "Audio/Resource/Stream/pBGM_WU_OCEAN_F.bfstm", "//Audio/Resource/Stream/pBGM_X_N.bfstm",
        "/Audio/Resource/Stream/pBGM_WU_OCEAN_REPLAY.bfstm", "/Audio/Resource/Stream/pBGM__N.bfstm", "/Audio/Resource/Stream/pBGM_WU_OCEAN_N.bfst",
        "/Audio/Resource/Stream/pBGM_A_NAME_THAT_HAS_31_CHARACTERS_1_N.bfstm", "/Audio/Resource/Stream/pBGM_A_NAME_THAT_HAS_32_CHARACTERS_12_N.bfstm",
        "/Audio/Resource/Stream/BGM_MENU.bfstm", "/UI/EU-n/message.sarc", "/UI/EUen/message.sarcx", "UI/EUenx/message.sarc", "/UI/EUen/message.sarc", "/UI/EUde/message.sarc", "", "/"};
    if (rnd(40)) { const char *p = PICK(PATHS), *to = hooks->rom_redirect(p); printf("%s -> %s\n", p, to ? to : "itself"); }
    else {
        hidden(PICK(FILES));
        if (!rnd(3)) { int moved = !rename("save/peanuts_extra_cups.bin", "save/aside"); hidden("sg109.dat"); if (moved) rename("save/aside", "save/peanuts_extra_cups.bin"); }
        hooks->save_commit_extra(rnd(3) ? "UserSave" : "CommonSave", rnd(9) ? "save" : "none");
    }
}

int main(int argc, char **argv) {
    (void)argc; seed = (uint32_t)atoi(argv[2]); pass = atoi(argv[3]);
    if (mmap(GUEST, GUEST_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0) != (void *)GUEST) return 2;
    strcpy((char *)(GUEST + 0x40), "pBGM_WU_OCEAN_N");
    MANAGER[0x108 / 8] = P(GUEST + 0x40);
    main_base = (uint8_t *)MAIN; MAIN[0x12fb388 / 8] = P(GUEST + 2);
    GUEST[2] = P(GUEST + 4); GUEST[4 + 4] = P(GUEST + 10); GUEST[11] = P(RACE);   /* the race */
    GUEST[4 + 5] = P(LISTS + 0x3000); LISTS[0x3000 + 0x190 / 8] = P(LISTS + 0x3100); LISTS[0x3100 + 0x810 / 8] = P(SAVE);
    char *names = (char *)MAIN + 0xed765d; names += sprintf(names, "None"); for (int i = 0; i < 123; i++) names += sprintf(names, i % 9 ? ", T%d" : ",T%d ", i);
    RACE[0x1b0 / 8] = P(RACERS); RACERS[0x238 / 8] = P(LIST);
    for (int i = 0; i < 12; i++) { LIST[10 + i] = P(RACER(i)); RACER(i)[10] = P(KART(i)); KART(i)[0x578 / 8] = 0x4120; }   /* read misaligned: 10 */
    for (int i = 0; i < PARTS; i++) { part(i)[0x70 / 8] = 0xa110 + (uint64_t)i; part(i)[0xd0 / 8] = (uint64_t)rnd(14) << 24; }
    SAVE[0x160 / 8] = P(LISTS + 0x3400); LISTS[0x3400 + 0x188 / 8] = P(LISTS);
    for (uint32_t t = 0; t < 18; t++) {
        int empty = (int)rnd(120);   /* some tables have no empty entry */
        for (int i = 0; i < 96; i++) {
            uint64_t r = records(t) + (uint64_t)i * 0x1a0, v = r + 0x94;
            put32(r, (uint32_t)i); put32(r + 0xc, i < empty ? 3 : (uint32_t)-1); memcpy((void *)(uintptr_t)(r + 0x88), &v, 8); memcpy((void *)(uintptr_t)(r + 0x94), "game", 5);
        }
    }
    for (int i = 0; i < 192; i++) put32(P(LISTS) + (uint64_t)i * 0x5c, i % 96 < 90 ? (uint32_t)i : (uint32_t)-1);
    for (int u = 0; u < 8; u++) { uint64_t o = P(LISTS + 0x3500) + (uint64_t)u * 0x200; SAVE[0xf8 / 8 + u] = u == 6 ? 0 : o; *(uint64_t *)(uintptr_t)(o + 0x188) = BLOCK(u); }
    mk8_cups_attach(); mk8_hud_attach();
    fill(); regs[0] = P(GUEST); cup(K_CTOR); done();
    for (int i = 0; i < 9; i++) hidden(FILES[i]);
    /* all of the table */
    for (uint64_t i = 24; i < 42; i++) {
        fill(); regs[8] = P(GUEST); regs[9] = i; cup(site(K_CUP, 10, 8, 9, 0)); if (!in_guest(regs[10])) { entry("entry", regs[10], 0x80); regs[10] = was[10]; } done();
        fill(); regs[8] = P(GUEST); regs[9] = i; cup(K_CUPLABEL); done();
        fill(); regs[19] = i + 1; cup(site(K_NAME, 1, 0, 0, 0)); name(0); done();
    }
    for (uint32_t i = 122; i < 188; i++) {
        fill(); put32(P(SOUND) + 0x494, i); regs[19] = P(SOUND); cup(site(K_SOUND, 9, 19, 0, 0)); done();
        fill(); regs[19] = i + 1; cup(K_NAME); name(0); done();
    }
    for (int n = atoi(argv[1]); n > 0; n--) {
        switch (rnd(10)) {
        case 0: case 1: case 2: change(); break;
        case 3: case 4: case 5: hud_step(); break;
        case 6: page_step(); break;
        case 7: value_step(); break;
        case 8: if (rnd(4)) record_step(); else fill_step(); break;
        case 9: host_step(); break;
        }
    }
    uint64_t h = 1; for (uint64_t *w = SAVE; w < MAIN; w++) h = hash(h, *w);
    printf("save %llx\n", (unsigned long long)h);
    return 0;
}
"""

SONGS = ("EUde\tCT_1\tA\tN\tMeer\tKomponist\nEUen\tCT_1\tA\tN\tOcean\tSomeone\nEUen\tCT_1\tB\tN\tOcean B\tOther\nEUen\tCT_2\tA\tN\tPok\u00e9mon \U0001f3b5\tNintendo\n"
         f"EUen\tCT_3\tA\tN\tLaps\tx\nEUen\tCT_3\tA\tF\tLast\tx\nEUen\tCT_3\tB\tF\tLast B\t\nEUen\tCT_4\tA\tN\t{'long ' * 30}\t{'y' * 61}\U0001f3b5z\n")


def cups_table(rng: random.Random, cups: int) -> str:
    """A table of that many cups, its rows mixed."""
    tracks = [f"CT_{k}" for k in range(4 * cups)]
    rows = [f"track\t{t}\t{rng.randrange(1 << 32)}\t{rng.choice(['-', '1460', '4294967295'])}\t{rng.choice(['Nope', f'T{rng.randrange(123)}'])}" for t in tracks]
    rows += [f"cup\t{12300 + c}\tIcon{c}\t" + "\t".join(tracks[4 * c:4 * c + 4]) for c in range(cups)]
    rng.shuffle(rows)
    if rng.randrange(3):
        rows.insert(rng.randrange(len(rows) + 1), "menutext\tT_PortBy_00\t12600")
    return "\n".join(["# the port's cups", "", *rows]) + "\n"


def damaged_table(rng: random.Random) -> str:
    """A table with one change, which most often makes it none."""
    text = cups_table(rng, rng.choice([1, 2, 16]))
    at = rng.randrange(len(text))
    return rng.choice([
        text[:at] + text[at + 1:], text[:at] + rng.choice("\t\n #_-9x\u00e9") + text[at:], text[:at], text + "cup\t1\tX\tCT_0\tCT_1\tCT_2\tCT_3\n",
        text + "track\tCT_0\t1\t-\tT20\n", text + "menutext\tA\t1\nmenutext\tB\t2\n", text.replace("\n", "\r\n"), text + "track\tLAST\t 7\t+5\tT20",
        text.replace("Icon0", "I" * rng.choice([26, 32])), ""])


def build(tmp: Path, name: str, library: list[Path]) -> Path:
    exe = tmp / name
    subprocess.run([CC, "-O1", "-D_GNU_SOURCE", f"-I{MOD}", f"-I{ROOT / 'engine/host'}", tmp / "driver.c", *library, "-o", exe, "-lpthread", "-ldl", "-lm"], check=True)
    return exe


@unittest.skipUnless(os.name == "posix" and CC and CARGO, "a C compiler and cargo on Linux or macOS required")
class TestCtgpOldC(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        subprocess.run([CARGO, "build", "--release", "--locked", "--quiet", "--manifest-path", MOD / "Cargo.toml", "--target-dir", self.tmp], cwd=ROOT / "crates", check=True)
        (self.tmp / "driver.c").write_text(DRIVER, encoding="utf-8")
        stubs = [MOD / "mk8_cups.c", MOD / "mk8_hud.c", next((self.tmp / "release").glob("*mod_ctgp.[al]*"))]
        self.programs = [build(self.tmp, "old", [OLD / "mk8_cups.c", OLD / "mk8_hud.c"]), build(self.tmp, "new", stubs)]

    def compare(self, world: str, table: str, runs: list[int], steps: int, has_pass: bool) -> str:
        """Runs both programs, each in folders of its own, once for each seed: a run finds the save of the one before. What the old one printed."""
        said = []
        for exe in self.programs:
            home = self.tmp / world / exe.stem
            stream = home / "mods/Audio/Resource/Stream"
            for folder in (stream, home / "mods/Peanuts", home / "save"):
                folder.mkdir(parents=True)
            (home / "mods/Peanuts/cups.tsv").write_bytes(table.encode())
            (home / "mods/Peanuts/songs.tsv").write_bytes((SONGS + "not a row\n" * (len(table) % 2)).encode())
            for track in ("CT_1", "CT_3"):
                (stream / f"pBGM_{track}_B_N.bfstm").touch()
            out = [subprocess.run([exe, str(steps), str(seed), str(int(has_pass))], cwd=home, check=True, capture_output=True).stdout.decode() for seed in runs]
            files = sorted((f.name, f.read_bytes()) for f in (home / "save").iterdir())
            said.append(("".join(out).splitlines(), files))
        (old, old_files), (new, new_files) = said
        for n, (a, b) in enumerate(zip(old, new, strict=False)):
            self.assertEqual(a, b, f"{world}, line {n} after {old[max(0, n - 3):n]}")
        self.assertEqual(len(old), len(new), world)
        self.assertEqual(old_files, new_files, world)
        return "\n".join(old)

    def test_long_runs(self) -> None:
        worlds = [(f"{cups} cups, pass {has_pass}", cups, has_pass) for cups in (2, 16) for has_pass in (False, True)]
        with ThreadPoolExecutor() as pool:
            jobs = [pool.submit(self.compare, name, cups_table(random.Random(n), cups), [n + 1, n + 11, n + 21], 20_000, has_pass)
                    for n, (name, cups, has_pass) in enumerate(worlds)]
            old = "\n".join(job.result() for job in jobs)
        # the runs reached what there is to compare
        for what in ("mk8 hud: ", ' text "ff1', ' text ""', ' text "4', " name ", " find T_PortBy_00", " muted 1", "7 7: x0=", " trophies ", " record ", " ghost ", " entry ",
                     " file UI/cmn/race/ym_CupIconIcon1_Line^s.bntx", "its version B", "its version A", "pBGM_CT_1_B_N.bfstm", "extra track records from save/", "could not write",
                     "sg109.dat hidden 0", "sg109.dat hidden 1", "table 31", "songs of the mod in EUen"):
            self.assertTrue(what in old, what)

    def test_damaged_tables(self) -> None:
        with ThreadPoolExecutor() as pool:
            jobs = [pool.submit(self.compare, f"table {n}", damaged_table(random.Random(n)), [n + 1], 300, n % 2 == 0) for n in range(150)]
            old = [job.result() for job in jobs]
        self.assertTrue(any("no extra cups" in out for out in old) and any("extra cups (" in out for out in old))


if __name__ == "__main__":
    unittest.main()
