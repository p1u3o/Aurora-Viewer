//! An explicit sweep over the neighbouring regions: connect up to a chosen
//! radius, bake every region once its ground and objects are in, and drop
//! each circuit as its bake lands so memory stays flat while the rest
//! streams. Pure state: the app feeds it handshakes, distances and fresh
//! files, and it answers progress, completion, timeout and cancellation.

use aurora_net::RegionHandle;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Overall budget of a sweep: connecting, streaming and baking a ring or
/// two of regions takes minutes on a grid.
pub const TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Regions still arriving reset the quiet clock: done once everything
/// connected is baked and nothing new came for this long.
pub const QUIET_PERIOD: Duration = Duration::from_secs(15);
/// A file baked this recently counts without baking again: the scene
/// rebakes connected regions every ten minutes on its own.
pub const FRESH_AGE: Duration = Duration::from_secs(15 * 60);

/// How far from the agent's region the sweep connects (metres, as
/// AgentUpdate's `Far`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepParams {
    pub radius_m: f32,
    /// Leave the regions that already have a bake alone: a sweep that only
    /// fills the holes, where one whose files are older than [`FRESH_AGE`]
    /// refreshes them.
    pub skip_baked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepStatus {
    /// Still going: regions baked, regions tracked.
    Running { baked: usize, tracked: usize },
    /// Everything connected is baked and nothing new arrived in time.
    Done { baked: usize },
    /// The budget ran out first.
    TimedOut { baked: usize, tracked: usize },
    /// The user stopped it.
    Cancelled { baked: usize, tracked: usize },
}

impl SweepStatus {
    pub fn finished(self) -> bool {
        !matches!(self, SweepStatus::Running { .. })
    }

    /// For the progress bar: baked over tracked, full when finished with
    /// anything baked.
    pub fn fraction(self) -> f32 {
        match self {
            SweepStatus::Running { baked, tracked } => {
                if tracked == 0 {
                    0.0
                } else {
                    baked as f32 / tracked as f32
                }
            }
            SweepStatus::Done { .. } => 1.0,
            SweepStatus::TimedOut { baked, tracked } | SweepStatus::Cancelled { baked, tracked } => {
                if tracked == 0 {
                    0.0
                } else {
                    baked as f32 / tracked as f32
                }
            }
        }
    }
}

#[derive(Default)]
pub struct RegionSweep {
    params: Option<SweepParams>,
    started_at: Option<Instant>,
    /// Regions already connected when the sweep started: tracked for
    /// progress, never disconnected after.
    preexisting: HashSet<RegionHandle>,
    /// When each tracked region connected (or the start, for preexisting).
    connected: HashMap<RegionHandle, Instant>,
    baked: HashSet<RegionHandle>,
    /// Terrain seen complete at least once: baking is a matter of time.
    settled: HashSet<RegionHandle>,
    /// Last known metres from the agent, for nearest-first order.
    distances: HashMap<RegionHandle, f32>,
    /// Baked regions whose circuits already went down again.
    disconnected: HashSet<RegionHandle>,
    last_new_at: Option<Instant>,
    cancelled: bool,
}

impl RegionSweep {
    pub fn is_active(&self) -> bool {
        self.params.is_some()
    }

    /// The `Far` override while sweeping: the radius, so the simulators
    /// connect the agent that far out. None otherwise.
    pub fn far_override(&self) -> Option<f32> {
        self.params.map(|p| p.radius_m)
    }

    pub fn radius_m(&self) -> Option<f32> {
        self.params.map(|p| p.radius_m)
    }

    /// Whether this sweep leaves the regions that already have a bake alone.
    pub fn skips_baked(&self) -> bool {
        self.params.is_some_and(|p| p.skip_baked)
    }

    /// Start over any previous sweep: the regions connected now stay after.
    pub fn start(&mut self, params: SweepParams, connected: &HashSet<RegionHandle>, now: Instant) {
        self.params = Some(params);
        self.started_at = Some(now);
        self.preexisting = connected.clone();
        self.connected = connected.iter().map(|h| (*h, now)).collect();
        self.baked.clear();
        self.settled.clear();
        self.distances.clear();
        self.disconnected.clear();
        self.last_new_at = None;
        self.cancelled = false;
    }

    pub fn cancel(&mut self) {
        if self.is_active() {
            self.cancelled = true;
        }
    }

    /// A handshake arrived (or a region was already there at tick time).
    /// Returns whether it was new to the sweep.
    pub fn note_connected(&mut self, handle: RegionHandle, now: Instant) -> bool {
        if self.params.is_none() {
            return false;
        }
        if self.connected.contains_key(&handle) {
            return false;
        }
        self.connected.insert(handle, now);
        self.last_new_at = Some(now);
        true
    }

    /// This region has a fresh file: it counts even without a new bake.
    pub fn note_baked(&mut self, handle: RegionHandle) {
        if self.connected.contains_key(&handle) {
            self.baked.insert(handle);
        }
    }

    /// This region's terrain arrived whole: its bake is a matter of time.
    pub fn note_settled(&mut self, handle: RegionHandle) {
        if self.connected.contains_key(&handle) {
            self.settled.insert(handle);
        }
    }

    /// Last known metres from the agent; nearest bakes first.
    pub fn note_distance(&mut self, handle: RegionHandle, meters: f32) {
        if self.connected.contains_key(&handle) {
            self.distances.insert(handle, meters);
        }
    }

    /// What still needs a bake: regions with complete terrain first (their
    /// bake is a matter of time), then nearest first, unknown distances
    /// last. The app checks freshness in this order.
    pub fn bake_queue(&self) -> Vec<RegionHandle> {
        let mut queue: Vec<RegionHandle> = self.connected.keys().filter(|h| !self.baked.contains(*h)).copied().collect();
        queue.sort_by(|a, b| match (self.settled.contains(a), self.settled.contains(b)) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => match (self.distances.get(a), self.distances.get(b)) {
                (Some(x), Some(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            },
        });
        queue
    }

    /// Circuits the sweep opened: the only ones it disconnects after.
    /// Preexisting regions stay connected whatever happens.
    pub fn opened_handles(&self) -> Vec<RegionHandle> {
        self.connected.keys().filter(|h| !self.preexisting.contains(*h)).copied().collect()
    }

    /// Baked regions the sweep opened whose circuits may go down right
    /// now, instead of all at teardown: memory stays flat while the rest
    /// streams. The app marks each one as it sends the command.
    pub fn pending_disconnect(&self) -> Vec<RegionHandle> {
        self.baked
            .iter()
            .filter(|h| !self.preexisting.contains(*h) && !self.disconnected.contains(*h))
            .copied()
            .collect()
    }

    pub fn note_disconnected(&mut self, handle: RegionHandle) {
        if self.baked.contains(&handle) && !self.preexisting.contains(&handle) {
            self.disconnected.insert(handle);
        }
    }

    pub fn stop(&mut self) {
        *self = RegionSweep::default();
    }

    pub fn status(&self, now: Instant) -> Option<SweepStatus> {
        let started_at = self.started_at?;
        let _ = self.params?;
        let (baked, tracked) = (self.baked.len(), self.connected.len());
        if self.cancelled {
            return Some(SweepStatus::Cancelled { baked, tracked });
        }
        if now.saturating_duration_since(started_at) >= TIMEOUT {
            return Some(SweepStatus::TimedOut { baked, tracked });
        }
        let quiet_since = self.last_new_at.unwrap_or(started_at);
        if self.baked.len() == self.connected.len() && now.saturating_duration_since(quiet_since) >= QUIET_PERIOD {
            return Some(SweepStatus::Done { baked });
        }
        Some(SweepStatus::Running { baked, tracked })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> (RegionSweep, Instant) {
        let now = Instant::now();
        let mut sweep = RegionSweep::default();
        assert!(!sweep.is_active());
        assert_eq!(sweep.far_override(), None);
        sweep.start(
            SweepParams {
                radius_m: 512.0,
                skip_baked: false,
            },
            &[7].into_iter().collect(),
            now,
        );
        assert!(sweep.is_active());
        assert_eq!(sweep.far_override(), Some(512.0));
        (sweep, now)
    }

    /// A sweep that only fills the holes leaves the regions that already have
    /// a bake; the ordinary one refreshes the files older than `FRESH_AGE`.
    #[test]
    fn a_sweep_says_whether_it_skips_what_is_baked() {
        let mut sweep = RegionSweep::default();
        assert!(!sweep.skips_baked(), "nothing running: nothing to skip");
        let params = |skip_baked| SweepParams {
            radius_m: 512.0,
            skip_baked,
        };
        sweep.start(params(true), &HashSet::new(), Instant::now());
        assert!(sweep.skips_baked());
        sweep.start(params(false), &HashSet::new(), Instant::now());
        assert!(!sweep.skips_baked(), "a refresh sweep bakes everything");
    }

    #[test]
    fn a_sweep_tracks_bakes_and_finishes_when_quiet() {
        let (mut sweep, now) = running();
        assert!(!sweep.note_connected(7, now), "preexisting is not new");
        assert!(sweep.note_connected(8, now + Duration::from_secs(5)), "a newcomer");
        assert_eq!(
            sweep.status(now + Duration::from_secs(5)),
            Some(SweepStatus::Running { baked: 0, tracked: 2 })
        );
        sweep.note_baked(7);
        sweep.note_baked(8);
        // everything baked but a region just arrived: not done yet
        assert_eq!(
            sweep.status(now + Duration::from_secs(5)),
            Some(SweepStatus::Running { baked: 2, tracked: 2 })
        );
        assert_eq!(sweep.status(now + Duration::from_secs(21)), Some(SweepStatus::Done { baked: 2 }));
        // unknown regions never count, even baked twice over
        sweep.note_baked(9);
        sweep.note_baked(8);
        assert_eq!(sweep.status(now + Duration::from_secs(21)), Some(SweepStatus::Done { baked: 2 }));
    }

    #[test]
    fn only_sweep_opened_circuits_disconnect_after() {
        let (mut sweep, now) = running();
        sweep.note_connected(8, now);
        sweep.note_connected(9, now);
        let mut opened = sweep.opened_handles();
        opened.sort();
        assert_eq!(opened, vec![8, 9], "preexisting region 7 stays");
    }

    #[test]
    fn cancel_and_timeout_end_the_sweep() {
        let (mut sweep, now) = running();
        sweep.note_connected(8, now);
        sweep.cancel();
        assert_eq!(sweep.status(now), Some(SweepStatus::Cancelled { baked: 0, tracked: 2 }));
        sweep.stop();
        assert!(!sweep.is_active());
        assert_eq!(sweep.status(now), None);

        let (mut sweep, now) = running();
        sweep.note_connected(8, now);
        sweep.note_baked(8);
        assert_eq!(
            sweep.status(now + TIMEOUT + Duration::from_secs(1)),
            Some(SweepStatus::TimedOut { baked: 1, tracked: 2 })
        );
    }

    #[test]
    fn progress_starts_empty_and_finishes_full() {
        let (mut sweep, now) = running();
        assert_eq!(sweep.status(now).expect("running").fraction(), 0.0);
        sweep.note_connected(8, now);
        sweep.note_baked(7);
        assert_eq!(sweep.status(now).expect("running").fraction(), 0.5);
        assert!(!sweep.status(now).expect("running").finished());
        sweep.note_baked(8);
        assert!(sweep.status(now + QUIET_PERIOD + Duration::from_secs(1)).expect("done").finished());
        assert_eq!(
            sweep.status(now + QUIET_PERIOD + Duration::from_secs(1)).expect("done").fraction(),
            1.0
        );
    }

    #[test]
    fn starting_over_forgets_the_previous_sweep() {
        let (mut sweep, now) = running();
        sweep.note_connected(8, now);
        sweep.note_baked(8);
        sweep.note_settled(8);
        sweep.note_distance(8, 100.0);
        sweep.note_disconnected(8);
        sweep.start(
            SweepParams {
                radius_m: 1024.0,
                skip_baked: false,
            },
            &[7, 8].into_iter().collect(),
            now,
        );
        assert_eq!(sweep.far_override(), Some(1024.0));
        assert!(sweep.opened_handles().is_empty(), "both preexisting now");
        assert!(sweep.pending_disconnect().is_empty());
        let mut queue = sweep.bake_queue();
        queue.sort_unstable();
        assert_eq!(queue, vec![7u64, 8], "unsettled and unmeasured, either order");
        assert_eq!(sweep.status(now), Some(SweepStatus::Running { baked: 0, tracked: 2 }));
    }

    #[test]
    fn baked_regions_disconnect_one_by_one_as_they_land() {
        let (mut sweep, now) = running();
        sweep.note_connected(8, now);
        sweep.note_connected(9, now);
        sweep.note_baked(7);
        assert!(sweep.pending_disconnect().is_empty(), "preexisting never lists");
        sweep.note_baked(8);
        assert_eq!(sweep.pending_disconnect(), vec![8u64]);
        sweep.note_disconnected(8);
        assert!(sweep.pending_disconnect().is_empty(), "sent once only");
        // a double report changes nothing
        sweep.note_disconnected(8);
        sweep.note_disconnected(9);
        assert!(sweep.pending_disconnect().is_empty(), "unbaked never lists");
        sweep.note_baked(9);
        assert_eq!(sweep.pending_disconnect(), vec![9u64]);
    }

    #[test]
    fn the_queue_runs_nearest_first_with_unknown_last() {
        let (mut sweep, now) = running();
        sweep.note_connected(8, now);
        sweep.note_connected(9, now);
        sweep.note_connected(10, now);
        sweep.note_baked(9);
        sweep.note_distance(10, 900.0);
        sweep.note_distance(8, 100.0);
        sweep.note_distance(7, 50.0);
        // 9 baked out; 7 preexisting but still unbaked and nearest
        assert_eq!(sweep.bake_queue(), vec![7u64, 8, 10]);
        // settled regions lead even without a distance, then known
        // distances run nearest first
        let mut sweep2 = RegionSweep::default();
        let t = Instant::now();
        sweep2.start(
            SweepParams {
                radius_m: 512.0,
                skip_baked: false,
            },
            &[11].into_iter().collect(),
            t,
        );
        sweep2.note_connected(12, t);
        sweep2.note_connected(13, t);
        sweep2.note_distance(13, 10.0);
        sweep2.note_settled(12);
        assert_eq!(sweep2.bake_queue(), vec![12u64, 13, 11]);
        sweep2.note_settled(99);
        assert!(!sweep2.bake_queue().contains(&99), "unknown regions never track");
    }
}
