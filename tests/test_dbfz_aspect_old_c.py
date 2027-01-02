# SPDX-License-Identifier: GPL-3.0-only
"""The DRAGON BALL FighterZ mod library's gate and vertex hook (engine/mods/dbfz/src/aspect.rs) against the C they were
(archive/c-reference/engine/mods/dbfz/dbfz_aspect.c), each behind the library's own entry (mod_dbfz.c): the same guest memory at the same address, the same
gate calls and draws in the same random order, and after each the same registers, memory, viewport request, switch reads and log lines. The shape is read
once a process, so each shape and environment is a run of its own."""

import os
import platform
import shutil
import subprocess
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CC = shutil.which("clang")  # the phone's compiler: -ffp-contract=on fuses as its build does
CARGO = shutil.which("cargo")
STEPS = 12_000
BUILD = "39adb54619956c8e93d3a37777f32ece"

DRIVER = r"""
#include "dbfz.h"
#include <math.h>
#include <stdarg.h>
#include <sys/mman.h>
int dm_mod_init(const dm_mod_host_t *host);
extern const int dm_mod_gates[];
static uint32_t seed;
static uint32_t rnd(uint32_t n) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed % n; }
#define PICK(a) (a)[rnd(sizeof(a) / sizeof *(a))]

/* the switches: what the process started with (env_get) and what live control set since (env_str) */
enum { KEYS = 16 };
static struct { char key[32], value[256]; } boot[KEYS], live[KEYS];
static void put(void *table, const char *key, const char *value) {
    struct { char key[32], value[256]; } *t = table;
    int i = 0; while (i < KEYS - 1 && t[i].key[0] && strcmp(t[i].key, key)) i++;
    snprintf(t[i].key, sizeof t[i].key, "%s", key); snprintf(t[i].value, sizeof t[i].value, "%s", value ? value : "\1");
}
static const char *get(const void *table, const char *key) {
    const struct { char key[32], value[256]; } *t = table;
    for (int i = 0; i < KEYS; i++) if (!strcmp(t[i].key, key)) return strcmp(t[i].value, "\1") ? t[i].value : NULL;
    return NULL;
}
static const char *t_env_get(const char *key) { printf(" get %s", key); return get(boot, key); }
static int t_env_str(const char *key, char *out, size_t n) {
    printf(" str %s %d", key, (int)n);
    const char *v = get(live, key);
    if (!v || !*v) return 0;
    snprintf(out, n, "%s", v); return 1;
}
static void t_log(const char *fmt, ...) { va_list a; va_start(a, fmt); printf("\n| "); vprintf(fmt, a); va_end(a); puts(""); }
static const char *build; static void (*gate)(uint64_t *, int); static dm_mod_vertex_hook_t hook; static dm_mod_vp_adjust_t vp;
static uint64_t frame_no = 1; static int vp_calls, frame_calls, refuse;
static int t_gate(const char *name, int number, void (*fn)(uint64_t *, int)) { printf("gate %s %d\n", name, number); if (refuse) return -1; gate = fn; return 0; }
static const char *t_main_build(void) { return build; }
static uint64_t t_frame(void) { frame_calls++; return frame_no; }
static int t_vertex_hook(dm_mod_vertex_hook_t fn) { printf(" vertex_hook"); hook = fn; return 0; }
static dm_mod_vp_adjust_t *t_vp_adjust(void) { vp_calls++; return &vp; }
static dm_mod_host_t table = {.abi = DM_MOD_ABI, .size = sizeof(dm_mod_host_t), .log = t_log, .gate = t_gate, .main_build = t_main_build, .frame = t_frame,
                              .vertex_hook = t_vertex_hook, .vp_adjust = t_vp_adjust, .env_str = t_env_str, .env_get = t_env_get};

/* the guest's memory, at one address in both programs */
#define BASE 0x300000000ull
enum { SIZE = 0x8000, VI = 0x100, AXIS = 0x800, ORG = 0x840, SINK = 0x900, VB = 0x1000, IB = 0x6000, VERTS = 320 };
static uint8_t *mem;
static uint32_t hash(void) { uint64_t h = 14695981039346656037u; for (int i = 0; i < SIZE / 8; i++) h = (h ^ ((uint64_t *)mem)[i]) * 1099511628211u; return (uint32_t)(h ^ h >> 32); }
static uint32_t bits(float f) { uint32_t b; memcpy(&b, &f, 4); return b; }
static void after(const char *what) {
    printf(" %s memory %08x frame %d vp %d", what, hash(), frame_calls, vp_calls);
    if (vp.on) printf(" on %d %08x %08x %08x %08x", vp.on, bits(vp.fx), bits(vp.fy), bits(vp.kx), bits(vp.ky));
    memset(&vp, 0, sizeof vp); vp_calls = frame_calls = 0;
    puts("");
}

static int sizes[4][2] = {{1280, 720}, {1920, 1080}, {1920, 1080}, {1280, 720}};
static void res(void) {
    static const int32_t W[][2] = {{1280, 720}, {1920, 1080}, {1920, 1080}, {1280, 720}, {960, 540}, {1600, 900}, {3840, 2160}, {1024, 1024}, {0, 720}, {1280, 0},
                                   {-1280, -720}, {64, 36}, {16, 9}, {1284, 720}, {1321, 720}, {1305, 720}, {1296, 720}, {1291, 720}, {853, 480}};
    const int32_t *in = W[rnd(rnd(4) ? 4 : sizeof W / sizeof *W)];
    uint64_t r[32] = {0}; int32_t *w = (int32_t *)(mem + SINK + 12), *h = (int32_t *)(mem + SINK + 8);
    *w = in[0]; *h = in[1]; r[29] = BASE + SINK + 0x30;
    gate(r, 0);
    if (*w > 0 && *h > 0) { int k = rnd(4); sizes[k][0] = *w; sizes[k][1] = *h; if (rnd(2)) { sizes[0][0] = *w; sizes[0][1] = *h; } }
    printf(" %dx%d", *w, *h);
    after("res");
}

static void camera(void) {
    static const float FOV[] = {54, 54, 90, 90, 60, 45, 1, 1.5f, 169.9f, 170, 0, 30.25f, 101.5f};
    float *v = (float *)(mem + VI), *off = (float *)(mem + VI + 0x550), *org = (float *)(mem + ORG);
    int kind = rnd(4);
    if (kind != 3) {   /* 3: the view as the last call left it */
        for (int i = 0; i < 11; i++) v[i] = (float)((int)rnd(4001) - 2000) / 7.0f;
        v[6] = PICK(FOV);
        if (kind == 0) { v[0] = 0; v[1] = 800; v[2] = 0; v[3] = 0; v[4] = -90; v[5] = 0; if (rnd(4)) v[6] = 54; }
        if (kind == 1) { for (int i = 0; i < 6; i++) v[i] = rnd(8) ? 0.0f : -0.0f; if (rnd(4)) v[6] = 90; }
        if (kind < 2 && !rnd(8)) v[rnd(6)] += 0.5f;
        if (!rnd(40)) v[rnd(11)] = NAN;
    }
    off[0] = off[1] = 0; org[0] = 0; org[1] = (float)(rnd(2000)) / 3.0f; org[2] = 5;
    mem[VI + 0x2c] = (uint8_t)rnd(4); mem[AXIS] = (uint8_t)rnd(4);
    uint64_t r[32] = {0}; r[20] = BASE + VI; r[1] = rnd(6) ? BASE + AXIS : 0; r[3] = rnd(6) ? BASE + ORG : 0;
    uint32_t was = bits(v[6]);
    gate(r, 1);
    printf(" kind %d axis %d fov %08x%s org %08x off %08x", kind, mem[AXIS], bits(v[6]), bits(v[6]) != was ? " changed" : "", bits(org[1]), bits(off[1]));
    after("cam");
}

/* a vertex's x and y; now and then not a number or far off */
static void point(uint8_t *p, float x, float y) {
    if (!rnd(600)) x = NAN;
    if (!rnd(600)) y = rnd(2) ? NAN : (rnd(2) ? 1e6f : -1e6f);
    memcpy(p, &x, 4); memcpy(p + 4, &y, 4);
}
static float jitter(void) { static const float J[] = {0, 0, 0, 0.25f, -0.25f, 0.001f, -0.001f, 3, -3}; return J[rnd(9)] + (rnd(4) ? 0 : (float)((int)rnd(2001) - 1000) / 997.0f); }

/* a Slate picture, or something near one, in a window of W x H */
static void slate_box(float W, float H, float *x0, float *x1, float *y0, float *y1) {
    static const float WF[] = {0.5f, 0.97f, 0.98f, 0.981f, 1, 1.019f, 1.02f, 1.021f, 1.19f, 1.2f, 1.21f, 1.34f, 1.35f, 1.36f};
    static const float HF[] = {0.3f, 0.94f, 0.95f, 0.96f, 0.97f, 0.971f, 1, 1.049f, 1.05f, 1.051f, 1.099f, 1.1f, 1.11f};
    static const float OFF[] = {0, 0, -0.01f, -0.02f, -0.021f, 0.02f, 0.021f, 0.029f, 0.03f, -0.031f, 0.2f};
    int wider = (double)W / H > 16.0 / 9.0;
    float bw = wider ? H * 16.0f / 9.0f : W, bh = wider ? H : W * 9.0f / 16.0f;
    float w = bw * PICK(WF) + (rnd(3) ? 0 : jitter()), h = bh * PICK(HF) + (rnd(3) ? 0 : jitter());
    float x = (W - w) * 0.5f + W * PICK(OFF), y = H * PICK(OFF);
    if (!rnd(4)) x = rnd(2) ? 0 : W - w;
    if (!rnd(4)) y = (H - h) * (rnd(2) ? 0.5f : 1.0f);
    if (!rnd(8)) { x = (float)rnd((uint32_t)W + 1); y = (float)rnd((uint32_t)H + 1); w = (float)rnd(400) / 3; h = (float)rnd(300) / 7; }
    *x0 = x; *x1 = x + w; *y0 = y; *y1 = y + h;
}

/* one draw, kept so that it can be drawn again over what the hook left */
static struct { uint64_t vs; uint32_t stride; uint64_t ib; int itype; int32_t bv, first, count; float vpw, vph; } last;
static void index_put(int itype, int t, uint32_t i) {
    if (itype == 1) ((uint16_t *)(mem + IB))[t] = (uint16_t)i; else if (itype == 2) ((uint32_t *)(mem + IB))[t] = i; else mem[IB + t] = (uint8_t)i;
}
/* quads of vertices, as an index list or triangles of their own */
static void shape_draw(int quads, uint32_t stride, uint32_t pos, float (*box)[4]) {
    last.stride = stride;
    int indexed = rnd(3) != 0;
    last.itype = indexed ? (int)rnd(3) : -1;
    last.ib = indexed ? BASE + IB : 0;
    last.bv = !indexed ? 0 : rnd(40) ? (int)rnd(8) : -(int)rnd(12);
    last.first = indexed ? 0 : (int)rnd(8);
    int n = 0, t = 0;
    for (int q = 0; q < quads; q++) {
        float x0 = box[q][0], x1 = box[q][1], y0 = box[q][2], y1 = box[q][3];
        float xs[6] = {x0, x1, x1, x0, x1, x0}, ys[6] = {y0, y0, y1, y0, y1, y1};
        static const int CORNER[6] = {0, 1, 2, 0, 2, 3}, AT[4] = {0, 1, 2, 5};
        uint8_t *v = mem + VB + pos + (ptrdiff_t)(last.bv + last.first) * (ptrdiff_t)stride;
        if (indexed) {
            for (int k = 0; k < 4; k++) point(v + (size_t)(n + k) * stride, xs[AT[k]], ys[AT[k]]);
            for (int k = 0; k < 6; k++) index_put(last.itype, t++, (uint32_t)(n + CORNER[k]));
            n += 4;
        } else {
            for (int k = 0; k < 6; k++) point(v + (size_t)(n + k) * stride, xs[k], ys[k]);
            n += 6; t += 6;
        }
    }
    last.count = t - (rnd(16) ? 0 : (int)rnd(4));
}

static void window_of(float *W, float *H) {
    int k = rnd(3) ? 0 : (int)rnd(4);
    static const float OFF[] = {0, 0, 0, 0, 0, 0, 1, -1, 1.5f, -1.5f, 1.6f, -2, 100};
    *W = (float)sizes[k][0] + PICK(OFF); *H = (float)sizes[k][1] + PICK(OFF);
    if (!rnd(50)) *H = (float)rnd(70);
}
static const uint64_t SLATE[] = {0x7856974beed8b7acull, 0x90e62c0c44b5e135ull, 0x1234, 0xabc, 0x10000, 0xffffffffffffffffull, 16};

static void slate_draw(void) {
    float box[6][4], W, H; window_of(&W, &H);
    int quads = 1 + (int)rnd(6);
    for (int q = 0; q < quads; q++) slate_box(W, H, &box[q][0], &box[q][1], &box[q][2], &box[q][3]);
    last.vs = rnd(5) ? SLATE[rnd(2)] : rnd(2) ? SLATE[rnd(7)] : 0x5000 + rnd(48);
    last.vpw = W; last.vph = H;
    shape_draw(quads, 40, 24, box);
}

/* the 2D layer: a menu's pieces that stay from frame to frame, help bars, bands, fades */
static float menu[24][4]; static int nmenu;
static void layer_box(float Ws, float Hs, float *b) {
    static const float CY[] = {0.5f, 0.749f, 0.75f, 0.76f, 0.855f, 0.9f, 0.97f, 0.971f};
    static const float BH[] = {0.02f, 0.08f, 0.119f, 0.12f, 0.149f, 0.15f, 0.2f, 0.299f, 0.3f, 0.69f, 0.7f, 0.9f};
    static const float BW[] = {0.1f, 0.249f, 0.25f, 0.5f, 0.899f, 0.9f, 1, 1.02f, 1.021f, 1.4f};
    float w = Ws * PICK(BW), h = Hs * PICK(BH), cx = Ws * 0.5f, cy = Hs * PICK(CY);
    if (rnd(3) == 0) cx = (float)rnd((uint32_t)Ws + 1);
    if (rnd(4) == 0) cx = Ws * (0.5f + (rnd(2) ? 0.099f : -0.101f));
    if (rnd(3) == 0) { w = Ws * (float)(1 + rnd(30)) / 100; h = Hs * (float)(1 + rnd(20)) / 100; cy = (float)rnd((uint32_t)Hs + 1); }
    b[0] = cx - w * 0.5f + (rnd(4) ? 0 : jitter()); b[1] = b[0] + w;
    b[2] = cy - h * 0.5f + (rnd(4) ? 0 : jitter()); b[3] = b[2] + h;
    if (rnd(5) == 0) { float top = Hs * (rnd(2) ? 0.83f : 0.829f), bottom = Hs * (rnd(2) ? 0.98f : 0.981f); if (rnd(2)) { b[2] = top; b[3] = top + Hs * 0.05f; } else { b[3] = bottom; b[2] = bottom - Hs * 0.05f; } }
}
static void native_draw(void) {
    float box[3][4], W, H; window_of(&W, &H);
    float Ws = W / 10.0f, Hs = H / 10.0f;
    if (!rnd(40) || !nmenu) { nmenu = 2 + (int)rnd(22); for (int i = 0; i < nmenu; i++) layer_box(Ws, Hs, menu[i]); }
    int quads = 1 + (int)rnd(rnd(3) ? 1 : 3);
    for (int q = 0; q < quads; q++) {
        if (rnd(4)) { memcpy(box[q], menu[rnd(nmenu)], sizeof box[q]); if (!rnd(6)) { float d = jitter() * 0.1f; box[q][0] += d; box[q][1] += d; } }
        else layer_box(Ws, Hs, box[q]);
    }
    if (!rnd(3)) frame_no++;
    last.vs = 0xa70368370bfa7097ull; last.vpw = W; last.vph = H;
    shape_draw(quads, 48, 0, box);
}

static void other_draw(void) {
    static const uint32_t STRIDE[] = {12, 16, 20, 32, 44, 48, 64, 68, 40};
    float box[2][4]; for (int q = 0; q < 2; q++) for (int k = 0; k < 4; k++) box[q][k] = (float)((int)rnd(3000) - 500) / 7;
    last.vs = rnd(3) ? 0x77 + rnd(3) : 0xa70368370bfa7097ull;
    window_of(&last.vpw, &last.vph);
    shape_draw(2, PICK(STRIDE), 0, box);
}

static void draw(void) {
    if (!hook) return;
    int what = rnd(12);
    if (what < 4) slate_draw(); else if (what < 9) native_draw(); else if (what < 10) other_draw();   /* else the last one again */
    if (!last.stride) return;
    int32_t count = rnd(60) ? last.count : (int32_t)rnd(3);
    hook(last.vs, rnd(100) ? BASE + VB : 0, last.stride, last.ib, last.itype, last.bv, last.first, count, last.vpw, last.vph);
    printf(" vs %llx stride %u n %d", (unsigned long long)last.vs, last.stride, count);
    after("draw");
}

static void change(void) {
    static const char *const KEY[] = {"DM_DBFZ_CAM_LOG", "DM_DBFZ_UI", "DM_DBFZ_UI_LOG", "DM_DBFZ_VSCAM", "DM_DBFZ_COVER", "DM_DBFZ_CS_D1", "DM_DBFZ_CS_D2", "DM_DBFZ_CS_BACK",
                                      "DM_DBFZ_CS_SHIFT", "DM_DBFZ_ASPECT"};
    static const char *const ANY[] = {NULL, "", "0", "1", "3", "-1", "40", "x", "4              a", "4              b", "7.0000000000000000000000000000000000009"};
    static const char *const COVER[] = {NULL, "", "0", "0.999", "1", "1.15", "1.3", "2", "5", "abc", "0000000000000000000000000000002", "0000000000000000000000000000001.5"};
    static const char *const D1[] = {NULL, "680", "100", "3000", "0", "-50", "680.3", "701.77"};
    static const char *const D2[] = {NULL, "3650", "700", "679", "500", "0", "-5", "100000", "3650.7", "3333.33"};
    static const char *const BACK[] = {NULL, "-1", "0", "300", "5000", "1e30"};
    static const char *const SHIFT[] = {NULL, "-1", "0", "0.1", "0.5", "-0.5"};
    static const char *const UI[] = {NULL, NULL, NULL, "1", "0", "01", ""};
    static const char *const UI_LOG[] = {NULL, "", "0", "-1", "4", "200", "201", "1000000", "9              a", "9              b"};
    int k = rnd(10);
    const char *v = k == 4 ? PICK(COVER) : k == 5 ? PICK(D1) : k == 6 ? PICK(D2) : k == 7 ? PICK(BACK) : k == 8 ? PICK(SHIFT) : k == 1 || k == 3 ? PICK(UI) : k == 2 ? PICK(UI_LOG) : PICK(ANY);
    put(live, KEY[k], v);
    if (k < 9 && !rnd(3)) put(boot, KEY[k], v);
}

int main(int argc, char **argv) {
    int steps = atoi(argv[1]), mode = atoi(argv[3]);
    seed = (uint32_t)atoi(argv[2]); build = argv[4];
    mem = mmap((void *)BASE, SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0);
    if (mem != (void *)BASE) return 2;
    for (int i = 5; i < argc; i++) { char *eq = strchr(argv[i], '='); *eq = 0; put(boot, argv[i], eq + 1); }
    printf("gates %d %d\n", dm_mod_gates[0], dm_mod_gates[1]);
    dm_mod_host_t bad = table; bad.abi = DM_MOD_ABI + 1; printf("abi %d\n", dm_mod_init(&bad));
    bad = table; bad.size = (uint32_t)offsetof(dm_mod_host_t, main_build); printf("short %d\n", dm_mod_init(&bad));
    printf("null %d\n", dm_mod_init(NULL));
    refuse = 1; printf("refused %d\n", dm_mod_init(&table)); refuse = 0;
    /* 1: no live control; 2: a table that stops before env_get; 3: before env_str */
    if (mode == 1) table.env_str = NULL;
    if (mode == 2) table.size = (uint32_t)offsetof(dm_mod_host_t, env_get);
    if (mode == 3) table.size = (uint32_t)offsetof(dm_mod_host_t, env_str);
    printf("init %d\n", dm_mod_init(&table));
    for (int n = 0; n < steps; n++) {
        int what = rnd(20);
        if (what < 2) change(); else if (what < 4) res(); else if (what < 9) camera(); else draw();
    }
    return 0;
}
"""

# (host mode, main's build, switches at start)
RUNS = [
    (0, BUILD, {"DM_VK_PICTURE_ASPECT": "4:3"}),
    (0, BUILD, {"DM_VK_PICTURE_ASPECT": "21:9"}),
    (0, BUILD, {"DM_VK_PICTURE_ASPECT": "1:1", "DM_DBFZ_HEIGHT": "1200", "DM_DBFZ_AXIS": "2"}),
    (0, BUILD, {"DM_VK_PICTURE_ASPECT": "10:9", "DM_DBFZ_HEIGHT": "9000", "DM_DBFZ_AXIS": "-1"}),
    (0, BUILD, {"DM_VK_PICTURE_ASPECT": "16:9"}),
    (0, BUILD, {}),
    (0, BUILD, {"DM_DBFZ_ASPECT": "1.79"}),
    (0, BUILD, {"DM_DBFZ_ASPECT": "5", "DM_VK_PICTURE_ASPECT": "4:3"}),
    (0, BUILD, {"DM_DBFZ_ASPECT": "", "DM_VK_PICTURE_ASPECT": "0.39"}),
    (0, BUILD, {"DM_DBFZ_ASPECT": "inf:inf", "DM_DBFZ_AXIS": "-2"}),
    (0, "0123456789abcdef0123456789abcdef", {"DM_VK_PICTURE_ASPECT": "4:3"}),
    (0, BUILD, {"DM_DBFZ_ASPECT": " 2.4 junk", "DM_DBFZ_HEIGHT": "x", "DM_DBFZ_UI_VS": "1234,0xabc,,zz"}),
    (0, BUILD, {"DM_DBFZ_ASPECT": "3:2", "DM_DBFZ_UI_VS": "10000,ffffffffffffffff," + "1," * 11 + "10,1234", "DM_DBFZ_UI_LOG": "500"}),
    (1, BUILD, {"DM_DBFZ_ASPECT": "4:3", "DM_DBFZ_UI_LOG": "30", "DM_DBFZ_CAM_LOG": "5", "DM_DBFZ_COVER": "1.2"}),
    (2, BUILD, {"DM_VK_PICTURE_ASPECT": "4:3"}),
    (3, BUILD, {"DM_VK_PICTURE_ASPECT": "4:3"}),
]

# what the runs must have reached, so that there is something to compare
REACHED = (
    "[RED] dbfz aspect: ", "the game renders at ", "own 16:9 size", "r.SetRes ", "docked height 1200", "camera letterbox off", "dbfz cam f",
    "character select camera", "kind 1 axis 1 fov", "kind 2 axis 1 fov", "dbfz ui el C", "dbfz ui el -", "dbfz ui native G", "dbfz ui native O",
    "dbfz ui native -", "dbfz ui native L", "dbfz ui native   group", " (own)", "past the layer's width", "dbfz ui other vs", " indexed", "(not hooked)",
    " vp 1 on 1", "refused -1", "str DM_DBFZ_CS_SHIFT 32", "get DM_DBFZ_UI_VS",
)


@unittest.skipUnless(os.name == "posix" and CC and CARGO, "clang and cargo on Linux or macOS required")
class TestDbfzAspectOldC(unittest.TestCase):
    def test_same_registers_memory_and_requests_as_the_old_c(self) -> None:
        mod, old_c = ROOT / "engine/mods/dbfz", ROOT / "archive/c-reference/engine/mods/dbfz/dbfz_aspect.c"
        flags = ["-O1", "-D_GNU_SOURCE", "-ffp-contract=on"] + (["-mfma"] if platform.machine() in ("x86_64", "AMD64") else [])
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run([CARGO, "build", "--release", "--locked", "--quiet", "--manifest-path", mod / "Cargo.toml", "--target-dir", tmp],
                           cwd=ROOT / "crates", check=True)
            (Path(tmp) / "driver.c").write_text(DRIVER, encoding="utf-8")
            exes = []
            for name, *aspect in (("old", old_c), ("new", mod / "dbfz_aspect.c", Path(tmp) / "release/libmod_dbfz.a")):
                exes.append(Path(tmp) / name)
                subprocess.run([CC, *flags, f"-I{mod}", f"-I{ROOT / 'engine/host'}", Path(tmp) / "driver.c", mod / "mod_dbfz.c", *aspect, "-o", exes[-1],
                                "-lpthread", "-ldl", "-lm"], check=True)

            def run(n: int) -> list[list[str]]:
                mode, build, env = RUNS[n]
                args = [str(STEPS), str(n + 1), str(mode), build, *(f"{k}={v}" for k, v in env.items())]
                return [subprocess.run([exe, *args], check=True, capture_output=True, text=True, errors="replace").stdout.splitlines() for exe in exes]

            with ThreadPoolExecutor() as pool:
                results = list(pool.map(run, range(len(RUNS))))
        for (_, _, env), (old, new) in zip(RUNS, results, strict=True):
            for n, (a, b) in enumerate(zip(old, new, strict=False)):
                self.assertEqual(a, b, f"{env} line {n}")
            self.assertEqual(len(old), len(new), env)
        everything = "\n".join(line for old, _ in results for line in old)
        for what in REACHED:
            self.assertTrue(what in everything, what)


if __name__ == "__main__":
    unittest.main()
