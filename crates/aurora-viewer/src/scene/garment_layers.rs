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
//! segment in the pose the meshes were uploaded in (the pose the
//! shader's skinning starts from). The garment sitting farther out over
//! the shared joints is the outer one. Pairs too close to call (both
//! fitted tight to the same body, so the poke comes only from their
//! weights) are left alone: a wrong hide is worse than a poke. The
//! verdict is cached per ordered asset pair for the session and is
//! never sent to the grid; the scene gives the outer garment a shell
//! (`DrawRecord::set_garment_shell`, scene/mod.rs) by its rank: how many
//! garments on the same skeleton it is outer over.

use super::anim::Rig;
use aurora_assets::{MeshFace, SkinInfo};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use uuid::Uuid;

/// A rigged mesh in its bind pose: per skeleton joint, the median
/// distance (m) of the vertices it drives from that joint's bone
/// segment, and how many vertices they were. Built once on the geometry
/// worker when a level of the mesh is built (`summarize`,
/// scene/meshes.rs); `None` verdicts need no storage compactness beyond
/// this: at most one entry per joint of the skeleton.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GarmentStats {
    /// (skeleton joint, median distance m, vertices counted), by joint.
    pub joints: Vec<(u8, f32, u32)>,
}

/// Vertices of one joint before its median is trusted.
const MIN_PER_JOINT: u32 = 8;
/// Shared joints (both garments present) before a pair can be called.
const MIN_SHARED_JOINTS: usize = 2;
/// Shared vertices (the smaller count per joint, summed) before a call.
const MIN_SHARED_VERTS: u32 = 200;
/// The outer garment must sit at least this much farther out (m,
/// count-weighted mean over the shared joints) to be called outer.
const MIN_DIFF_M: f32 = 0.002;
/// And the shared joints must mostly agree: this share of the weight
/// (the smaller count per joint) on the winning side.
const MIN_AGREE: f32 = 0.70;

/// Distance from `p` to the segment `a`..`b`.
fn segment_distance(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 <= 1e-12 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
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
/// distance from that joint's bone segment after the mesh's bind
/// shape — the space `mesh_to_faces` uploads. `None` without a skin,
/// without weights, or without a joint worth counting.
pub fn summarize(faces: &[MeshFace], skin: &SkinInfo, rig: &Rig) -> Option<GarmentStats> {
    if skin.joint_names.is_empty() || skin.inverse_bind.is_empty() {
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
            by_joint[skel].push(segment_distance(p, a, b));
        }
    }
    let mut joints = Vec::new();
    for (j, distances) in by_joint.iter_mut().enumerate() {
        if distances.len() < MIN_PER_JOINT as usize || j > u8::MAX as usize {
            continue;
        }
        distances.sort_by(|a, b| a.total_cmp(b));
        joints.push((j as u8, distances[distances.len() / 2], distances.len() as u32));
    }
    (!joints.is_empty()).then_some(GarmentStats { joints })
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

/// Compare two summaries over their shared joints (both sorted by
/// joint): count-weighted mean distance difference and agreement.
pub fn compare(a: &GarmentStats, b: &GarmentStats) -> PairOrder {
    let (mut ia, mut ib) = (0, 0);
    let (mut shared, mut shared_verts) = (0usize, 0u32);
    let (mut diff_sum, mut weight_sum) = (0f32, 0f32);
    let (mut pos_weight, mut neg_weight) = (0f32, 0f32);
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
                ia += 1;
                ib += 1;
            }
        }
    }
    if shared < MIN_SHARED_JOINTS || shared_verts < MIN_SHARED_VERTS || weight_sum <= 0.0 {
        return PairOrder::None;
    }
    let mean = diff_sum / weight_sum;
    let winner = pos_weight.max(neg_weight);
    if mean.abs() < MIN_DIFF_M || winner / weight_sum < MIN_AGREE || mean.signum() != (pos_weight - neg_weight).signum() {
        return PairOrder::None;
    }
    if mean > 0.0 {
        PairOrder::FirstOuter
    } else {
        PairOrder::SecondOuter
    }
}

/// Cache key of a pair verdict: its two mesh asset ids, sorted, so the
/// same pair is judged once however the garments were met.
pub type PairKey = (Uuid, Uuid);

fn pair_key(a: Uuid, b: Uuid) -> PairKey {
    if a <= b { (a, b) } else { (b, a) }
}

/// The verdict of one pair, judged from the summaries and cached: the
/// outer asset of the pair, if either is called outer.
fn pair_outer(a: Uuid, b: Uuid, stats: &HashMap<Uuid, Arc<GarmentStats>>, verdicts: &mut HashMap<PairKey, PairOrder>) -> Option<Uuid> {
    let key = pair_key(a, b);
    let order = *verdicts.entry(key).or_insert_with(|| {
        let (sa, sb) = (stats.get(&key.0), stats.get(&key.1));
        match (sa, sb) {
            (Some(sa), Some(sb)) => compare(sa, sb),
            _ => PairOrder::None,
        }
    });
    match order {
        PairOrder::FirstOuter => Some(key.0),
        PairOrder::SecondOuter => Some(key.1),
        PairOrder::None => None,
    }
}

/// Shell rank of each asset worn on one skeleton: how many of the other
/// assets present it is outer over (confident pairs only). An asset
/// with no confident win has no rank and grows no shell. `verdicts`
/// carries the session's pair cache between calls.
pub fn shell_ranks(
    assets: &[Uuid],
    stats: &HashMap<Uuid, Arc<GarmentStats>>,
    verdicts: &mut HashMap<PairKey, PairOrder>,
) -> HashMap<Uuid, u32> {
    let mut ranks: HashMap<Uuid, u32> = HashMap::new();
    for (i, &a) in assets.iter().enumerate() {
        if !stats.contains_key(&a) {
            continue;
        }
        for &b in &assets[i + 1..] {
            if a == b || !stats.contains_key(&b) {
                continue;
            }
            if let Some(outer) = pair_outer(a, b, stats, verdicts) {
                *ranks.entry(outer).or_default() += 1;
            }
        }
    }
    ranks
}

/// The user's choice (Preferences › Graphics, set from the app each
/// frame like `blend_order::set_user`): on or off, and the shell per
/// layer in millimetres. `AURORA_GARMENT_OCCLUSION=0|1` and
/// `AURORA_GARMENT_SHELL_MM` override it for tests and demos, for that
/// launch only.
static ENABLED: AtomicBool = AtomicBool::new(false);
static SHELL_MM: AtomicU32 = AtomicU32::new(8);

fn env_override() -> Option<(bool, u32)> {
    static ENV: std::sync::OnceLock<Option<(bool, u32)>> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| {
        let on = std::env::var("AURORA_GARMENT_OCCLUSION").ok().map(|v| v.trim() != "0")?;
        let mm = std::env::var("AURORA_GARMENT_SHELL_MM")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .map(clamp_mm)
            .unwrap_or(8);
        Some((on, mm))
    })
}

pub fn clamp_mm(mm: u32) -> u32 {
    mm.min(32)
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
        GarmentStats { joints: joints.to_vec() }
    }

    #[test]
    fn segment_distance_is_to_the_segment_not_the_ends() {
        assert!((segment_distance(Vec3::new(0.0, 3.0, 0.0), Vec3::ZERO, Vec3::X) - 3.0).abs() < 1e-6);
        assert!((segment_distance(Vec3::new(2.0, 3.0, 0.0), Vec3::ZERO, Vec3::X) - 10f32.sqrt()).abs() < 1e-5);
        assert!((segment_distance(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::ZERO) - 4.0).abs() < 1e-6);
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
    fn shell_ranks_count_confident_wins_only() {
        let (body, shirt, jacket) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let mut all = HashMap::new();
        all.insert(body, Arc::new(stats(&[(1, 0.030, 900), (2, 0.030, 900)])));
        all.insert(shirt, Arc::new(stats(&[(1, 0.045, 900), (2, 0.045, 900)])));
        all.insert(jacket, Arc::new(stats(&[(1, 0.060, 900), (2, 0.060, 900)])));
        let mut verdicts = HashMap::new();
        let ranks = shell_ranks(&[body, shirt, jacket], &all, &mut verdicts);
        assert_eq!(ranks.get(&jacket), Some(&2));
        assert_eq!(ranks.get(&shirt), Some(&1));
        assert_eq!(ranks.get(&body), None);
        // judged once: a second call reuses the cached verdicts
        let judged = verdicts.len();
        let again = shell_ranks(&[jacket, body], &all, &mut verdicts);
        assert_eq!(again.get(&jacket), Some(&1));
        assert_eq!(verdicts.len(), judged);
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
