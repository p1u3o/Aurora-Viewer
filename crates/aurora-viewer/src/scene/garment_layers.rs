// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer, Firestorm and Alchemy sources (indra/):
//   [Firestorm] newview/llappearancemgr.cpp, newview/llvoavatar.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Which of two worn rigged garments is the outer one, and the shell that
//! hides the inner garment where it pokes through it.
//!
//! The Second Life viewer and Firestorm/Alchemy have no garment layer for
//! mesh attachments: the clothing order of the Current Outfit Folder
//! (`@<type * 100 + index>` in the link descriptions, in
//! `LLAppearanceMgr::getWearableOrderingDescUpdates`,
//! indra/newview/llappearancemgr.cpp) covers classic clothing assets
//! only, mesh attachments are objects, and the rigged draw order
//! (`LLVOAvatar::idleUpdateMisc`'s `draw_order`) only sequences blended
//! faces. An opaque shirt poking through a jacket therefore wins by
//! depth alone there.
//!
//! Aurora phase 1 detects the order itself, once per pair of mesh
//! assets, from the bind pose: for each skeleton joint both garments
//! follow, the median distance of their vertices from the joint's bone
//! axis in the pose the meshes were uploaded in (the pose the
//! shader's skinning starts from). The garment sitting farther out over
//! the shared joints is the outer one. Pairs too close to call are
//! left alone (a wrong hide is worse than a poke), except a close-fit
//! pair whose mean separation over a large shared region is
//! unambiguous (`compare_detail`'s close-fit call). The
//! A "garment" here is a whole linkset: its prims are rigged together
//! and are never judged against each other, only against other
//! linksets on the same skeleton, once, when the worn set changes; the
//! summaries behind the verdict are cached per mesh asset for the
//! session and nothing is sent to the grid. The scene pushes the
//! *inner* garment's depth back by one shell per garment over it
//! (`DrawRecord::set_garment_shell`, scene/mod.rs) — the setting's
//! millimetres per layer, so adjacent layers sit one shell apart —
//! so its fragments fail the depth test where they poke through the
//! outer one. (A flat push collapsed adjacent separations to zero
//! in a three-garment stack; the flat A/B of 2026-12-12 kept the
//! joggers poke, whose meshes were never summarized at all — see
//! `summarize`.) The push is uniform over
//! the garment: per-region variants were tried during human
//! validation and reverted (different meshes rig the same body spot
//! with different joint blends, so per-vertex classification
//! disagreed between stacked garments and flipped their order). The
//! outer garment, and every non-rigged object, keep their true
//! depth: nothing of theirs is cut.

use super::anim::Rig;
use aurora_assets::{MeshFace, SkinInfo};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// A rigged mesh in its bind pose: per skeleton joint, the median
/// distance (m) of the vertices it drives from that joint's bone
/// axis, and how many vertices they were. Built once on the geometry
/// worker when a level of the mesh is built (`summarize`,
/// scene/meshes.rs); `None` verdicts need no storage compactness beyond
/// this: at most one entry per joint of the skeleton.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GarmentStats {
    /// (skeleton joint, median distance m, vertices counted), by joint.
    pub joints: Vec<(u8, f32, u32)>,
    /// Per joint, the median radial distance (m) and count in each of
    /// the 8 angle sectors around the joint's bone axis (sector 0
    /// from +e1 toward +e2, `axis_frame`), by joint. The vertex
    /// shader's radial garment test compares a posed vertex against
    /// the outer garment's radius in its own sector: a body is
    /// elliptical, so one median per joint would miss front pokes
    /// (smallest radius) and over-push at the sides. A sector with
    /// no trusted count carries no radius (uniform fallback there).
    pub sectors: Vec<(u8, [(f32, u32); SECTORS])>,
}

/// Angle sectors around a bone axis for `GarmentStats::sectors` and
/// the radii buffer (object.wgsl uses the same count).
pub const SECTORS: usize = 8;
/// Vertices of one (joint, sector) before its median is trusted.
const MIN_PER_SECTOR: u32 = 8;

/// The bind-space frame of joint `j`'s bone axis: direction toward
/// the parent's rest position and two perpendiculars (e1 from the
/// axis and a reference axis, e2 completing the right-handed triad).
/// The vertex shader rebuilds the same frame from the direction
/// packed in the skin bind and rotates it by the joint's palette
/// matrix, so sector indices agree between the summary and the GPU.
pub(crate) fn axis_frame(dir: Vec3) -> (Vec3, Vec3, Vec3) {
    let reference = if dir.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let e1 = reference.cross(dir).normalize();
    let e2 = dir.cross(e1);
    (e1, e2, dir)
}

/// Vertices of one joint before its median is trusted.
const MIN_PER_JOINT: u32 = 8;
/// Shared joints (both garments present) before a pair can be
/// called. One is enough with the vertex and distance thresholds
/// below: trousers and shoes overlap only at the ankle.
const MIN_SHARED_JOINTS: usize = 1;
/// Shared vertices (the smaller count per joint, summed) before a call.
const MIN_SHARED_VERTS: u32 = 200;
/// The outer garment must sit at least this much farther out (m,
/// count-weighted mean over the shared joints) to be called outer.
const MIN_DIFF_M: f32 = 0.002;
/// And at most this much: a larger mean difference is not two
/// garments on one body (see `compare_detail`).
const MAX_DIFF_M: f32 = 0.5;
/// And the shared joints must mostly agree: this share of the weight
/// (the smaller count per joint) on the winning side.
const MIN_AGREE: f32 = 0.70;
/// A close-fit pair (tight trousers over a fuller leg) disagrees by
/// joint — each garment sits outside the other somewhere — so its
/// agreement share stays under `MIN_AGREE` while the mean separation
/// over a large shared region is unambiguous. Such a pair is called
/// by its mean when all of these hold (grid validation 2026-12-12:
/// the body poked through joggers at every patch while its pair with
/// them sat at ~59% agreement over 8 joints and 1311 shared verts,
/// mean +24 mm for the joggers): the mean separation at least this
/// large, the winning side at least this share of the weight, and at
/// least this many shared joints and vertices. The trinket guard
/// below still applies.
const CLOSE_FIT_MIN_DIFF_M: f32 = 0.015;
const CLOSE_FIT_MIN_AGREE: f32 = 0.55;
const CLOSE_FIT_MIN_JOINTS: usize = 4;
const CLOSE_FIT_MIN_VERTS: u32 = 1000;
/// A pair is refused as a trinket over a big garment when the
/// shared vertices are under this share of the inner garment's
/// counted vertices *and* the outer garment is under this share of
/// the inner one's size (see `compare_detail`).
const MIN_COVERAGE: f32 = 0.05;

/// Radial distance from `p` to the bone axis line through `a` and `b`
/// (not the clamped segment: a garment longer than another must not
/// measure "farther out" merely for extending past the segment's ends,
/// which would judge a shorter shirt inner to the body under it).
fn axis_distance(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 <= 1e-12 {
        return p.distance(a);
    }
    (p - a).cross(ab).length() / len2.sqrt()
}

/// Bind-pose direction of skeleton joint `j`'s bone axis (rest
/// position toward its parent's), packed into the mesh's skin binds
/// (`joint.yzw` as float bits, scene/skin_binds.rs) for the vertex
/// shader's radial garment test. Zero for the root and unknown
/// joints (the test then falls back to the uniform shell).
pub(crate) fn axis_dir(rig: &Rig, j: usize) -> [f32; 3] {
    let rest = |j: usize| rig.default_world_inv.get(j).map(|m| m.inverse().w_axis.truncate());
    let (Some(a), Some(parent)) = (rest(j), rig.parent.get(j).copied().flatten()) else {
        return [0.0; 3];
    };
    let Some(b) = rest(parent) else {
        return [0.0; 3];
    };
    let d = b - a;
    let len = d.length();
    if len <= 1e-9 { [0.0; 3] } else { (d / len).to_array() }
}

/// Rest position of skeleton joint `j` (its default world matrix's
/// translation), computed once per joint into `cache`.
fn rest_pos(rig: &Rig, cache: &mut [Option<Vec3>], j: usize) -> Option<Vec3> {
    let slot = cache.get_mut(j)?;
    if slot.is_none() {
        *slot = rig.default_world_inv.get(j).map(|m| m.inverse().w_axis.truncate());
    }
    *slot
}

/// The bind-pose summary of one rigged mesh: every vertex goes to the
/// joint of its largest skin weight (through the mesh's joint names,
/// as the GPU skin bindings resolve them, `Rig::skin_bind`), at its
/// radial distance from that joint's bone axis after the mesh's bind
/// shape — the space `mesh_to_faces` uploads. `None` without a skin,
/// without weights, or without a joint worth counting.
pub fn summarize(faces: &[MeshFace], skin: &SkinInfo, rig: &Rig) -> Option<GarmentStats> {
    // No inverse binds is not a bail: such meshes skin by joint
    // name with the same identity fallback the GPU bindings use
    // (`Rig::skin_bind`), and the axis and rest positions here come
    // from the rig, not the inverse binds. Bailing left those
    // garments (some trousers) forever unjudged at steps 0, poking
    // through at every shell setting (grid validation 2026-12-12).
    if skin.joint_names.is_empty() {
        return None;
    }
    let mapped: Vec<usize> = skin
        .joint_names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let ib = skin.inverse_bind.get(i).copied().unwrap_or(Mat4::IDENTITY);
            rig.skin_bind(name, ib).0
        })
        .collect();
    let mut rest: Vec<Option<Vec3>> = vec![None; rig.len()];
    let mut by_joint: Vec<Vec<f32>> = vec![Vec::new(); rig.len()];
    let mut by_sector: Vec<[Vec<f32>; SECTORS]> = (0..rig.len()).map(|_| Default::default()).collect();
    for f in faces.iter().filter(|f| !f.is_empty()) {
        if f.joints.len() != f.positions.len() || f.weights.len() != f.positions.len() {
            continue;
        }
        for (i, p) in f.positions.iter().enumerate() {
            let (joints, weights) = (&f.joints[i], &f.weights[i]);
            let Some((dom, &w)) = weights.iter().enumerate().max_by(|&(_, a), &(_, b)| a.total_cmp(b)) else {
                continue;
            };
            if w.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                continue;
            }
            let Some(&skel) = mapped.get(joints[dom] as usize) else {
                continue;
            };
            let p = skin.bind_shape.transform_point3(Vec3::from_array(*p));
            if !p.is_finite() {
                continue;
            }
            let Some(a) = rest_pos(rig, &mut rest, skel) else {
                continue;
            };
            let b = rig
                .parent
                .get(skel)
                .copied()
                .flatten()
                .and_then(|parent| rest_pos(rig, &mut rest, parent))
                .unwrap_or(a);
            by_joint[skel].push(axis_distance(p, a, b));
            // the vertex's angle sector around the axis (only with a
            // real axis: the root joint's degenerate one has none)
            let ab = b - a;
            let len = ab.length();
            if len > 1e-9 {
                let (e1, e2, _) = axis_frame(ab / len);
                let rel = p - a;
                let ang = rel.dot(e2).atan2(rel.dot(e1));
                let sector = (((ang + std::f32::consts::PI) / (2.0 * std::f32::consts::PI)) * SECTORS as f32).floor() as usize % SECTORS;
                by_sector[skel][sector].push(axis_distance(p, a, b));
            }
        }
    }
    let mut joints = Vec::new();
    let mut sectors = Vec::new();
    for (j, distances) in by_joint.iter_mut().enumerate() {
        if distances.len() < MIN_PER_JOINT as usize || j > u8::MAX as usize {
            continue;
        }
        distances.sort_by(|a, b| a.total_cmp(b));
        joints.push((j as u8, distances[distances.len() / 2], distances.len() as u32));
        let mut entry = [(0.0f32, 0u32); SECTORS];
        for (s, sector_distances) in by_sector[j].iter_mut().enumerate() {
            if sector_distances.len() >= MIN_PER_SECTOR as usize {
                sector_distances.sort_by(|a, b| a.total_cmp(b));
                entry[s] = (sector_distances[sector_distances.len() / 2], sector_distances.len() as u32);
            }
        }
        if entry.iter().any(|&(_, count)| count > 0) {
            sectors.push((j as u8, entry));
        }
    }
    (!joints.is_empty()).then_some(GarmentStats { joints, sectors })
}

/// Which of a pair of garments is outer, by their bind-pose summaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairOrder {
    /// The first garment sits farther out over the shared joints.
    FirstOuter,
    /// The second does.
    SecondOuter,
    /// Too close, too little shared, or the regions disagree: no hide.
    None,
}

/// Which rig joints are on the hand chain — elbow, wrist, hand and
/// fingers (`hand_chain_joints`): pairs decided mostly over those
/// joints are never called (below), because fingers and palms lie
/// within millimetres of each other and of wrist wraps along most
/// view rays, so any depth push-back there would erase fingers that
/// merely overlap a wrap on screen (the wrap's own skin-weighted
/// roots reach the elbow joint, so the whole chain is guarded, not
/// just the fingers).
pub fn hand_chain_joints(rig: &Rig) -> Vec<bool> {
    let mut hand = vec![false; rig.len()];
    for (name, &joint) in &rig.names {
        if ["Elbow", "Forearm", "Hand", "Wrist", "Index", "Middle", "Ring", "Pinky", "Thumb"]
            .iter()
            .any(|part| name.contains(part))
        {
            hand[joint] = true;
        }
    }
    hand
}

/// The record mask a shelled garment's vertices are pushed by in the
/// vertex shader (object.wgsl `garment_region`, by dominant joint):
/// push everywhere except on the hand chain, for every garment — a
/// pair can be decided over the forearm while fingers merely overlap
/// a wrap (bandages, rings) on screen, and pushing hand verts back
/// by the shell erases fingers behind the wrap or retreats the
/// wrap's own finger part behind the finger (grid validation,
/// 2026-12-12: a bandage judged inner over the forearm showed the
/// finger through its missing front wraps). Fingers are thin; no
/// shell depth is safe there. The mask errs towards pushing
/// everywhere else: every non-hand bit stays set.
pub fn shell_mask(hand: &[bool]) -> [u32; 8] {
    let mut mask = [u32::MAX; 8];
    for (joint, &is_hand) in hand.iter().enumerate().take(256) {
        if is_hand {
            mask[joint >> 5] &= !(1u32 << (joint & 31));
        }
    }
    mask
}

/// The figures behind a verdict, for the log: the count-weighted mean
/// distance difference (m, first minus second), the agreeing share of
/// the shared weight, and the shared joints and vertices behind them.
pub type VerdictDetail = (PairOrder, f32, f32, usize, u32);

/// Compare two summaries over their shared joints (both sorted by
/// joint): count-weighted mean distance difference and agreement.
/// `hand`: `hand_chain_joints` of the rig, or empty to skip the hand
/// guard (tests over synthetic joints). `a_bom`/`b_bom`: the garment
/// is the wearer's own skin — a linkset whose faces mostly show a
/// bake (their mesh body). BOM is the bottom of every stack: two BOM
/// bodies are one skin and never shelled against each other, and
/// against a garment the BOM side is inner wherever the measurement
/// cannot call the pair confidently (a confident measurement stands:
/// a garment modelled inside the skin surface stays hidden under it).
pub fn compare_detail(a: &GarmentStats, b: &GarmentStats, hand: &[bool], a_bom: bool, b_bom: bool) -> VerdictDetail {
    let (mut ia, mut ib) = (0, 0);
    let (mut shared, mut shared_verts) = (0usize, 0u32);
    let (mut diff_sum, mut weight_sum) = (0f32, 0f32);
    let (mut pos_weight, mut neg_weight) = (0f32, 0f32);
    let mut hand_weight = 0f32;
    while ia < a.joints.len() && ib < b.joints.len() {
        let (ja, ma, ca) = a.joints[ia];
        let (jb, mb, cb) = b.joints[ib];
        match ja.cmp(&jb) {
            std::cmp::Ordering::Less => ia += 1,
            std::cmp::Ordering::Greater => ib += 1,
            std::cmp::Ordering::Equal => {
                let w = ca.min(cb) as f32;
                let diff = ma - mb;
                shared += 1;
                shared_verts += ca.min(cb);
                diff_sum += diff * w;
                weight_sum += w;
                if diff > 0.0 {
                    pos_weight += w;
                } else if diff < 0.0 {
                    neg_weight += w;
                }
                if hand.get(ja as usize).copied().unwrap_or(false) {
                    hand_weight += w;
                }
                ia += 1;
                ib += 1;
            }
        }
    }
    let mean = if weight_sum > 0.0 { diff_sum / weight_sum } else { 0.0 };
    let agree = if weight_sum > 0.0 {
        pos_weight.max(neg_weight) / weight_sum
    } else {
        0.0
    };
    let none = (PairOrder::None, mean, agree, shared, shared_verts);
    if shared < MIN_SHARED_JOINTS || shared_verts < MIN_SHARED_VERTS || weight_sum <= 0.0 {
        return none;
    }
    // one garment beside its own duplicate (object-cache prims
    // beside the live prims, the same mesh assets): identical
    // summaries are one garment, never a pair — judging the copies
    // against each other (a partial prim set on one side while it
    // streams in) built cycle edges that inflated every depth in
    // the stack, and the BOM pin must not shell a garment against
    // itself either (grid validation 2026-12-12: steps 76)
    if a.joints == b.joints {
        return none;
    }
    // mostly hands: fingers and palms sit within millimetres of wraps
    // and each other along most rays; never call such a pair
    if !hand.is_empty() && hand_weight / weight_sum > 0.5 {
        return none;
    }
    if a_bom && b_bom {
        // two bodies of one skin (torso against legs at the hip):
        // never shell one against the other
        return none;
    }
    // the direction the pair takes: the measurement where it calls
    // confidently, else the BOM pin (the skin is inner), else a
    // close-fit pair's mean (above), else none
    let undecided = mean.abs() < MIN_DIFF_M || agree < MIN_AGREE || mean.signum() != (pos_weight - neg_weight).signum();
    // close-fit evidence: a clear mean separation over a large
    // shared region whose majority weight agrees with the mean's
    // direction (the signum half of `undecided` — a mean flipped by
    // a few far joints against the majority weight never calls)
    let close_fit = mean.abs() >= CLOSE_FIT_MIN_DIFF_M
        && agree >= CLOSE_FIT_MIN_AGREE
        && mean.signum() == (pos_weight - neg_weight).signum()
        && shared >= CLOSE_FIT_MIN_JOINTS
        && shared_verts >= CLOSE_FIT_MIN_VERTS;
    let outer_is_a = if undecided {
        if a_bom != b_bom {
            // the BOM pin stands over the close-fit mean: the skin
            // is the bottom of every stack it belongs to
            !a_bom
        } else if close_fit {
            mean > 0.0
        } else {
            return none;
        }
    } else {
        mean > 0.0
    };
    // Distances are from a bone axis to skin nearby: a mean
    // difference of half a metre is not two garments on a body at
    // all (a rigged prop whose bind pose sits far from the skeleton),
    // and shelling by it would only bite.
    if mean.abs() > MAX_DIFF_M {
        return none;
    }
    // A trinket over a few percent of a body must not shell the
    // body's skin there (what sinks into the skin from outside would
    // show through it instead of being clipped by it): refuse when
    // the overlap is a small share of the inner garment *and* the
    // outer garment itself is small beside the inner one. A small
    // garment under a big one (shoes under trousers, whose overlap
    // is just the ankle) keeps its call.
    let total = |g: &GarmentStats| g.joints.iter().map(|&(_, _, c)| c).sum::<u32>() as f32;
    let (outer_total, inner_total) = if outer_is_a { (total(a), total(b)) } else { (total(b), total(a)) };
    if inner_total > 0.0 && (shared_verts as f32) < MIN_COVERAGE * inner_total && outer_total < MIN_COVERAGE * inner_total {
        return none;
    }
    let order = if outer_is_a {
        PairOrder::FirstOuter
    } else {
        PairOrder::SecondOuter
    };
    (order, mean, agree, shared, shared_verts)
}

/// The summary of a whole garment: its prims' summaries combined per
/// joint (the count-weighted average of their medians, counts summed;
/// an approximation of the median of the union, exact enough for the
/// millimetre thresholds of `compare`). A garment is a linkset: its
/// prims are rigged together and are never judged against each other,
/// only against other garments on the same skeleton.
pub fn combined(summaries: &[&GarmentStats]) -> Option<GarmentStats> {
    let mut by_joint: HashMap<u8, (f32, u32)> = HashMap::new();
    let mut by_sector: HashMap<u8, [(f32, u32); SECTORS]> = HashMap::new();
    for summary in summaries {
        // a stray prim summary (its bind shape sits far from the
        // skeleton: count-weighted mean median past MAX_RADIUS_M)
        // must not pull the garment's medians outward — the averaging
        // below would judge the garment outer over clothes it sits
        // under (grid validation, 2026-12-12)
        let (mut wsum, mut wtot) = (0.0f32, 0u32);
        for &(_, median, count) in &summary.joints {
            wsum += median * count as f32;
            wtot += count;
        }
        if wtot == 0 || wsum / wtot as f32 > MAX_RADIUS_M {
            continue;
        }
        for &(joint, median, count) in &summary.joints {
            let entry = by_joint.entry(joint).or_default();
            entry.0 += median * count as f32;
            entry.1 += count;
        }
        for &(joint, secs) in &summary.sectors {
            let entry = by_sector.entry(joint).or_default();
            for (s, &(median, count)) in secs.iter().enumerate() {
                entry[s].0 += median * count as f32;
                entry[s].1 += count;
            }
        }
    }
    let mut joints: Vec<(u8, f32, u32)> = by_joint
        .into_iter()
        .filter(|&(_, (_, count))| count >= MIN_PER_JOINT)
        .map(|(joint, (weighted, count))| (joint, weighted / count as f32, count))
        .collect();
    joints.sort_by_key(|&(joint, _, _)| joint);
    let mut sectors: Vec<(u8, [(f32, u32); SECTORS])> = by_sector
        .into_iter()
        .map(|(joint, secs)| {
            let averaged = secs.map(|(weighted, count)| {
                if count >= MIN_PER_SECTOR {
                    (weighted / count as f32, count)
                } else {
                    (0.0, 0)
                }
            });
            (joint, averaged)
        })
        .filter(|&(_, secs)| secs.iter().any(|&(_, count)| count > 0))
        .collect();
    sectors.sort_by_key(|&(joint, _)| joint);
    (!joints.is_empty()).then_some(GarmentStats { joints, sectors })
}

/// The farthest a garment surface can credibly sit from a bone axis
/// (a flared skirt or dress at the pelvis is the extreme): beyond
/// this a sector median is a stray prim whose bind shape sits far
/// from the skeleton, and folding it in would cancel the inner
/// garment's push over metres of phantom surface (grid validation,
/// 2026-12-12: radii to 8.5 m, skin through the tank). Such sectors
/// carry no radius; the shader falls back to the uniform push there.
const MAX_RADIUS_M: f32 = 0.75;

/// Fold one outer garment's surface into an inner garment's radii
/// slot (`radii[joint * SECTORS + sector]`): per joint both garments
/// share, the outer's median radius in each sector (`sectors`),
/// keeping the nearest surface where several garments sit directly
/// over the inner one (the caller folds only immediate outers: an
/// outer with another outer between it and the inner garment must
/// not lend its larger surface, or vertices below its hem would
/// test inside it and show through the nearer garment — grid
/// validation, 2026-12-11). The vertex shader pushes a vertex back
/// only while its posed radial distance exceeds its slot's radius
/// at a joint it is weighted to and that joint's sector
/// (object.wgsl `garment_region`).
pub fn outer_radii(inner: &GarmentStats, outer: &GarmentStats, radii: &mut [f32; 256 * SECTORS]) {
    for &(joint, secs) in &outer.sectors {
        if !inner.joints.iter().any(|&(j, _, _)| j == joint) {
            continue;
        }
        for (s, &(median, count)) in secs.iter().enumerate() {
            if count > 0 && median <= MAX_RADIUS_M {
                let idx = joint as usize * SECTORS + s;
                radii[idx] = if radii[idx] <= 0.0 { median } else { radii[idx].min(median) };
            }
        }
    }
}

/// The user's choice (Preferences › Graphics, set from the app each
/// frame like `blend_order::set_user`): on or off, and the shell per
/// layer in millimetres. `AURORA_GARMENT_OCCLUSION=0|1` and
/// `AURORA_GARMENT_SHELL_MM` override it for tests and demos, for that
/// launch only.
static ENABLED: AtomicBool = AtomicBool::new(false);
static SHELL_MM: AtomicU32 = AtomicU32::new(12);

fn env_override() -> Option<(bool, u32)> {
    static ENV: std::sync::OnceLock<Option<(bool, u32)>> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| {
        let on = std::env::var("AURORA_GARMENT_OCCLUSION").ok().map(|v| v.trim() != "0")?;
        let mm = std::env::var("AURORA_GARMENT_SHELL_MM")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .map(clamp_mm)
            .unwrap_or(12);
        Some((on, mm))
    })
}

pub fn clamp_mm(mm: u32) -> u32 {
    mm.min(32)
}

/// Diagnostic logs (`AURORA_GARMENT_DEBUG`, for that launch only):
/// logs the BOM detection, slot assignment and radii ranges per
/// garment in `sync_garments` (`garment debug:` lines).
fn debug_value() -> Option<&'static str> {
    static VALUE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *VALUE.get_or_init(|| match std::env::var("AURORA_GARMENT_DEBUG") {
        Ok(v) if v == "uniform" => Some("uniform"),
        Ok(v) if !v.is_empty() && v != "0" => Some("1"),
        _ => None,
    })
}

pub fn debug_log() -> bool {
    debug_value().is_some()
}

pub fn set_user(enabled: bool, shell_mm: u32) {
    let (enabled, shell_mm) = env_override().unwrap_or((enabled, clamp_mm(shell_mm)));
    ENABLED.store(enabled, Ordering::Relaxed);
    SHELL_MM.store(shell_mm, Ordering::Relaxed);
}

/// The choice in force: enabled, and the shell per layer in metres.
pub fn user() -> (bool, f32) {
    (ENABLED.load(Ordering::Relaxed), SHELL_MM.load(Ordering::Relaxed) as f32 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(joints: &[(u8, f32, u32)]) -> GarmentStats {
        GarmentStats {
            joints: joints.to_vec(),
            sectors: Vec::new(),
        }
    }

    fn compare(a: &GarmentStats, b: &GarmentStats) -> PairOrder {
        compare_detail(a, b, &[], false, false).0
    }

    #[test]
    fn axis_distance_is_radial_not_along_the_bone() {
        assert!((axis_distance(Vec3::new(0.0, 3.0, 0.0), Vec3::ZERO, Vec3::X) - 3.0).abs() < 1e-6);
        // past the segment's end the distance is still the radial one,
        // not to the end point: length must not pose as thickness
        assert!((axis_distance(Vec3::new(2.0, 3.0, 0.0), Vec3::ZERO, Vec3::X) - 3.0).abs() < 1e-6);
        assert!((axis_distance(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::ZERO) - 4.0).abs() < 1e-6);
    }

    #[test]
    fn the_farther_garment_is_outer_when_the_regions_agree() {
        let inner = stats(&[(1, 0.05, 500), (2, 0.06, 500)]);
        let outer = stats(&[(1, 0.065, 500), (2, 0.075, 500)]);
        assert_eq!(compare(&inner, &outer), PairOrder::SecondOuter);
        assert_eq!(compare(&outer, &inner), PairOrder::FirstOuter);
    }

    #[test]
    fn tied_or_thin_pairs_are_not_called() {
        let a = stats(&[(1, 0.050, 500), (2, 0.060, 500)]);
        // within the 2 mm threshold
        let close = stats(&[(1, 0.051, 500), (2, 0.061, 500)]);
        assert_eq!(compare(&a, &close), PairOrder::None);
        // too few shared vertices
        let thin = stats(&[(1, 0.090, 40), (2, 0.090, 40)]);
        assert_eq!(compare(&a, &thin), PairOrder::None);
        // regions disagree half and half
        let split = stats(&[(1, 0.090, 400), (2, 0.020, 400)]);
        assert_eq!(compare(&a, &split), PairOrder::None);
        // no shared joint
        let elsewhere = stats(&[(9, 0.090, 900)]);
        assert_eq!(compare(&a, &elsewhere), PairOrder::None);
    }

    #[test]
    fn a_close_fit_pair_is_called_by_its_mean() {
        // tight trousers over a fuller leg (grid validation
        // 2026-12-12): the trousers sit outside at most joints but
        // inside at some, so agreement stays under MIN_AGREE while
        // the mean separation over a large shared region is clear —
        // called by the mean, either way round
        let leg = stats(&[
            (1, 0.09, 300),
            (2, 0.09, 300),
            (3, 0.09, 300),
            (4, 0.10, 300),
            (5, 0.10, 300),
            (6, 0.10, 300),
        ]);
        let trousers = stats(&[
            (1, 0.14, 300),
            (2, 0.14, 300),
            (3, 0.14, 300),
            (4, 0.14, 300),
            (5, 0.07, 300),
            (6, 0.07, 300),
        ]);
        // diffs +50/+50/+50/+40/-30/-30 mm: mean +20 mm, agreement 2/3
        assert_eq!(compare(&leg, &trousers), PairOrder::SecondOuter);
        assert_eq!(compare(&trousers, &leg), PairOrder::FirstOuter);
        // the same disagreement over too little shared region is not
        // evidence enough
        let leg_thin = stats(&[
            (1, 0.09, 100),
            (2, 0.09, 100),
            (3, 0.09, 100),
            (4, 0.10, 100),
            (5, 0.10, 100),
            (6, 0.10, 100),
        ]);
        let trousers_thin = stats(&[
            (1, 0.14, 100),
            (2, 0.14, 100),
            (3, 0.14, 100),
            (4, 0.14, 100),
            (5, 0.07, 100),
            (6, 0.07, 100),
        ]);
        assert_eq!(compare(&leg_thin, &trousers_thin), PairOrder::None);
        // a mean flipped against the majority weight never calls,
        // however far the few winning joints sit out: four joints a
        // hair out (the majority weight) against two far inside
        // (the mean) sign the pair against its own majority — none
        let spread = stats(&[
            (1, 0.06, 150),
            (2, 0.06, 150),
            (3, 0.06, 150),
            (4, 0.06, 150),
            (5, 0.05, 200),
            (6, 0.05, 200),
        ]);
        let tucked = stats(&[
            (1, 0.05, 150),
            (2, 0.05, 150),
            (3, 0.05, 150),
            (4, 0.05, 150),
            (5, 0.15, 200),
            (6, 0.15, 200),
        ]);
        assert_eq!(compare(&spread, &tucked), PairOrder::None);
    }

    #[test]
    fn identical_summaries_are_one_garment_never_a_pair() {
        // a garment beside its own object-cache copy: the same
        // summaries (and, while the copy streams in, one side
        // counting as skin and the other not) must never be called
        // against each other, by measurement or by the BOM pin
        let one = stats(&[(1, 0.05, 500), (2, 0.06, 500)]);
        let its_copy = one.clone();
        assert_eq!(compare(&one, &its_copy), PairOrder::None);
        assert_eq!(compare_detail(&one, &its_copy, &[], true, false).0, PairOrder::None);
    }

    #[test]
    fn a_mesh_without_inverse_binds_still_summarizes() {
        // a mesh whose export carries joint names but no inverse
        // bind matrices skins by name (identity fallback, as the
        // GPU bindings resolve it), so it must summarize too —
        // otherwise the garment is never judged and pokes through
        // at every shell setting (grid validation 2026-12-12: the
        // joggers had no verdicts in any session)
        // a two-joint rig: pelvis at the origin, its thigh child
        // 0.4 m below (the rest positions the inverses below give)
        let rig = Rig {
            parent: vec![None, Some(0)],
            local_pos: vec![Vec3::ZERO, Vec3::new(0.0, -0.4, 0.0)],
            local_rot: vec![glam::Quat::IDENTITY, glam::Quat::IDENTITY],
            parent_scale: vec![Vec3::ONE, Vec3::ONE],
            scale: vec![Vec3::ONE, Vec3::ONE],
            default_world_inv: vec![Mat4::IDENTITY, Mat4::from_translation(Vec3::new(0.0, 0.4, 0.0))],
            order: vec![0, 1],
            names: HashMap::from([("mPelvis".to_string(), 0), ("mThighLeft".to_string(), 1)]),
            canonical_names: vec!["mPelvis".to_string(), "mThighLeft".to_string()],
            pelvis: 0,
            tag_chain: Vec::new(),
            skin_points: HashMap::new(),
        };
        let (thigh, pelvis) = (1, 0);
        let rest = |j: usize| rig.default_world_inv[j].inverse().w_axis.truncate();
        let (a, b) = (rest(thigh), rest(pelvis));
        let (e1, e2, _) = axis_frame((b - a).normalize());
        let mid = (a + b) / 2.0;
        let ring = |n: usize| {
            let mut face = MeshFace::default();
            for k in 0..n {
                let t = k as f32 / n as f32 * std::f32::consts::TAU;
                face.positions.push((mid + 0.09 * (e1 * t.cos() + e2 * t.sin())).to_array());
                face.joints.push([0, 0, 0, 0]);
                face.weights.push([1.0, 0.0, 0.0, 0.0]);
            }
            face.indices = (0..n).map(|i| i as u16).collect();
            face
        };
        let skin = SkinInfo {
            joint_names: vec!["mThighLeft".to_string()],
            ..Default::default()
        };
        let stats = summarize(&[ring(16)], &skin, &rig).expect("summarizes without inverse binds");
        assert_eq!(stats.joints.len(), 1);
        assert_eq!(stats.joints[0].0 as usize, thigh);
        assert!((stats.joints[0].1 - 0.09).abs() < 0.01, "median {}", stats.joints[0].1);
        // and still none without joint names at all
        assert!(summarize(&[ring(16)], &SkinInfo::default(), &rig).is_none());
    }

    #[test]
    fn combined_merges_a_linkset_prims_per_joint() {
        // a two-prim garment: upper prim on the chest, lower on the spine
        let upper = stats(&[(2, 0.040, 100)]);
        let lower = stats(&[(1, 0.050, 300), (2, 0.060, 100)]);
        let whole = combined(&[&upper, &lower]).expect("combined");
        assert_eq!(whole.joints.len(), 2);
        // joint 2: the count-weighted average of 0.040 and 0.060
        assert!((whole.joints[1].1 - 0.050).abs() < 1e-6, "{whole:?}");
        assert_eq!(whole.joints[1].2, 200);
        assert!(combined(&[]).is_none());
    }

    #[test]
    fn a_pair_decided_mostly_over_hands_is_never_called() {
        // wrist bandages over the hands: fingers lie within millimetres
        // of the wrap along most rays, so no push-back may erase them
        let lib = crate::scene::avatar::AvatarLibrary::load();
        let hand = hand_chain_joints(&lib.rig);
        // the whole arm chain is guarded, elbow included: a wrap's
        // skin-weighted roots reach it, and a pair weighted there
        // still bites into the hand past it
        for part in ["Elbow", "Wrist", "Hand", "Index"] {
            let joint = lib.rig.names.iter().find(|(n, _)| n.contains(part)).map(|(_, j)| *j);
            assert_eq!(joint.map(|j| hand[j]), Some(true), "{part}");
        }
        let joints: Vec<u8> = hand.iter().enumerate().filter(|&(_, &h)| h).take(2).map(|(j, _)| j as u8).collect();
        if joints.len() < 2 {
            return;
        }
        let inner = GarmentStats {
            joints: joints.iter().map(|&j| (j, 0.030, 500)).collect(),
            sectors: Vec::new(),
        };
        let outer = GarmentStats {
            joints: joints.iter().map(|&j| (j, 0.050, 500)).collect(),
            sectors: Vec::new(),
        };
        assert_eq!(compare_detail(&inner, &outer, &hand, false, false).0, PairOrder::None);
        // the BOM pin does not override the hand guard either
        assert_eq!(compare_detail(&inner, &outer, &hand, true, false).0, PairOrder::None);
        // without the hand mask the same figures decide normally
        assert_eq!(compare_detail(&inner, &outer, &[], false, false).0, PairOrder::SecondOuter);
    }

    #[test]
    fn bom_is_the_bottom_when_the_measurement_cannot_call_the_pair() {
        // the tied pair of `tied_or_thin_pairs_are_not_called`: with
        // one side the wearer's skin, the skin is inner either way round
        let skin = stats(&[(1, 0.050, 500), (2, 0.060, 500)]);
        let garment = stats(&[(1, 0.051, 500), (2, 0.061, 500)]);
        assert_eq!(compare_detail(&skin, &garment, &[], true, false).0, PairOrder::SecondOuter);
        assert_eq!(compare_detail(&garment, &skin, &[], false, true).0, PairOrder::FirstOuter);
        // a split pair (regions disagree) is undecided too: skin inner
        let split = stats(&[(1, 0.090, 400), (2, 0.020, 400)]);
        assert_eq!(compare_detail(&skin, &split, &[], true, false).0, PairOrder::SecondOuter);
        // a confident measurement stands, whichever side the skin is on
        let inner = stats(&[(1, 0.05, 500), (2, 0.06, 500)]);
        let outer = stats(&[(1, 0.065, 500), (2, 0.075, 500)]);
        assert_eq!(compare_detail(&outer, &inner, &[], true, false).0, PairOrder::FirstOuter);
        assert_eq!(compare_detail(&inner, &outer, &[], true, false).0, PairOrder::SecondOuter);
        // two bodies are one skin: never called against each other
        assert_eq!(compare_detail(&inner, &outer, &[], true, true).0, PairOrder::None);
        // the trinket guard still refuses a pinned pair: a bauble a
        // millimetre out must not shell the body's skin
        let body = stats(&[(1, 0.05, 20_000), (2, 0.06, 20_000), (3, 0.05, 20_000)]);
        let bauble = stats(&[(1, 0.051, 500), (2, 0.061, 500)]);
        assert_eq!(compare_detail(&body, &bauble, &[], true, false).0, PairOrder::None);
    }

    #[test]
    fn combined_skips_stray_prim_summaries() {
        // one prim whose bind shape sits metres out must not pull the
        // garment's medians outward (the body judged outer over its
        // clothes, grid validation 2026-12-12)
        let normal = GarmentStats {
            joints: vec![(3, 0.15, 100)],
            sectors: Vec::new(),
        };
        let stray = GarmentStats {
            joints: vec![(3, 8.0, 900)],
            sectors: Vec::new(),
        };
        let both = combined(&[&normal, &stray]).expect("the sane prim remains");
        assert_eq!(both.joints, vec![(3, 0.15, 100)]);
        assert!(combined(&[&stray]).is_none());
    }

    #[test]
    fn outer_radii_skip_stray_far_sector_medians() {
        // a stray prim whose bind shape sits metres from the skeleton
        // must not fold a phantom surface into the radii (grid
        // validation, 2026-12-12: radii to 8.5 m cancelled the push
        // everywhere and the skin came through the tank)
        let inner = GarmentStats {
            joints: vec![(3, 0.15, 100)],
            sectors: Vec::new(),
        };
        let mut secs = [(0.0f32, 0u32); SECTORS];
        secs[0] = (8.479, 40);
        secs[1] = (0.20, 40);
        secs[2] = (0.75, 40);
        let outer = GarmentStats {
            joints: vec![(3, 0.20, 100)],
            sectors: vec![(3, secs)],
        };
        let mut radii = [0.0f32; 256 * SECTORS];
        outer_radii(&inner, &outer, &mut radii);
        assert_eq!(radii[3 * SECTORS], 0.0);
        assert_eq!(radii[3 * SECTORS + 1], 0.20);
        assert_eq!(radii[3 * SECTORS + 2], 0.75);
    }

    #[test]
    fn the_mask_clears_the_hand_chain_for_every_garment() {
        let mut hand = vec![false; 256];
        hand[9] = true;
        hand[40] = true;
        hand[255] = true;
        // hand-chain bits cleared, the rest pushed (every garment)
        let mask = shell_mask(&hand);
        assert_eq!(mask[9 >> 5] & (1u32 << (9 & 31)), 0);
        assert_eq!(mask[40 >> 5] & (1u32 << (40 & 31)), 0);
        assert_eq!(mask[255 >> 5] & (1u32 << (255 & 31)), 0);
        assert_eq!(mask[0] & (1u32 << 10), 1u32 << 10);
        assert_eq!(mask[7] & (1u32 << 30), 1u32 << 30);
        // no hand chain known (tests): pushes everywhere
        assert_eq!(shell_mask(&[]), [u32::MAX; 8]);
    }

    #[test]
    fn a_pair_covering_too_little_of_the_inner_garment_is_not_called() {
        // a necklace over a body: the shared region agrees and is far
        // enough out, but it is a few percent of the body — shelling
        // the body there would show what sinks into the skin from
        // outside (the chain itself) through the skin
        let body = stats(&[(1, 0.05, 20_000), (2, 0.06, 20_000), (3, 0.05, 20_000)]);
        let trinket = stats(&[(1, 0.07, 500), (2, 0.08, 500)]);
        assert_eq!(compare(&body, &trinket), PairOrder::None);
        // the same figures over a garment the pair mostly covers call
        let small = stats(&[(1, 0.05, 600), (2, 0.06, 600)]);
        assert_eq!(compare(&small, &trinket), PairOrder::SecondOuter);
        // a small garment under a big one (shoes under trousers: the
        // overlap is the ankle alone, a sliver of the shoe) still calls
        let shoe = stats(&[(1, 0.030, 4000), (2, 0.050, 300)]);
        let trousers = stats(&[(2, 0.065, 300), (3, 0.060, 9000)]);
        assert_eq!(compare(&shoe, &trousers), PairOrder::SecondOuter);
        // a rigged prop whose bind pose sits metres from the axes is
        // no garment pair, however well its regions agree
        let far = stats(&[(1, 17.0, 500), (2, 17.0, 500)]);
        assert_eq!(compare(&small, &far), PairOrder::None);
    }

    #[test]
    fn user_choice_round_trips_and_clamps() {
        if env_override().is_some() {
            return;
        }
        set_user(true, 12);
        assert_eq!(user(), (true, 0.012));
        set_user(false, 99);
        assert_eq!(user(), (false, 0.032));
        set_user(false, 8);
    }
}
