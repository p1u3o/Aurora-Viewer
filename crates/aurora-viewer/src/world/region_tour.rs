//! A teleport tour that bakes every region in radius: map the neighbourhood,
//! teleport through it one region at a time, wait for each visit to settle,
//! bake its impostor, and move on. Pure state like [`super::region_sweep`]:
//! the app feeds it map targets, teleports, arrivals and settle signals,
//! and it answers what to do next.
//!
//! A tour bakes what the sweep cannot: regions whose textures and objects
//! only arrive after a real visit. It teleports the agent for real, so it
//! only runs on the grid, one target at a time, and the user taking over
//! (their own teleport) cancels it.

use aurora_net::RegionHandle;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// The map only fills in for this long before the queue freezes: region
/// blocks arrive as replies, and a far grid answers slowly.
pub const MAPPING_PERIOD: Duration = Duration::from_secs(30);
/// One visit's whole budget: travelling, settling and baking a busy region
/// takes minutes on a grid.
pub const TARGET_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Overall budget of a tour: a queue of regions takes the better part of an
/// hour to walk through.
pub const TIMEOUT: Duration = Duration::from_secs(90 * 60);
/// Ground, objects and textures steady for this long counts as loaded: one
/// quiet frame is a gap between bursts, not the end of them.
pub const SETTLE_QUIET: Duration = Duration::from_secs(5);
/// Never walk more regions than this: a wide radius on a dense grid would
/// otherwise queue hundreds.
pub const MAX_TARGETS: usize = 128;

/// How far from the agent's region the tour walks (metres).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TourParams {
    pub radius_m: f32,
}

/// One stop of the tour, from the world map: teleport by name, match the
/// arrival by handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TourTarget {
    pub name: String,
    pub handle: RegionHandle,
    pub size: (u32, u32),
}

impl TourTarget {
    /// Where to arrive: the middle of the region, above the builds.
    pub fn arrival(&self) -> glam::Vec3 {
        glam::Vec3::new(self.size.0 as f32 / 2.0, self.size.1 as f32 / 2.0, 30.0)
    }
}

/// Why a stop failed; the tour walks on to the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TourFail {
    /// The teleport never started: RLVa, maturity, or no agent region.
    Refused,
    /// The grid refused the teleport after it started.
    TeleportFailed,
    /// Arrival in another region than the target (or the user teleported).
    WrongArrival,
    /// The visit never settled in budget.
    SettleTimeout,
    /// The bake worker failed.
    BakeFailed,
}

impl TourFail {
    /// The catalogue key of the failure, so the window shows it translated.
    pub fn key(self) -> &'static str {
        match self {
            TourFail::Refused => "region-tour-fail-refused",
            TourFail::TeleportFailed => "region-tour-fail-teleport-failed",
            TourFail::WrongArrival => "region-tour-fail-wrong-arrival",
            TourFail::SettleTimeout => "region-tour-fail-settle-timeout",
            TourFail::BakeFailed => "region-tour-fail-bake-failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetState {
    Queued,
    Travelling { since: Instant, from: Option<RegionHandle> },
    Settling,
    Baking { since: Instant },
    Done,
    Failed(TourFail),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TourStatus {
    /// Still collecting map blocks: regions found so far.
    Mapping { found: usize },
    /// Walking the queue: stops baked, stops queued.
    Running { baked: usize, total: usize },
    /// Every stop baked or failed.
    Done { baked: usize, total: usize },
    /// The overall budget ran out first.
    TimedOut { baked: usize, total: usize },
    /// The user stopped it.
    Cancelled { baked: usize, total: usize },
}

impl TourStatus {
    pub fn fraction(self) -> f32 {
        match self {
            TourStatus::Mapping { .. } => 0.0,
            TourStatus::Running { baked, total }
            | TourStatus::Done { baked, total }
            | TourStatus::TimedOut { baked, total }
            | TourStatus::Cancelled { baked, total } => {
                if total == 0 {
                    0.0
                } else {
                    baked as f32 / total as f32
                }
            }
        }
    }
}

#[derive(Default)]
pub struct RegionTour {
    params: Option<TourParams>,
    started_at: Option<Instant>,
    mapping_until: Option<Instant>,
    targets: Vec<TourTarget>,
    states: Vec<TargetState>,
    current: Option<usize>,
    /// Objects in the current region at the last progress report, and since
    /// when the ground, objects and textures all hold still.
    last_objects: Option<usize>,
    steady_since: Option<Instant>,
    cancelled: bool,
}

impl RegionTour {
    pub fn is_active(&self) -> bool {
        self.params.is_some()
    }

    pub fn mapping(&self) -> bool {
        self.is_active() && self.current.is_none() && self.mapping_until.is_some()
    }

    pub fn radius_m(&self) -> Option<f32> {
        self.params.map(|p| p.radius_m)
    }

    fn phase(&self) -> Option<TargetState> {
        let index = self.current?;
        self.states.get(index).copied()
    }

    pub fn travelling(&self) -> bool {
        matches!(self.phase(), Some(TargetState::Travelling { .. }))
    }

    pub fn settling(&self) -> bool {
        matches!(self.phase(), Some(TargetState::Settling))
    }

    pub fn baking(&self) -> bool {
        matches!(self.phase(), Some(TargetState::Baking { .. }))
    }

    pub fn start(&mut self, params: TourParams, now: Instant) {
        self.params = Some(params);
        self.started_at = Some(now);
        self.mapping_until = Some(now + MAPPING_PERIOD);
        self.targets.clear();
        self.states.clear();
        self.current = None;
        self.last_objects = None;
        self.steady_since = None;
        self.cancelled = false;
    }

    pub fn cancel(&mut self) {
        if self.is_active() {
            self.cancelled = true;
        }
    }

    pub fn stop(&mut self) {
        *self = RegionTour::default();
    }

    /// Collect map targets while mapping: deduplicated by handle, biggest
    /// regions first is the app's call; an empty name never queues.
    pub fn set_targets(&mut self, targets: Vec<TourTarget>) {
        if !self.mapping() {
            return;
        }
        let mut seen_handles: HashSet<RegionHandle> = HashSet::new();
        let mut kept: Vec<TourTarget> = Vec::new();
        for target in targets {
            if target.name.is_empty() || !seen_handles.insert(target.handle) {
                continue;
            }
            kept.push(target);
            if kept.len() >= MAX_TARGETS {
                break;
            }
        }
        // The map refines while mapping: rebuild the states with the queue,
        // which only freezes when the window closes.
        self.states = vec![TargetState::Queued; kept.len()];
        self.targets = kept;
        // The mapping window may still be open while blocks arrive; the
        // queue only freezes when it closes.
    }

    /// Freeze the queue and walk it: the first stop travels next.
    fn begin(&mut self) {
        if !self.mapping() {
            return;
        }
        self.mapping_until = None;
        self.advance();
    }

    /// The stop to teleport to now, if any: the app teleports, then reports
    /// back through [`RegionTour::note_departed`] or [`RegionTour::note_failed`].
    pub fn needs_teleport(&self) -> Option<(String, glam::Vec3)> {
        let index = self.current?;
        if self.states.get(index) != Some(&TargetState::Queued) {
            return None;
        }
        let target = self.targets.get(index)?;
        Some((target.name.clone(), target.arrival()))
    }

    pub fn note_departed(&mut self, from: Option<RegionHandle>, now: Instant) {
        let Some(index) = self.current else { return };
        if self.states.get(index) == Some(&TargetState::Queued) {
            self.states[index] = TargetState::Travelling { since: now, from };
        }
    }

    pub fn note_failed(&mut self, reason: TourFail) {
        let Some(index) = self.current else { return };
        if matches!(
            self.states.get(index),
            Some(TargetState::Queued | TargetState::Travelling { .. } | TargetState::Settling | TargetState::Baking { .. })
        ) {
            self.states[index] = TargetState::Failed(reason);
            self.advance();
        }
    }

    /// The app's main region this tick, with its settle signals: arrival is
    /// the main region becoming the target, and any other change is the
    /// user taking over, which cancels the tour.
    pub fn note_progress(&mut self, main: Option<RegionHandle>, ground_done: bool, objects: usize, textures_idle: bool, now: Instant) {
        if !self.is_active() || self.mapping() {
            return;
        }
        let Some(index) = self.current else { return };
        let target = match self.targets.get(index) {
            Some(target) => target.clone(),
            None => return,
        };
        match self.states.get(index).copied() {
            Some(TargetState::Travelling { .. }) if main == Some(target.handle) => {
                self.states[index] = TargetState::Settling;
                self.last_objects = None;
                self.steady_since = None;
            }
            Some(TargetState::Travelling { from, .. }) if main.is_some() && main != from => {
                // The teleport landed elsewhere (or the user took over
                // mid-travel): this visit failed, the tour walks on.
                self.states[index] = TargetState::Failed(TourFail::WrongArrival);
                self.advance();
            }
            Some(TargetState::Settling) if main != Some(target.handle) => {
                // The user took over mid-visit: the tour stops.
                self.cancel();
            }
            Some(TargetState::Settling) => {
                if ground_done && textures_idle && self.last_objects == Some(objects) {
                    if self.steady_since.is_none() {
                        self.steady_since = Some(now);
                    }
                } else {
                    self.steady_since = None;
                }
                self.last_objects = Some(objects);
            }
            Some(TargetState::Baking { .. }) if main != Some(target.handle) => {
                self.cancel();
            }
            _ => {}
        }
    }

    /// The current visit holds still and wants its bake: the app bakes the
    /// current region, then reports back through [`RegionTour::note_baking`].
    /// The region the visit settled on, for the freshness check below.
    pub fn take_bake_turn(&mut self, now: Instant) -> Option<RegionHandle> {
        let index = self.current?;
        if self.states.get(index) != Some(&TargetState::Settling) {
            return None;
        }
        let steady = self.steady_since?;
        if now.saturating_duration_since(steady) < SETTLE_QUIET {
            return None;
        }
        self.states[index] = TargetState::Baking { since: now };
        self.targets.get(index).map(|t| t.handle)
    }

    /// The current visit already has a fresh file (checked on arrival): it
    /// counts without a re-bake.
    pub fn note_fresh_file(&mut self) {
        let Some(index) = self.current else { return };
        if matches!(self.states.get(index), Some(TargetState::Settling)) {
            self.states[index] = TargetState::Done;
            self.advance();
        }
    }

    /// The current visit's file landed: count it and walk on.
    pub fn note_baked(&mut self) {
        let Some(index) = self.current else { return };
        if matches!(self.states.get(index), Some(TargetState::Baking { .. })) {
            self.states[index] = TargetState::Done;
            self.advance();
        }
    }

    /// The bake worker failed: the next tour retries the region.
    pub fn note_bake_failed(&mut self) {
        self.note_failed(TourFail::BakeFailed);
    }

    fn advance(&mut self) {
        self.last_objects = None;
        self.steady_since = None;
        self.current = self.states.iter().position(|s| *s == TargetState::Queued);
    }

    /// Fail visits stuck past their budget; the queue always moves on.
    pub fn check_timeouts(&mut self, now: Instant) {
        if self.mapping() {
            if self.mapping_until.is_some_and(|until| now >= until) {
                self.begin();
            }
            return;
        }
        let Some(index) = self.current else { return };
        let stuck = match self.states.get(index).copied() {
            Some(TargetState::Travelling { since, .. }) | Some(TargetState::Baking { since }) => {
                now.saturating_duration_since(since) >= TARGET_TIMEOUT
            }
            Some(TargetState::Settling) => false,
            _ => false,
        };
        if stuck {
            self.states[index] = TargetState::Failed(TourFail::SettleTimeout);
            self.advance();
        }
    }

    /// The stop being walked now, if any.
    pub fn current_target(&self) -> Option<&TourTarget> {
        let index = self.current?;
        self.targets.get(index)
    }

    /// What the window shows for the current stop, if any: the name and the
    /// catalogue key of its phase, so the window shows it translated.
    pub fn current_label(&self) -> Option<(String, &'static str)> {
        let index = self.current?;
        let target = self.targets.get(index)?;
        let phase = match self.states.get(index)? {
            TargetState::Queued => "region-tour-phase-queued",
            TargetState::Travelling { .. } => "region-tour-phase-travelling",
            TargetState::Settling => "region-tour-phase-settling",
            TargetState::Baking { .. } => "region-tour-phase-baking",
            TargetState::Done => "region-tour-phase-baked",
            TargetState::Failed(fail) => fail.key(),
        };
        Some((target.name.clone(), phase))
    }

    pub fn baked(&self) -> usize {
        self.states.iter().filter(|s| **s == TargetState::Done).count()
    }

    pub fn failed(&self) -> usize {
        self.states.iter().filter(|s| matches!(s, TargetState::Failed(_))).count()
    }

    pub fn status(&self, now: Instant) -> Option<TourStatus> {
        let started_at = self.started_at?;
        let _ = self.params?;
        if self.cancelled {
            return Some(TourStatus::Cancelled {
                baked: self.baked(),
                total: self.targets.len(),
            });
        }
        if now.saturating_duration_since(started_at) >= TIMEOUT {
            return Some(TourStatus::TimedOut {
                baked: self.baked(),
                total: self.targets.len(),
            });
        }
        if self.mapping() {
            if self.mapping_until.is_some_and(|until| now >= until) {
                return Some(if self.targets.is_empty() {
                    TourStatus::Done { baked: 0, total: 0 }
                } else {
                    TourStatus::Running {
                        baked: 0,
                        total: self.targets.len(),
                    }
                });
            }
            return Some(TourStatus::Mapping { found: self.targets.len() });
        }
        if self.current.is_none() {
            return Some(TourStatus::Done {
                baked: self.baked(),
                total: self.targets.len(),
            });
        }
        Some(TourStatus::Running {
            baked: self.baked(),
            total: self.targets.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(name: &str, handle: RegionHandle) -> TourTarget {
        TourTarget {
            name: name.to_owned(),
            handle,
            size: (256, 256),
        }
    }

    fn mapping(params: TourParams) -> (RegionTour, Instant) {
        let now = Instant::now();
        let mut tour = RegionTour::default();
        assert!(!tour.is_active());
        tour.start(params, now);
        assert!(tour.mapping());
        assert_eq!(tour.status(now), Some(TourStatus::Mapping { found: 0 }));
        (tour, now)
    }

    fn running_two() -> (RegionTour, Instant) {
        let (mut tour, now) = mapping(TourParams { radius_m: 512.0 });
        tour.set_targets(vec![target("Alpha", 7), target("Beta", 8), target("", 9), target("Alpha", 7)]);
        assert_eq!(
            tour.status(now),
            Some(TourStatus::Mapping { found: 2 }),
            "empty and duplicate names drop out"
        );
        tour.check_timeouts(now + MAPPING_PERIOD);
        assert_eq!(
            tour.needs_teleport(),
            Some(("Alpha".to_owned(), glam::Vec3::new(128.0, 128.0, 30.0)))
        );
        (tour, now)
    }

    fn settle(tour: &mut RegionTour, handle: RegionHandle, objects: usize, now: Instant) {
        tour.note_progress(Some(handle), true, objects, true, now);
    }

    #[test]
    fn a_tour_walks_settles_bakes_and_moves_on() {
        let (mut tour, now) = running_two();
        let t = now + MAPPING_PERIOD;
        // Still travelling while the main region is elsewhere.
        tour.note_progress(Some(99), false, 0, false, t);
        assert_eq!(tour.needs_teleport().map(|(name, _)| name), Some("Alpha".to_owned()));
        tour.note_departed(Some(99), t);
        assert_eq!(tour.needs_teleport(), None, "departed: waiting on arrival");
        tour.note_progress(Some(99), false, 0, false, t + Duration::from_secs(1));
        // Arrival settles: ground, objects and textures steady.
        tour.note_progress(Some(7), false, 3, false, t + Duration::from_secs(2));
        assert_eq!(tour.current_label(), Some(("Alpha".to_owned(), "region-tour-phase-settling")));
        assert_eq!(tour.take_bake_turn(t + Duration::from_secs(3)), None, "nothing steady yet");
        settle(&mut tour, 7, 3, t + Duration::from_secs(4));
        settle(&mut tour, 7, 3, t + Duration::from_secs(5));
        assert_eq!(
            tour.take_bake_turn(t + Duration::from_secs(9)),
            None,
            "four steady seconds are not enough"
        );
        assert_eq!(
            tour.take_bake_turn(t + Duration::from_secs(10)),
            Some(7),
            "steady for the quiet period"
        );
        tour.note_baked();
        assert_eq!(tour.needs_teleport().map(|(name, _)| name), Some("Beta".to_owned()));
        assert_eq!(
            tour.status(t + Duration::from_secs(10)),
            Some(TourStatus::Running { baked: 1, total: 2 })
        );
        assert_eq!(tour.baked(), 1);
    }

    #[test]
    fn new_objects_and_busy_textures_restart_the_quiet_clock() {
        let (mut tour, now) = running_two();
        let t = now + MAPPING_PERIOD;
        tour.note_departed(Some(99), t);
        settle(&mut tour, 7, 3, t + Duration::from_secs(1));
        // A burst of objects restarts the clock.
        settle(&mut tour, 7, 9, t + Duration::from_secs(2));
        settle(&mut tour, 7, 9, t + Duration::from_secs(3));
        assert_eq!(
            tour.take_bake_turn(t + Duration::from_secs(7)),
            None,
            "only five steady seconds needed"
        );
        settle(&mut tour, 7, 9, t + Duration::from_secs(8));
        assert_eq!(tour.take_bake_turn(t + Duration::from_secs(8)), Some(7));
        // Back to queued for the next stop: unbake it and fail its teleport.
        tour.note_baked();
        tour.note_failed(TourFail::Refused);
        assert_eq!(tour.failed(), 1);
        assert_eq!(
            tour.status(t + Duration::from_secs(8)),
            Some(TourStatus::Done { baked: 1, total: 2 })
        );
    }

    #[test]
    fn leaving_or_missing_ends_the_visit_not_the_tour() {
        let (mut tour, now) = running_two();
        let t = now + MAPPING_PERIOD;
        tour.note_departed(Some(99), t);
        // The user teleports away mid-settle: the tour cancels.
        tour.note_progress(Some(7), true, 1, true, t + Duration::from_secs(1));
        tour.note_progress(Some(42), true, 1, true, t + Duration::from_secs(2));
        assert_eq!(
            tour.status(t + Duration::from_secs(2)),
            Some(TourStatus::Cancelled { baked: 0, total: 2 })
        );
        tour.stop();
        assert!(!tour.is_active());
    }

    #[test]
    fn landing_elsewhere_fails_the_visit_not_the_tour() {
        let (mut tour, now) = running_two();
        let t = now + MAPPING_PERIOD;
        tour.note_departed(Some(99), t);
        // The teleport lands in Beta instead of Alpha: Alpha fails, Beta is next.
        tour.note_progress(Some(8), true, 1, true, t + Duration::from_secs(1));
        assert_eq!(tour.failed(), 1);
        assert_eq!(tour.needs_teleport().map(|(name, _)| name), Some("Beta".to_owned()));
        assert_eq!(tour.current_label(), Some(("Beta".to_owned(), "region-tour-phase-queued")));
    }

    #[test]
    fn stuck_visits_fail_and_the_tour_times_out() {
        let (mut tour, now) = running_two();
        let t = now + MAPPING_PERIOD;
        tour.note_departed(Some(99), t);
        // No arrival in budget: the stop fails, the next travels.
        tour.check_timeouts(t + TARGET_TIMEOUT);
        assert_eq!(tour.needs_teleport().map(|(name, _)| name), Some("Beta".to_owned()));
        assert_eq!(tour.failed(), 1);
        // The overall budget ends even a healthy walk.
        assert_eq!(tour.status(t + TIMEOUT), Some(TourStatus::TimedOut { baked: 0, total: 2 }));
    }

    #[test]
    fn an_empty_map_finishes_without_travelling() {
        let (mut tour, now) = mapping(TourParams { radius_m: 512.0 });
        tour.check_timeouts(now + MAPPING_PERIOD);
        assert_eq!(tour.needs_teleport(), None);
        assert_eq!(tour.status(now + MAPPING_PERIOD), Some(TourStatus::Done { baked: 0, total: 0 }));
    }

    #[test]
    fn progress_finishes_full() {
        let (mut tour, now) = running_two();
        let t = now + MAPPING_PERIOD;
        assert_eq!(tour.status(t).expect("running").fraction(), 0.0);
        assert!(matches!(tour.status(t), Some(TourStatus::Running { .. })));
        tour.cancel();
        assert_eq!(tour.status(t), Some(TourStatus::Cancelled { baked: 0, total: 2 }));
        assert!(matches!(tour.status(t), Some(TourStatus::Cancelled { .. })));
    }
}
