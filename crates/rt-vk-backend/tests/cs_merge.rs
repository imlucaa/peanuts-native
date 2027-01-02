// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a dispatch is recorded with by `DM_VK_CS_MERGE`, over a driver that keeps which module each pipeline is made from.
//! The switch is read once, so each of its values has a process.
#![cfg(unix)]

use rt_pso::module::*;
use rt_pso::relay_cache::PnPsoModuleInfo;
use rt_vk_backend::facts::PnVkbShader;
use rt_vk_backend::pipeline::describe::PnVkbPipelineShader;
use rt_vk_backend::pipeline::driver::{PnVkbModuleDevice, pn_vkb_modules_install};
use rt_vk_backend::pipeline::layouts::PnVkbLayout;
use rt_vk_backend::pipeline::make::{PnVkbPipelineHost, pn_vkb_pipelines_open};
use rt_vk_backend::pipeline::modules::pn_vkb_modules_new;
use rt_vk_backend::pipeline::table::{
    pn_vkb_dispatch_merged, pn_vkb_dispatch_pipeline, take_merged,
};
use rt_vk_backend::pipeline::workers::force_async_pending;
use std::ffi::c_void;
use std::ptr::null;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

const CHILD: &str = "PN_TEST_CS_MERGE_CHILD";

/// The words of the modules (handles from 1) and the module of the pipelines (from 1001).
static MODULES: Mutex<Vec<Vec<u32>>> = Mutex::new(Vec::new());
static PIPELINES: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// The driver's cache holds every pipeline. / It refuses the merged ones.
static CACHED: AtomicBool = AtomicBool::new(true);
static REFUSES: AtomicBool = AtomicBool::new(false);
/// How often it was asked for a compute pipeline of its cache alone, and to compile one.
static TRIED: AtomicU64 = AtomicU64::new(0);
static COMPILED: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn create_module(
    _: *mut c_void,
    info: *const PnPsoModuleInfo,
    _: *const c_void,
    out: *mut u64,
) -> i32 {
    let mut all = MODULES.lock().unwrap();
    // SAFETY: a whole create info, a writable handle.
    unsafe {
        let words = std::slice::from_raw_parts((*info).p_code, (*info).code_size / 4);
        all.push(words.to_vec());
        *out = all.len() as u64;
    }
    0
}
unsafe extern "C" fn destroy(_: *mut c_void, _: u64, _: *const c_void) {}

/// `vkCreateComputePipelines`
unsafe extern "C" fn create_compute(
    _: *mut c_void,
    _: u64,
    _: u32,
    info: *const u8,
    _: *const c_void,
    out: *mut u64,
) -> i32 {
    // SAFETY: a `VkComputePipelineCreateInfo`: its flags, its stage's module.
    let (flags, module) = unsafe {
        let flags = info.add(16).cast::<u32>().read();
        (flags, info.add(48).cast::<u64>().read())
    };
    let cache_only = flags & 0x100 != 0;
    if cache_only {
        TRIED.fetch_add(1, SeqCst);
        if !CACHED.load(SeqCst) {
            return 1_000_297_000; // VK_PIPELINE_COMPILE_REQUIRED
        }
    } else {
        COMPILED.fetch_add(1, SeqCst);
    }
    let [x, y, _] = size(&MODULES.lock().unwrap()[module as usize - 1]);
    if REFUSES.load(SeqCst) && x * y > 64 {
        return -3; // VK_ERROR_INITIALIZATION_FAILED
    }
    let mut all = PIPELINES.lock().unwrap();
    all.push(module);
    // SAFETY: a writable handle.
    unsafe { *out = 1000 + all.len() as u64 };
    0
}

/// The operands of the first instruction of `op`.
fn operands(w: &[u32], op: u32) -> &[u32] {
    let mut i = 5;
    while w[i] & 0xffff != op {
        i += (w[i] >> 16) as usize;
    }
    &w[i + 1..i + (w[i] >> 16) as usize]
}

fn size(w: &[u32]) -> [u32; 3] {
    operands(w, 16)[2..].try_into().unwrap()
}

/// The workgroup and what the storage image holds (22 floats, 21 integers) of the module `pipeline` is made from.
fn made_from(pipeline: u64) -> ([u32; 3], u32) {
    let module = PIPELINES.lock().unwrap()[pipeline as usize - 1001];
    let w = &MODULES.lock().unwrap()[module as usize - 1];
    // (the image a variable is of: the last type of an image, which a retyped module adds)
    let (mut i, mut of, mut kinds) = (5, 0, [0; 100]);
    while i < w.len() {
        match w[i] & 0xffff {
            op @ (21 | 22) => kinds[w[i + 1] as usize] = op,
            25 => of = w[i + 2],
            _ => {}
        }
        i += (w[i] >> 16) as usize;
    }
    (size(w), kinds[of as usize])
}

/// A compute shader of 8x8 invocations that writes a float image at binding 3; `barrier`: and then waits.
fn shader_words(barrier: bool) -> Vec<u32> {
    let ins = |op: u32, a: &[u32]| -> Vec<u32> { [&[(a.len() as u32 + 1) << 16 | op], a].concat() };
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 50, 0];
    for i in [
        ins(17, &[1]),
        ins(17, &[56]),
        ins(14, &[0, 1]),
        ins(15, &[5, 1, 0x6e69_616d, 0, 20, 21]),
        ins(16, &[1, 17, 8, 8, 1]),
        ins(71, &[20, 11, 26]),
        ins(71, &[21, 11, 27]),
        ins(71, &[22, 34, 0]),
        ins(71, &[22, 33, 3]),
        ins(19, &[2]),
        ins(33, &[3, 2]),
        ins(22, &[4, 32]),
        ins(21, &[5, 32, 0]),
        ins(23, &[6, 5, 3]),
        ins(23, &[7, 4, 4]),
        ins(25, &[8, 4, 1, 0, 0, 0, 2, 0]),
        ins(32, &[9, 1, 6]),
        ins(32, &[10, 0, 8]),
        ins(43, &[4, 11, 0]),
        ins(43, &[5, 13, 1]),
        ins(44, &[7, 12, 11, 11, 11, 11]),
        ins(59, &[9, 20, 1]),
        ins(59, &[9, 21, 1]),
        ins(59, &[10, 22, 0]),
        ins(54, &[2, 1, 0, 3]),
        ins(248, &[30]),
        ins(61, &[6, 31, 20]),
        ins(61, &[8, 32, 22]),
        ins(99, &[32, 31, 12]),
        if barrier {
            ins(224, &[13, 13, 13])
        } else {
            vec![]
        },
        ins(253, &[]),
        ins(56, &[]),
    ] {
        w.extend(i);
    }
    w
}

const F_SUBGROUP: u16 = 4;
const SHARED_SPILL: u8 = 22;

/// A library of compute shaders of 8x8 invocations with the keys 1, 2 ...: flags, the kind of a binding (0: none), words.
fn library(shaders: &[(u16, u8, Vec<u32>)]) -> Vec<u64> {
    let n = shaders.len();
    let (entries, binds) = (128, 128 + 64 * n);
    let modules = binds + 24 * n;
    let blob = modules + 16 * n;
    let mut b = vec![0u8; blob];
    let mut words = Vec::new();
    for (k, (flags, bind, w)) in shaders.iter().enumerate() {
        let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        let e = entries + 64 * k;
        put(e, &(k as u64 + 1).to_le_bytes());
        put(e + 16, &[5, 1]); // a compute shader of one module
        put(e + 18, &flags.to_le_bytes());
        put(e + 20, &(k as u32).to_le_bytes());
        put(e + 24, &(k as u32).to_le_bytes());
        put(e + 28, &u16::from(*bind != 0).to_le_bytes());
        for (i, l) in [8u16, 8, 1].into_iter().enumerate() {
            put(e + 32 + 2 * i, &l.to_le_bytes());
        }
        put(binds + 24 * k, &[*bind, 7]);
        put(binds + 24 * k + 6, &1u16.to_le_bytes());
        let m = modules + 16 * k;
        put(m, &(words.len() as u32 * 4).to_le_bytes());
        put(m + 4, &(w.len() as u32 * 4).to_le_bytes());
        put(m + 8, &(w.len() as u32 * 4).to_le_bytes());
        words.extend_from_slice(w);
    }
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(0, &0x4B56_534Du32.to_le_bytes());
    put(4, &1u32.to_le_bytes());
    let (count, at) = (n as u32, |v: usize| v as u32);
    for (place, v) in [
        (72, count),
        (76, at(entries)),
        (80, count),
        (84, at(binds)),
        (88, count),
        (92, at(modules)),
    ] {
        put(place, &v.to_le_bytes());
    }
    put(96, &(blob as u64).to_le_bytes());
    put(104, &(words.len() as u64 * 4).to_le_bytes());
    b.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    b.resize(b.len().next_multiple_of(8), 0);
    b.chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

/// The device and the shaders of [`library`], for the process.
fn open(file: Vec<u64>, count: u64) -> Vec<&'static PnVkbPipelineShader> {
    let mut defaults = rt_gpu_hal::backend_defaults(&rt_gpu_hal::PnBackendDefaultsInput {
        backend: u8::MAX,
        driver_id: 0,
        driver_version: 0,
        adreno_740: false,
        adreno_810: false,
        adreno_735_750: false,
    });
    defaults.subgroup_pin = true;
    let defaults = Box::leak(Box::new(defaults));
    let entry = |f: *const c_void| &*Box::leak(Box::new(f.cast_mut())) as *const *mut c_void;
    // SAFETY: hosts of numbers, null pointers and the functions above, which stay; a complete library file.
    unsafe {
        let mut host = std::mem::zeroed::<PnModuleHost>();
        host.defaults = defaults;
        // (a library built for 64 lanes on a GPU of 64 and 128: subgroup operations are pinned to 64)
        (host.subgroup_size, host.subgroup_min, host.subgroup_max) = (128, 64, 128);
        (host.subgroup_stages, host.subgroup_req_stages) = (0xff, 0xff);
        pn_module_open(&host);
        maker().unwrap().library(64);
        let device = std::mem::zeroed::<PnVkbModuleDevice>();
        let (mut c, mut d) = (create_module as *mut c_void, destroy as *mut c_void);
        pn_vkb_modules_install(&device, &mut c, &mut d);
        let mut host = std::mem::zeroed::<PnVkbPipelineHost>();
        host.create_compute = entry(create_compute as *const c_void);
        host.destroy = entry(destroy as *const c_void);
        host.cache_control = true;
        pn_vkb_pipelines_open(&host);

        let file: &'static [u64] = Box::leak(file.into_boxed_slice());
        let view = Box::leak(Box::new([0u64; 12])); // a vka_shlib
        let ok = rt_pso::vka_shlib_check_abi(
            view.as_mut_ptr().cast(),
            file.as_ptr().cast(),
            file.len() * 8,
            null(),
            null(),
            null(),
            null(),
            std::ptr::null_mut(),
            0,
            c"123456789abc".as_ptr(),
            None,
        );
        assert_eq!(ok, 1);
        let view: *const c_void = view.as_ptr().cast();
        let binds = file.as_ptr().cast::<u8>().add(128 + 64 * count as usize);
        (1..=count)
            .map(|key| {
                let entry: *const u8 = rt_pso::vka_shlib_find(view.cast(), key).cast();
                assert!(!entry.is_null());
                &*Box::leak(Box::new(PnVkbPipelineShader {
                    shader: PnVkbShader {
                        key,
                        entry: entry.cast(),
                        binds: binds.add(24 * (key as usize - 1)).cast(),
                        lib: view,
                        fcomp: [0; 8],
                    },
                    modules: pn_vkb_modules_new(0),
                    atomics: AtomicU64::new(0),
                    claims: 0,
                }))
            })
            .collect()
    }
}

/// The pipeline the frame path asks for.
fn frame(cs: &'static PnVkbPipelineShader, uint_images: u64) -> u64 {
    let layout = PnVkbLayout {
        layout: 77,
        ..Default::default()
    };
    // SAFETY: a shader for the process, a layout, five masks.
    let p = unsafe {
        pn_vkb_dispatch_pipeline(cs, &layout, [uint_images, 0, 0, 0, 0].as_ptr(), true, false)
    };
    assert_ne!(p, 0);
    p
}

/// What a dispatch of that pipeline is recorded with: pipeline and workgroups.
fn recorded(p: u64, [mut x, mut y, z]: [u32; 3]) -> (u64, [u32; 3]) {
    // SAFETY: writable counts.
    let p = unsafe { pn_vkb_dispatch_merged(p, &mut x, &mut y, z) };
    (p, [x, y, z])
}

#[test]
fn a_dispatch_gets_the_merged_pipeline_and_its_own_when_there_is_none() {
    match std::env::var(CHILD).as_deref() {
        Ok("on") => on(),
        Ok(_) => off(),
        Err(_) => {
            for (value, child) in [("1", "on"), ("0", "off"), ("", "off")] {
                let out = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "--nocapture"])
                    .arg("a_dispatch_gets_the_merged_pipeline_and_its_own_when_there_is_none")
                    .envs([("DM_VK_CS_MERGE", value), (CHILD, child)])
                    .output()
                    .unwrap();
                let said = String::from_utf8_lossy(&out.stderr);
                assert!(out.status.success(), "DM_VK_CS_MERGE={value}: {said}");
                let ran = String::from_utf8_lossy(&out.stdout);
                assert!(ran.contains("1 passed"), "no test ran in the child: {ran}");
            }
        }
    }
}

fn off() {
    let shaders = open(library(&[(0, 0, shader_words(false))]), 1);
    let _threads = force_async_pending(1);
    let own = frame(shaders[0], 0);
    assert_eq!(recorded(own, [32, 32, 1]), (own, [32, 32, 1]));
    assert_eq!((take_merged(), PIPELINES.lock().unwrap().len()), (0, 1));
}

fn on() {
    let shaders = open(
        library(&[
            (0, 0, shader_words(false)),
            (F_SUBGROUP, 0, shader_words(false)),
            (0, SHARED_SPILL, shader_words(false)),
            (0, 0, shader_words(true)),
            (0, 0, shader_words(false)),
            (0, 0, shader_words(false)),
        ]),
        6,
    );
    let [plain, pinned, spills, barrier, slow, refused] = shaders[..] else {
        unreachable!()
    };
    let asked = || (TRIED.load(SeqCst), COMPILED.load(SeqCst));
    // no thread to make one: the frame path makes none either
    let own = frame(plain, 0);
    assert_eq!(made_from(own), ([8, 8, 1], 22));
    let before = asked();
    assert_eq!(recorded(own, [32, 32, 1]), (own, [32, 32, 1]));
    assert_eq!((take_merged(), asked()), (0, before));

    // from the driver's cache at once: half as many workgroups, each twice as large, in x, else in y
    let _threads = force_async_pending(1);
    let (in_x, groups) = recorded(own, [32, 31, 3]);
    assert_eq!((made_from(in_x), groups), (([16, 8, 1], 22), [16, 31, 3]));
    let (in_y, groups) = recorded(own, [31, 34, 1]);
    assert_eq!((made_from(in_y), groups), (([8, 16, 1], 22), [31, 17, 1]));
    assert_eq!(
        recorded(own, [32, 32, 1]),
        (in_x, [16, 32, 1]),
        "found again"
    );
    assert_eq!((take_merged(), take_merged()), (3, 0));
    // too few workgroups, an odd number both ways, none
    for groups in [[16, 23, 1], [31, 33, 1], [32, 0, 1]] {
        assert_eq!(recorded(own, groups), (own, groups));
    }

    // retyped images stay retyped; the pipeline asked for before it is still known, an older one is not
    let retyped = frame(plain, 1 << 3);
    assert_eq!(made_from(retyped), ([8, 8, 1], 21));
    let (merged, groups) = recorded(retyped, [32, 32, 1]);
    assert_eq!((made_from(merged), groups), (([16, 8, 1], 21), [16, 32, 1]));
    assert_eq!(recorded(own, [32, 32, 1]), (in_x, [16, 32, 1]));
    assert_eq!(recorded(retyped + 500, [32, 32, 1]).0, retyped + 500);
    frame(slow, 0);
    frame(slow, 0);
    assert_eq!(recorded(own, [32, 32, 1]), (own, [32, 32, 1]));

    // a pinned subgroup size, shared memory in a buffer by the workgroup's number, a barrier: the driver is not asked
    let _ = take_merged();
    assert_eq!(
        [plain, spills, barrier].map(PnVkbPipelineShader::pin),
        [0; 3]
    );
    assert_eq!(pinned.pin(), 64);
    for (cs, why) in [(pinned, "pinned"), (spills, "spills"), (barrier, "barrier")] {
        let own = frame(cs, 0);
        let before = asked();
        for _ in 0..2 {
            assert_eq!(recorded(own, [32, 32, 1]), (own, [32, 32, 1]), "{why}");
        }
        assert_eq!(asked(), before, "{why}");
    }
    assert_eq!(take_merged(), 0);

    // not in the driver's cache: the game's own until a background thread has made it
    let own = frame(slow, 0);
    CACHED.store(false, SeqCst);
    assert_eq!(recorded(own, [32, 32, 1]), (own, [32, 32, 1]));
    let since = Instant::now();
    let (merged, groups) = loop {
        let got = recorded(own, [32, 32, 1]);
        if got.0 != own {
            break got;
        }
        assert_eq!(got.1, [32, 32, 1]);
        assert!(since.elapsed() < Duration::from_secs(20), "never made");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!((made_from(merged), groups), (([16, 8, 1], 22), [16, 32, 1]));

    // the driver refuses it: the game's own for good, and it is not asked again
    CACHED.store(true, SeqCst);
    let own = frame(refused, 0);
    CACHED.store(false, SeqCst);
    REFUSES.store(true, SeqCst);
    let compiled = COMPILED.load(SeqCst);
    assert_eq!(recorded(own, [32, 32, 1]), (own, [32, 32, 1]));
    let since = Instant::now();
    while COMPILED.load(SeqCst) == compiled {
        assert!(since.elapsed() < Duration::from_secs(20), "never asked");
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(50));
    let before = asked();
    for _ in 0..5 {
        assert_eq!(recorded(own, [32, 32, 1]), (own, [32, 32, 1]));
    }
    assert_eq!(asked(), before);
}
