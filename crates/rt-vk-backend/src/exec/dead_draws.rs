// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Draws that change nothing (`DM_VK_DEAD_DRAWS`).
//!
//! A game tests whether an object is visible by drawing its box with every write off while the console counts the
//! samples that pass. While they are not counted here (`DM_VK_OCCLUSION=0`, before the first reset or report, or in a
//! pause of `DM_VK_OQ_AUTO`) such a box still costs a pass its state, its vertices and its depth tests, and leaves
//! nothing behind. The rule: no colour target gets a channel the pixel shader writes, neither depth nor stencil can
//! change, no stage writes memory, and neither samples nor transform feedback are being recorded. A pass that would have
//! ended at such a draw goes on; one whose stores are dead is not taken up again
//! ([`pn_vkb_targets_next`](super::same_pass::pn_vkb_targets_next)). The idea is Evenwake's (GPL-3.0,
//! `vka_deaddraw.h`).

use super::queries::pn_vkb_oq_counting;
use crate::pipeline::describe::PnVkbPipelineShader;
use crate::state::{DepthStencil, PnVkbState, Polygon};
use rt_ir::PSetRt;
use std::ffi::{c_char, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const STAGES: usize = crate::diag::PN_VKB_STAGES;
const PIXEL: usize = 1;
/// `DMSH_VK_KIND_*` and `DMSH_VK_BF_*` (`dmsh_abi_vk.h`): the log a shader stores guest memory writes in, a binding the
/// translator could not place, and the flags of one that is written.
const KIND_GMEM_LOG: u8 = 21;
const KIND_UNKNOWN: u8 = 255;
const WRITTEN: u8 = 1 | 2;
/// `NVN_FACE_FRONT_AND_BACK`.
const BOTH_FACES: u32 = 3;
/// `NVN_STENCIL_OP_KEEP`.
const KEEP: u32 = 1;
/// `cov2color_en` in `ms_st` (`nvn_obj.h`): the coverage goes into a colour target, whatever the shader writes.
const COVERAGE_TO_COLOR: usize = 6;

/// The draws that write no target, and of those the ones whose shaders may write memory; what the last line had of them.
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static LOGGED: [AtomicU64; 2] = [const { AtomicU64::new(NEVER) }; 2];
const NEVER: u64 = u64::MAX;

fn mode() -> i32 {
    static MODE: OnceLock<i32> = OnceLock::new();
    *MODE.get_or_init(rt_config::pn_rt_config_dead_draws_env)
}

/// The targets bound for a draw: a bit for each colour target, and whether there is a depth buffer.
#[derive(Clone, Copy, Debug, Default)]
struct Bound {
    color: u32,
    depth: bool,
}

impl Bound {
    fn of(targets: Option<&PSetRt>) -> Self {
        let Some(t) = targets else {
            return Self::default();
        };
        let n = usize::try_from(t.n).unwrap_or(0).min(t.color.len());
        let color = (0..n)
            .filter(|&i| t.color[i] != 0)
            .fold(0, |m, i| m | 1 << i);
        Self {
            color,
            depth: t.depth != 0,
        }
    }
}

/// Whether the draw can change a bound target; `outputs`: the colour targets its pixel shader writes, a bit each.
fn writes_targets(state: &PnVkbState, outputs: u32, bound: Bound) -> bool {
    if state.rast_discard != 0 {
        return false;
    }
    if state.ms[COVERAGE_TO_COLOR] != 0 && bound.color != 0 {
        return true;
    }
    let color = bound.color & outputs;
    if (0..8).any(|i| color >> i & 1 != 0 && state.chmask >> (4 * i) & 0xf != 0) {
        return true;
    }
    let ds = DepthStencil(state.ds);
    let stencil = || {
        let faces = ds.stencil_ops();
        (0..2).any(|f| state.st_wmask[f] != 0 && faces[f].iter().any(|&op| op != KEEP))
    };
    bound.depth && ((ds.depth_test() && ds.depth_write()) || (ds.stencil_test() && stencil()))
}

/// Whether a stage may write memory, by the bindings its library entry names.
fn writes_memory(shaders: &[Option<&PnVkbPipelineShader>; STAGES], discard: bool) -> bool {
    shaders.iter().enumerate().any(|(stage, shader)| {
        let Some(shader) = shader.filter(|_| !(stage == PIXEL && discard)) else {
            return false;
        };
        if shader.shader.entry.is_null() || shader.claims > 0 {
            return true;
        }
        shader
            .binds()
            .iter()
            .any(|b| b.flags & WRITTEN != 0 || matches!(b.kind, KIND_GMEM_LOG | KIND_UNKNOWN))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    None,
    /// No target, but a shader may write memory.
    Memory,
    Some,
}

fn effect(
    state: &PnVkbState,
    shaders: &[Option<&PnVkbPipelineShader>; STAGES],
    bound: Bound,
) -> Effect {
    let outputs = match shaders[PIXEL] {
        Some(pixel) if pixel.shader.entry.is_null() => return Effect::Some,
        Some(pixel) => pixel.entry().fout_mask.into(),
        None => 0,
    };
    if state.tf_on != 0 || writes_targets(state, outputs, bound) {
        Effect::Some
    } else if writes_memory(shaders, state.rast_discard != 0) {
        Effect::Memory
    } else {
        Effect::None
    }
}

/// Both faces are culled. (Without the rasterizer there are none.)
fn culled(state: &PnVkbState) -> bool {
    state.rast_discard == 0 && Polygon(state.poly).cull() == BOTH_FACES
}

/// Whether a draw is not to be recorded: both faces are culled, or (`plain`: neither a mesh draw nor its compute form)
/// it changes nothing and `DM_VK_DEAD_DRAWS` is on.
///
/// # Safety
/// `state` is the replay's draw state, `shaders` its `VKA_NSTAGE` shaders, null where a stage has none, and `targets` its
/// `p_set_rt`, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_idle(
    state: *const PnVkbState,
    shaders: *const *const PnVkbPipelineShader,
    targets: *const c_void,
    plain: bool,
) -> bool {
    // SAFETY: as documented; a shader lives as long as the process.
    let (state, shaders, targets) = unsafe {
        let all = std::slice::from_raw_parts(shaders, STAGES);
        let shaders: [_; STAGES] = std::array::from_fn(|i| all[i].as_ref());
        (&*state, shaders, targets.cast::<PSetRt>().as_ref())
    };
    if culled(state) {
        return true;
    }
    if !plain || mode() == 0 || pn_vkb_oq_counting() {
        return false;
    }
    let effect = effect(state, &shaders, Bound::of(targets));
    if effect != Effect::Some {
        COUNTS[0].fetch_add(1, Relaxed);
        COUNTS[1].fetch_add((effect == Effect::Memory).into(), Relaxed);
    }
    effect == Effect::None && mode() == 1
}

/// Why [`pn_vkb_draw_idle`] left this draw out, for `DM_VK_RT_LOG`.
///
/// # Safety
/// `state` is the replay's draw state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_idle_why(state: *const PnVkbState) -> *const c_char {
    // SAFETY: as documented.
    let why = if culled(unsafe { &*state }) {
        c"not drawn: both faces culled"
    } else {
        c"not drawn: it changes nothing (DM_VK_DEAD_DRAWS)"
    };
    why.as_ptr()
}

/// The draws since the last line that change nothing, for the pace log; None while the switch is off, and the first time,
/// as the draws until then are not of its `frames`.
#[cfg_attr(not(any(target_os = "android", feature = "c-host")), allow(dead_code))]
pub(crate) fn line(frames: f64) -> Option<String> {
    if mode() == 0 {
        return None;
    }
    let [all, memory] = std::array::from_fn(|i| {
        let now = COUNTS[i].load(Relaxed);
        let last = LOGGED[i].swap(now, Relaxed);
        (last != NEVER).then(|| now.saturating_sub(last) as f64)
    });
    Some(words(all? / frames, memory? / frames, mode() == 1))
}

#[cfg_attr(not(any(target_os = "android", feature = "c-host")), allow(dead_code))]
fn words(all: f64, memory: f64, left_out: bool) -> String {
    let dead = (all - memory).max(0.0);
    let done = if left_out { "left out" } else { "drawn" };
    format!(
        "draws a frame that write no target while no samples are counted: {all:.1}; {dead:.1} of them change nothing and are {done} (DM_VK_DEAD_DRAWS), {memory:.1} have a shader that may write memory and are drawn"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::PnVkbShader;
    use rt_pso::module::library::{Bind, Entry};
    use std::ptr::null;
    use std::sync::atomic::AtomicU64;

    const VERTEX: usize = 0;
    const ALWAYS: u64 = 8;

    /// The state of a box drawn for a visibility test: depth tested, everything that writes off.
    fn test_box() -> Box<PnVkbState> {
        let mut d = PnVkbState::fresh();
        d.chmask = 0;
        d.ds = 1 | ALWAYS << 7 | ALWAYS << 11;
        d
    }

    fn shader(stage: usize, outputs: u8, binds: &'static [Bind]) -> PnVkbPipelineShader {
        let entry = Box::leak(Box::new(Entry {
            stage: stage as u8,
            fout_mask: outputs,
            bind_count: binds.len() as u16,
            ..Default::default()
        }));
        PnVkbPipelineShader {
            shader: PnVkbShader {
                key: 1,
                entry: std::ptr::from_ref(entry).cast(),
                binds: binds.as_ptr().cast(),
                lib: null(),
                fcomp: [0xf; 8],
            },
            modules: null(),
            atomics: AtomicU64::new(0),
            claims: 0,
        }
    }

    fn bind(kind: u8, flags: u8) -> &'static [Bind] {
        Box::leak(Box::new([Bind {
            kind,
            flags,
            ..Default::default()
        }]))
    }

    const ALL: Bound = Bound {
        color: 0xff,
        depth: true,
    };

    fn dead(
        state: &PnVkbState,
        vertex: &PnVkbPipelineShader,
        pixel: Option<&PnVkbPipelineShader>,
    ) -> bool {
        let mut all = [None; STAGES];
        all[VERTEX] = Some(vertex);
        all[PIXEL] = pixel;
        effect(state, &all, ALL) == Effect::None
    }

    #[test]
    fn a_test_box_changes_nothing_with_or_without_a_pixel_shader() {
        let (v, p) = (shader(VERTEX, 0, &[]), shader(PIXEL, 1, &[]));
        let d = test_box();
        assert!(dead(&d, &v, None));
        assert!(dead(&d, &v, Some(&p)));
    }

    #[test]
    fn a_channel_counts_only_where_the_shader_writes_it_and_a_target_is_bound() {
        let v = shader(VERTEX, 0, &[]);
        let (none, second) = (shader(PIXEL, 0, &[]), shader(PIXEL, 2, &[]));
        let mut d = test_box();
        d.chmask = !0;
        assert!(dead(&d, &v, Some(&none)), "no output");
        assert!(dead(&d, &v, None), "no pixel shader");
        assert!(!dead(&d, &v, Some(&second)));
        d.chmask = 0xf;
        assert!(dead(&d, &v, Some(&second)), "target 1 is masked");
        d.chmask = 0x80;
        assert!(!dead(&d, &v, Some(&second)), "its alpha alone");
        let only_first = Bound {
            color: 1,
            depth: false,
        };
        assert!(!writes_targets(&d, 2, only_first));
        d.ms[COVERAGE_TO_COLOR] = 1;
        assert!(writes_targets(&d, 0, only_first), "coverage to colour");
    }

    #[test]
    fn depth_and_stencil_count_when_they_can_change() {
        let v = shader(VERTEX, 0, &[]);
        let mut d = test_box();
        let no_depth = Bound {
            depth: false,
            ..ALL
        };
        d.ds |= 2;
        assert!(!dead(&d, &v, None), "depth");
        assert!(!writes_targets(&d, 0, no_depth));
        d.ds &= !1;
        assert!(dead(&d, &v, None), "no test, no write");
        let keep = [15, 19, 23, 27, 31, 35]
            .iter()
            .fold(0x40, |m, at| m | 1u64 << at);
        d.ds = 1 | keep;
        assert!(dead(&d, &v, None), "every operation keeps");
        for (at, face) in [(15, 0), (19, 0), (23, 0), (27, 1), (31, 1), (35, 1)] {
            d.ds = 1 | (keep & !(0xf << at)) | 3 << at;
            d.st_wmask = [0xff; 2];
            assert!(!dead(&d, &v, None), "operation at {at}");
            d.st_wmask[face] = 0;
            assert!(dead(&d, &v, None), "masked, operation at {at}");
        }
        d.st_wmask = [0xff; 2];
        d.ds &= !0x40;
        assert!(dead(&d, &v, None), "no stencil test");
    }

    #[test]
    fn a_shader_that_may_write_memory_keeps_its_draw() {
        let d = test_box();
        let plain = shader(VERTEX, 0, bind(5, 0));
        assert!(dead(&d, &plain, None));
        for binds in [
            bind(5, 1),
            bind(10, 2),
            bind(KIND_GMEM_LOG, 0),
            bind(KIND_UNKNOWN, 0),
        ] {
            assert!(!dead(&d, &shader(VERTEX, 0, binds), None), "{binds:?}");
            assert!(
                !dead(&d, &plain, Some(&shader(PIXEL, 0, binds))),
                "{binds:?}"
            );
        }
        let mut claims = shader(VERTEX, 0, &[]);
        claims.claims = 1;
        assert!(!dead(&d, &claims, None));
        let mut unknown = shader(VERTEX, 0, &[]);
        unknown.shader.entry = null();
        assert!(!dead(&d, &unknown, None));
        assert!(!dead(&d, &plain, Some(&unknown)));
    }

    #[test]
    fn without_the_rasterizer_only_memory_and_feedback_count() {
        let mut d = PnVkbState::fresh();
        d.rast_discard = 1;
        let (v, writes) = (shader(VERTEX, 0, &[]), shader(PIXEL, 1, bind(5, 1)));
        assert!(dead(&d, &v, Some(&writes)), "its pixel shader does not run");
        assert!(!dead(&d, &writes, None));
        d.tf_on = 1;
        assert!(!dead(&d, &v, None));
    }

    #[test]
    fn the_bound_targets_are_those_of_the_record() {
        // SAFETY: integers, for which zeros are a value.
        let mut t: PSetRt = unsafe { std::mem::zeroed() };
        assert_eq!(Bound::of(None).color, 0);
        t.color = [1, 0, 3, 4, 0, 0, 0, 0];
        t.n = 3;
        let b = Bound::of(Some(&t));
        assert_eq!((b.color, b.depth), (0b101, false));
        t.n = -1;
        t.depth = 9;
        let b = Bound::of(Some(&t));
        assert_eq!((b.color, b.depth), (0, true));
        t.n = 99;
        assert_eq!(Bound::of(Some(&t)).color, 0b1101);
    }

    #[test]
    fn both_faces_culled_is_idle_and_a_test_box_is_drawn_with_the_switch_off() {
        let mut d = test_box();
        let none = [null(); STAGES];
        // SAFETY: a state, as many shaders as there are stages, and no targets.
        let idle = |d: &PnVkbState| unsafe { pn_vkb_draw_idle(d, none.as_ptr(), null(), true) };
        // SAFETY: a state; the words are constant.
        let why = |d: &PnVkbState| unsafe { std::ffi::CStr::from_ptr(pn_vkb_draw_idle_why(d)) };
        assert!(!idle(&d), "DM_VK_DEAD_DRAWS is off by default");
        assert_eq!(why(&d), c"not drawn: it changes nothing (DM_VK_DEAD_DRAWS)");
        d.poly |= BOTH_FACES;
        assert!(idle(&d));
        assert_eq!(why(&d), c"not drawn: both faces culled");
        d.rast_discard = 1;
        assert!(!idle(&d), "nothing is culled without the rasterizer");
    }

    #[test]
    fn the_line_has_both_kinds_apart() {
        assert_eq!(
            words(12.34, 2.0, true),
            "draws a frame that write no target while no samples are counted: 12.3; 10.3 of them change nothing and are left out (DM_VK_DEAD_DRAWS), 2.0 have a shader that may write memory and are drawn"
        );
        assert!(words(0.0, 0.0, false).contains("are drawn (DM_VK_DEAD_DRAWS)"));
        let mut all = [None; STAGES];
        let writes = shader(VERTEX, 0, bind(5, 1));
        all[VERTEX] = Some(&writes);
        assert_eq!(effect(&test_box(), &all, ALL), Effect::Memory);
    }
}
