// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/llfeaturemanager.cpp, newview/llfeaturemanager.h,
//   newview/llstartup.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! The safe graphics after the graphics card stopped answering. When the
//! last session ended with the GPU in trouble (stalled, lost, or the window
//! frozen: `crash::take_gpu_trouble`), the login screen offers to start
//! with the Potato level. Nothing changes without the user's click: the
//! settings it replaces are kept aside (`graphics-before-safe.json`, the
//! level's values only) and the same card then offers them back. The
//! Legacy Viewer's equivalent is its safe start (`--safe`:
//! `LLFeatureManager::setSafe`, the "safe" feature mask applied in
//! indra/newview/llfeaturemanager.cpp, and the DisplaySetToSafe notice of
//! llstartup.cpp); it is only chosen by hand, never offered after a
//! stall, and leaves no way back but setting each option again.

use super::*;
use crate::graphics_presets::{Preset, Values};
use crate::ui::login::safe_graphics_notice::{Choice, SafeGraphics};

const FILE: &str = "graphics-before-safe.json";

fn backup_path() -> std::path::PathBuf {
    crate::settings::config_dir().join(FILE)
}

fn read_backup(path: &std::path::Path) -> Option<Values> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(values) => Some(values),
        Err(e) => {
            // a later version may have changed the level's values: the
            // safe graphics stay, nothing to restore
            log::warn!("{FILE} not read ({e}): nothing to restore");
            None
        }
    }
}

/// The card to show at start: an offer after GPU trouble, else the way
/// back while settings are kept aside. `AURORA_DEMO_SAFE_GRAPHICS=offer|active`
/// shows either in demo.
pub(super) fn at_start(trouble: bool, kept: bool, demo: Option<&str>) -> Option<SafeGraphics> {
    match demo {
        Some("offer") => return Some(SafeGraphics::Offer),
        Some("active") => return Some(SafeGraphics::Active),
        _ => {}
    }
    if trouble {
        Some(SafeGraphics::Offer)
    } else {
        kept.then_some(SafeGraphics::Active)
    }
}

/// Whether the settings kept aside were saved before the probe refresh
/// was a setting (the file holds no `probe_refresh`). Such a profile
/// reads as the default refresh, not Potato's, so `Preset::matching`
/// no longer recognizes the safe graphics and the kept settings would
/// be dropped as a hand edit (see `recognition`).
fn backup_predates_probe_refresh(path: &std::path::Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.as_object().map(|o| !o.contains_key("probe_refresh")))
        .unwrap_or(false)
}

/// Settings are kept aside, but the level is no longer Potato: the user set
/// their graphics back by hand in Preferences (#3631). The way back has
/// nothing left to offer, and would replace what they chose since.
fn left_by_hand(kept: bool, level: Option<Preset>) -> bool {
    kept && level != Some(Preset::Potato)
}

/// The level to recognize the safe graphics by: a backup saved before
/// the probe refresh was a setting keeps recognizing an untouched
/// Potato profile, whose refresh reads as the default; a backup of now
/// recognizes by the values that would be saved, so a hand edit of the
/// refresh still counts as the user's own, and no temporary holder
/// (draw steps, an Autotune hold, the photo quality) unmakes a Potato
/// profile. Only called from start, a card click and a recovery, where
/// the saved copy's cost does not matter.
fn recognition(settings: &crate::settings::Settings, legacy_backup: bool) -> Option<Preset> {
    let saved = settings.to_saved();
    if crate::graphics_presets::is_potato_at_rest(&saved)
        || (legacy_backup && crate::graphics_presets::is_potato_apart_from_probe_refresh(&saved))
    {
        Some(Preset::Potato)
    } else {
        Preset::matching(&saved)
    }
}

/// Whether the kept settings are the live safe-graphics ones: still
/// on Potato, nothing restored or set back by hand since. A backup
/// kept after a restore (see `safe_graphics_choice`) awaits only the
/// next start's check; it does not prove the safe graphics are still
/// on, so a recovery backs up the settings as they are now instead of
/// keeping that spent file.
fn backup_is_active(settings: &crate::settings::Settings, kept: bool, legacy_backup: bool) -> bool {
    kept && recognition(settings, legacy_backup) == Some(Preset::Potato)
}

/// Whether the file on disk is still the spent copy this session kept
/// after a Restore: automatic recovery may replace only its own, never
/// a copy another viewer sharing this profile published since.
fn spent_owned(spent: Option<&Values>, on_disk: Option<&Values>) -> bool {
    matches!((spent, on_disk), (Some(a), Some(b)) if a == b)
}

/// What an edit while a backup publishes is measured against: the
/// saved preset values, and the weather quality a level also sets
/// (`Preset::apply`) but that `Values` does not hold and matching
/// ignores. An edit to either while publishing must count, or the
/// landing reapplies Potato over it. Only publication edit
/// detection needs the weather quality; it stays outside matching.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BackupSnapshot {
    values: Values,
    weather_quality: crate::weather::WeatherQuality,
}

impl BackupSnapshot {
    fn take(settings: &crate::settings::Settings) -> Self {
        let saved = settings.to_saved();
        Self {
            values: Values::read(&saved),
            weather_quality: saved.weather.quality,
        }
    }
}

/// A backup being published on a worker: the frame thread never waits
/// on the disk. On the card Potato applies when it lands
/// (`finish_safe_backup`); automatic recovery already put it in memory.
pub(super) struct PendingSafeBackup {
    rx: std::sync::mpsc::Receiver<std::io::Result<()>>,
    automatic: bool,
    /// The card's choice was withdrawn (Keep/Stay/Restore) while this
    /// was publishing: a manual landing then switches nothing.
    cancelled: bool,
    /// The snapshot an edit is measured against: on a manual request
    /// the values kept aside (an edit since must not be replaced),
    /// on automatic recovery the saved values right after Potato
    /// went in (an edit since is kept as settled). See `edited_since`.
    snapshot: Option<BackupSnapshot>,
    /// A fresh snapshot (serialized) taken when automatic recovery
    /// promoted a manual request: published after that choice's
    /// copy lands, so the backup holds the values as they were
    /// when recovery asked, not when the card did.
    republish: Option<Vec<u8>>,
}

/// What a landed publication does.
#[derive(Debug, PartialEq, Eq)]
enum SafeFinish {
    /// Switch to Potato.
    Apply,
    /// Automatic, and edited since Potato went in: keep the edits,
    /// clear the save hold, save them (the backup has landed).
    Settled,
    /// Leave the settings as they are, card closed.
    Leave,
}

/// Whether the settings as they would be saved differ from
/// `snapshot`: the raw values, not `Preset::matching`, which masks
/// the fields a level leaves off (`shadow_softness` while the
/// shadows are off): an edit to a masked field, or to the weather
/// quality the values do not hold, made while a backup publishes
/// must count, or the landing would write the level's value back
/// over it and save that.
fn edited_since(snapshot: &BackupSnapshot, settings: &crate::settings::Settings) -> bool {
    let saved = settings.to_saved();
    Values::read(&saved) != snapshot.values || saved.weather.quality != snapshot.weather_quality
}

/// Automatic recovery always lands the switch (settling for the
/// current settings if edited since); a manual request switches
/// unless withdrawn (cancelled) or overtaken by an edit.
fn safe_finish(automatic: bool, cancelled: bool, edited: bool) -> SafeFinish {
    if automatic {
        if edited { SafeFinish::Settled } else { SafeFinish::Apply }
    } else if !cancelled && !edited {
        SafeFinish::Apply
    } else {
        SafeFinish::Leave
    }
}

/// Whether restoring the kept settings at `path` would change nothing:
/// they are the settings already on. The profile was Potato before the
/// safe graphics, or a restore of Potato has just landed and its save
/// is the one on disk; either way the way back has nothing to offer.
fn backup_restores_nothing(settings: &crate::settings::Settings, path: &std::path::Path) -> bool {
    read_backup(path).is_some_and(|values| Values::read(settings) == values)
}

impl App {
    pub(super) fn safe_graphics_at_start(&mut self) {
        let trouble = crate::crash::take_gpu_trouble();
        if trouble {
            log::warn!("the last session ended with the graphics card in trouble: safe graphics offered");
        }
        let path = backup_path();
        let mut kept = path.exists();
        let level = recognition(&self.settings, kept && backup_predates_probe_refresh(&path));
        if left_by_hand(kept, level) {
            match std::fs::remove_file(&path) {
                Ok(()) => log::info!("safe graphics left by hand: the settings kept aside dropped"),
                Err(e) => log::warn!("{FILE} not removed ({e})"),
            }
            kept = false;
        } else if kept && level == Some(Preset::Potato) && backup_restores_nothing(&self.settings, &path) {
            // another viewer sharing this profile may have replaced the
            // file since it was read: only drop the copy still checked
            if backup_restores_nothing(&self.settings, &path) {
                match std::fs::remove_file(&path) {
                    Ok(()) => log::info!("safe graphics already the settings on disk: the settings kept aside dropped"),
                    Err(e) => log::warn!("{FILE} not removed ({e})"),
                }
                kept = false;
            }
        }
        let demo = std::env::var_os("AURORA_DEMO").and_then(|_| std::env::var("AURORA_DEMO_SAFE_GRAPHICS").ok());
        self.login_form.safe_graphics = at_start(trouble, kept, demo.as_deref());
    }

    /// A second GPU loss within a few minutes (gpu_recovery.rs): the Potato
    /// level, the settings before kept aside as the login card's choice does,
    /// so it offers them back. Settings already kept aside stay as they are
    /// only while the safe graphics are still on (the first ones are the
    /// user's); a backup kept after a restore is spent, and the settings
    /// as they are now are kept instead, through the choice below.
    pub(super) fn safe_graphics_after_losses(&mut self) {
        let path = backup_path();
        let kept = path.exists();
        if backup_is_active(&self.settings, kept, kept && backup_predates_probe_refresh(&path))
            || recognition(&self.settings, false) == Some(Preset::Potato)
        {
            Preset::Potato.apply(&mut self.settings);
            self.settings.save();
            log::info!("safe graphics on after GPU losses (settings kept aside already)");
            return;
        }
        if kept && !spent_owned(self.safe_spent_backup.as_ref(), read_backup(&path).as_ref()) {
            // a copy this session did not keep after a Restore: another
            // viewer sharing this profile may still need it, so it stays
            Preset::Potato.apply(&mut self.settings);
            self.settings.save();
            log::info!("safe graphics on after GPU losses (settings kept aside already)");
            return;
        }
        self.begin_safe_backup(true);
    }

    /// Keep the settings as they are now aside, then switch to Potato:
    /// already on the safe graphics, the kept copy stays as it is. The
    /// publish runs on a worker (a flush, and a rename another program
    /// may refuse for a while, are not frame work). Automatic recovery
    /// puts Potato in memory at once, so the renderer never reopens
    /// with the settings that lost the GPU, and saves wait for the
    /// landing (`safe_backup_pending`); on the card, Potato applies in
    /// `finish_safe_backup` when it lands.
    fn begin_safe_backup(&mut self, automatic: bool) {
        if let Some(pending) = &mut self.pending_safe_backup {
            // automatic recovery takes over a manual request: Potato
            // now (the renderer reopens next), and its fallback below
            if automatic && !pending.automatic {
                pending.automatic = true;
                // the publication in flight holds the choice from
                // when the card was clicked, withdrawn or overtaken
                // by edits since: snapshot the values as they are
                // now, before Potato goes in, to publish next
                pending.republish = serde_json::to_vec_pretty(&Values::read(&self.settings.to_saved())).ok();
                Preset::Potato.apply(&mut self.settings);
                self.settings.safe_backup_pending = true;
                // edits are measured from the saved values Potato
                // left behind, not from the manual request's snapshot
                pending.snapshot = Some(BackupSnapshot::take(&self.settings));
            }
            return;
        }
        let path = backup_path();
        let kept = path.exists();
        if backup_is_active(&self.settings, kept, kept && backup_predates_probe_refresh(&path)) {
            Preset::Potato.apply(&mut self.settings);
            log::info!("safe graphics on: Potato level, the settings before kept aside already");
            self.login_form.safe_graphics = Some(SafeGraphics::Active);
            self.settings.save();
            self.snapshots.settings_changed = true;
            return;
        }
        // the user's values as they would be saved, not a temporary
        // holder's (photo quality, Autotune, steps)
        let before = Values::read(&self.settings.to_saved());
        match serde_json::to_vec_pretty(&before).map_err(std::io::Error::other) {
            Ok(bytes) => {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    // published whole or not at all: replacing the copy
                    // already there must not damage it on a failed write
                    let _ = tx.send(crate::atomic_file::write(&path, &bytes));
                });
                if automatic {
                    Preset::Potato.apply(&mut self.settings);
                    self.settings.safe_backup_pending = true;
                }
                self.pending_safe_backup = Some(PendingSafeBackup {
                    rx,
                    automatic,
                    cancelled: false,
                    // automatic: the saved values right after Potato
                    // went in; manual: the values kept aside (Potato
                    // has not applied yet, so the same take)
                    snapshot: Some(BackupSnapshot::take(&self.settings)),
                    republish: None,
                });
            }
            Err(e) => self.finish_safe_backup(automatic, false, None, None, Err(e)),
        }
    }

    /// A landed publication: Potato on, the settings saved -- unless
    /// the card's choice was withdrawn or overtaken by an edit while
    /// it published (`safe_finish`). A failed one refuses the switch
    /// on the card, as before; on automatic recovery the switch
    /// happens anyway (the copy kept is whole, only stale), because
    /// recovery failing to lower the load is worse.
    fn finish_safe_backup(
        &mut self,
        automatic: bool,
        cancelled: bool,
        snapshot: Option<BackupSnapshot>,
        republish: Option<Vec<u8>>,
        result: std::io::Result<()>,
    ) {
        match result {
            Ok(()) => {
                if automatic && let Some(bytes) = republish {
                    // the manual choice's copy landed: publish the
                    // fresh snapshot from the promotion instead (Potato
                    // is already in, saves still held until it lands)
                    let path = backup_path();
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::atomic_file::write(&path, &bytes));
                    });
                    self.pending_safe_backup = Some(PendingSafeBackup {
                        rx,
                        automatic: true,
                        cancelled: false,
                        // still measured from when Potato went in at
                        // the promotion, not from this landing
                        snapshot,
                        republish: None,
                    });
                    return;
                }
                // manual: edited since the values kept aside;
                // automatic: edited since Potato went in (it applies
                // at once, so its snapshot is the one from then)
                let edited = snapshot.is_some_and(|before| edited_since(&before, &self.settings));
                match safe_finish(automatic, cancelled, edited) {
                    SafeFinish::Apply => {
                        Preset::Potato.apply(&mut self.settings);
                        self.safe_spent_backup = None;
                        self.settings.safe_backup_pending = false;
                        log::info!("safe graphics on: Potato level, the settings before kept in {FILE}");
                        self.login_form.safe_graphics = Some(SafeGraphics::Active);
                        self.settings.save();
                        self.snapshots.settings_changed = true;
                    }
                    SafeFinish::Settled => {
                        self.safe_spent_backup = None;
                        self.settings.safe_backup_pending = false;
                        log::info!(
                            "safe graphics on: the settings changed since Potato went in, kept as edited (the settings before kept in {FILE})"
                        );
                        self.login_form.safe_graphics = Some(SafeGraphics::Active);
                        self.settings.save();
                        self.snapshots.settings_changed = true;
                    }
                    SafeFinish::Leave => {
                        // the copy that landed is this session's spent
                        // one now: a later recovery may replace it with
                        // the settings as they are then, never another
                        // viewer's newer copy (see `spent_owned`)
                        self.safe_spent_backup = snapshot.map(|now| now.values);
                        log::info!("safe graphics not applied: the choice was withdrawn or the settings changed while being kept aside");
                        self.login_form.safe_graphics = None;
                    }
                }
            }
            Err(e) => {
                if automatic {
                    // Potato is already in from the recovery; only
                    // reapply it where nothing was edited since, so
                    // an edit made after the renderer reopened is
                    // kept (and saved) instead of replaced
                    let edited = snapshot.is_some_and(|before| edited_since(&before, &self.settings));
                    if edited {
                        log::warn!(
                            "the settings before not kept ({e}): {FILE} kept as it was, the settings changed since Potato went in kept as edited"
                        );
                        // offer the way back only when a usable copy
                        // is actually there to restore from
                        self.login_form.safe_graphics = read_backup(&backup_path()).map(|_| SafeGraphics::Active);
                    } else {
                        log::warn!("the settings before not kept ({e}): {FILE} kept as it was, Potato applied");
                        Preset::Potato.apply(&mut self.settings);
                    }
                    self.settings.safe_backup_pending = false;
                    self.settings.save();
                    self.snapshots.settings_changed = true;
                } else {
                    // never replace settings that could not be kept
                    log::warn!("safe graphics not applied: {FILE} not written ({e})");
                    self.login_form.safe_graphics = None;
                }
            }
        }
    }

    /// Withdraw a manual request still publishing (Keep, Stay,
    /// Restore): its landing then leaves the settings as they are.
    /// An automatic one (recovery) is not withdrawn here.
    fn cancel_safe_backup(&mut self) {
        if let Some(pending) = &mut self.pending_safe_backup
            && !pending.automatic
        {
            pending.cancelled = true;
        }
    }

    /// A landed (or failed) publication, taken on the next frame.
    pub(super) fn poll_safe_backup(&mut self) {
        let Some(pending) = &self.pending_safe_backup else {
            return;
        };
        match pending.rx.try_recv() {
            Ok(result) => {
                let pending = self.pending_safe_backup.take().expect("polled above");
                self.finish_safe_backup(pending.automatic, pending.cancelled, pending.snapshot, pending.republish, result);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let pending = self.pending_safe_backup.take().expect("polled above");
                self.finish_safe_backup(
                    pending.automatic,
                    pending.cancelled,
                    pending.snapshot,
                    pending.republish,
                    Err(std::io::Error::other("backup worker gone")),
                );
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    /// At exit: a publication still running lands (or fails) before
    /// the shutdown save, so the switch it gates -- and edits made
    /// while it ran -- are not held back or lost with the process.
    /// A disk that does not answer bounds the wait like the other
    /// exit waits. A timeout is not a failure: the worker may still
    /// land, so nothing is finished and `safe_backup_pending` stays
    /// set, and the shutdown save is held back instead of writing
    /// Potato over the user's values with no backup landed. Edits
    /// made after recovery began are lost with that save, but the
    /// settings from before recovery stay on disk.
    pub(super) fn finish_safe_backup_at_exit(&mut self) {
        while let Some(pending) = self.pending_safe_backup.take() {
            match pending.rx.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(result) => {
                    self.finish_safe_backup(pending.automatic, pending.cancelled, pending.snapshot, pending.republish, result);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    log::warn!("the settings before still being kept aside at exit: the shutdown save held back, {FILE} may still land");
                    self.pending_safe_backup = Some(pending);
                    return;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.finish_safe_backup(
                        pending.automatic,
                        pending.cancelled,
                        pending.snapshot,
                        pending.republish,
                        Err(std::io::Error::other("backup worker gone")),
                    );
                }
            }
        }
    }

    pub(super) fn safe_graphics_choice(&mut self, choice: Choice) {
        let path = backup_path();
        match choice {
            Choice::Use => {
                self.begin_safe_backup(false);
                if self.pending_safe_backup.is_some() {
                    // Potato applies when the publication lands
                    // (poll_safe_backup); the save below is its then.
                    return;
                }
            }
            Choice::Keep => {
                self.cancel_safe_backup();
                log::info!("safe graphics declined");
                self.login_form.safe_graphics = None;
                return;
            }
            Choice::Restore => {
                self.cancel_safe_backup();
                // The card was checked at start, but Preferences stays
                // reachable behind it: an edit since (the refresh rate
                // included) is the user's own, and restoring would
                // silently replace it. Recheck here, as at start; a
                // refused restore still saves below, with the settings
                // as they are now, never with the kept ones.
                let kept = path.exists();
                if left_by_hand(kept, recognition(&self.settings, kept && backup_predates_probe_refresh(&path))) {
                    let _ = std::fs::remove_file(&path);
                    self.safe_spent_backup = None;
                    log::info!("safe graphics left by hand since the card: the settings kept aside dropped, nothing restored");
                    self.login_form.safe_graphics = None;
                } else if let Some(values) = read_backup(&path) {
                    // this session's spent copy, kept below until the
                    // next start: automatic recovery may replace only
                    // a file still holding exactly these values
                    self.safe_spent_backup = Some(values);
                    values.write(&mut self.settings);
                    log::info!("graphics settings restored from {FILE}");
                    // The kept file stays until the next start: the save
                    // below runs on a thread, and deleting the file now
                    // would lose the way back if that save never lands.
                    // At the next start the same check drops it once the
                    // restored settings are on disk; while Potato still
                    // is, the card offers them again.
                    self.login_form.safe_graphics = None;
                } else {
                    // nothing readable to restore: drop the kept file
                    let _ = std::fs::remove_file(&path);
                    self.safe_spent_backup = None;
                    self.login_form.safe_graphics = None;
                }
            }
            Choice::Stay => {
                self.cancel_safe_backup();
                let _ = std::fs::remove_file(&path);
                self.safe_spent_backup = None;
                log::info!("safe graphics kept; the settings kept aside dropped");
                self.login_form.safe_graphics = None;
                return;
            }
        }
        self.settings.save();
        self.snapshots.settings_changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_offers_after_trouble_then_the_way_back() {
        assert_eq!(at_start(false, false, None), None);
        assert_eq!(at_start(true, false, None), Some(SafeGraphics::Offer));
        // new trouble while already on the safe graphics: offered again
        assert_eq!(at_start(true, true, None), Some(SafeGraphics::Offer));
        assert_eq!(at_start(false, true, None), Some(SafeGraphics::Active));
        assert_eq!(at_start(false, false, Some("active")), Some(SafeGraphics::Active));
        assert_eq!(at_start(false, false, Some("other")), None);
    }

    /// #3631: the card came back at every start once the graphics were set
    /// back in Preferences, and its Restore would have undone that choice.
    #[test]
    fn graphics_set_back_by_hand_end_the_way_back() {
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        assert!(
            !left_by_hand(true, Preset::matching(&settings)),
            "still on the safe graphics: the card stays"
        );
        Preset::High.apply(&mut settings);
        assert!(left_by_hand(true, Preset::matching(&settings)));
        assert!(left_by_hand(true, None), "a custom level counts as the user's own");
        assert!(!left_by_hand(false, Preset::matching(&settings)), "nothing kept aside");
        // new trouble still offers the safe graphics
        assert_eq!(at_start(true, false, None), Some(SafeGraphics::Offer));
    }

    #[test]
    fn a_profile_saved_before_the_probe_refresh_is_still_the_safe_graphics() {
        // Potato applied by an older build: no probe refresh saved, so it
        // loads as the default (20), which `matching` no longer calls
        // Potato. Against a backup of then the safe graphics are still
        // recognized and the kept settings stay; against a backup of
        // now the same profile counts as edited by hand.
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        settings.probe_refresh = crate::settings::PROBE_REFRESH_DEFAULT;
        assert_eq!(Preset::matching(&settings), None);
        assert_eq!(recognition(&settings, true), Some(Preset::Potato));
        assert!(!left_by_hand(true, recognition(&settings, true)));
        assert!(left_by_hand(true, recognition(&settings, false)));
        // only the inherited default qualifies: a refresh set since is
        // the user's edit, even against a backup of then
        settings.probe_refresh = 30;
        assert_eq!(recognition(&settings, true), None);
        assert!(left_by_hand(true, recognition(&settings, true)));
        settings.probe_refresh = crate::settings::PROBE_REFRESH_DEFAULT;
        // a genuine other edit is not Potato either way
        settings.draw_distance += 1.0;
        assert_eq!(recognition(&settings, true), None);
        // the backup of then holds no probe_refresh; one of now does
        let dir = std::env::temp_dir().join(format!("aurora-safe-graphics-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, br#"{"draw_distance": 64.0}"#).unwrap();
        assert!(backup_predates_probe_refresh(&path));
        std::fs::write(&path, br#"{"probe_refresh": 5}"#).unwrap();
        assert!(!backup_predates_probe_refresh(&path));
        std::fs::write(&path, b"not json").unwrap();
        assert!(!backup_predates_probe_refresh(&path));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_settings_kept_aside_come_back_as_they_were() {
        let mut settings = crate::settings::Settings::default();
        Preset::Deluxe.apply(&mut settings);
        let before = Values::read(&settings);
        let dir = std::env::temp_dir().join(format!("aurora-safe-graphics-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, serde_json::to_vec(&before).unwrap()).unwrap();
        Preset::Potato.apply(&mut settings);
        assert_eq!(Preset::matching(&settings), Some(Preset::Potato));
        read_backup(&path).expect("kept values").write(&mut settings);
        assert_eq!(Values::read(&settings), before);
        // a file a later version cannot read restores nothing
        std::fs::write(&path, b"{\"draw_distance\": \"far\"}").unwrap();
        assert_eq!(read_backup(&path), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Preferences stays reachable behind the card, so an edit between
    /// the start check and Restore counts at Restore too: a refresh set
    /// by hand since the card refuses it, against a backup of now and
    /// of then alike, while the untouched Potato profile restores.
    #[test]
    fn an_edit_since_the_card_refuses_the_restore() {
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        assert!(!left_by_hand(true, recognition(&settings, false)));
        assert!(!left_by_hand(true, recognition(&settings, true)));
        settings.probe_refresh = 30;
        assert!(left_by_hand(true, recognition(&settings, false)));
        assert!(left_by_hand(true, recognition(&settings, true)));
        // only the inherited default qualifies against a backup of then
        settings.probe_refresh = crate::settings::PROBE_REFRESH_DEFAULT;
        assert!(!left_by_hand(true, recognition(&settings, true)));
        assert!(left_by_hand(true, recognition(&settings, false)));
        // any other preset field changed since: refused either way
        settings.draw_distance += 1.0;
        assert!(left_by_hand(true, recognition(&settings, false)));
        assert!(left_by_hand(true, recognition(&settings, true)));
    }

    /// Draw steps on their way up (an arrival stepping the distance
    /// from 32 to the user's 64) do not unmake the safe graphics: the
    /// profile rests at Potato, so its backup stays active and a
    /// recovery keeps it instead of replacing it.
    #[test]
    fn draw_steps_do_not_unmake_the_safe_graphics() {
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        settings.draw_distance = 32.0;
        settings.draw_stepping = Some(crate::settings::draw_stepping::Stepping {
            user: 64.0,
            step: 32.0,
            next: std::time::Instant::now(),
        });
        assert_eq!(recognition(&settings, false), Some(Preset::Potato));
        assert!(backup_is_active(&settings, true, false));
        assert!(!left_by_hand(true, recognition(&settings, false)));
    }

    /// The photo quality's boost and an Autotune hold under draw steps
    /// are temporary holders: recognition reads the values as they
    /// would be saved, so neither unmakes the safe graphics, and a
    /// recovery keeps the backup taken before them.
    #[test]
    fn temporary_holds_do_not_unmake_the_safe_graphics() {
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        settings.photo_held = Some(crate::snapshot::quality::boost(&mut settings));
        assert_eq!(recognition(&settings, false), Some(Preset::Potato));
        assert!(backup_is_active(&settings, true, false));
        // the boost over, an Autotune hold with steps climbing to the
        // user's distance: the saved values are still the user's
        settings.photo_held = None;
        Preset::Potato.apply(&mut settings);
        settings.autotune_hold = Some(crate::settings::autotune::Hold::new(&settings));
        settings.draw_distance = 32.0;
        settings.draw_stepping = Some(crate::settings::draw_stepping::Stepping {
            user: 64.0,
            step: 32.0,
            next: std::time::Instant::now(),
        });
        assert_eq!(recognition(&settings, false), Some(Preset::Potato));
        assert!(backup_is_active(&settings, true, false));
    }

    /// A restore keeps the kept file until the next start: if the save
    /// never lands and Potato is still on disk, the start check keeps
    /// it and the card offers the way back again; once the restored
    /// settings are on disk, the same check drops it.
    #[test]
    fn a_restore_keeps_the_kept_file_until_the_next_start() {
        let mut settings = crate::settings::Settings::default();
        Preset::Deluxe.apply(&mut settings);
        let before = Values::read(&settings);
        Preset::Potato.apply(&mut settings);
        assert!(!left_by_hand(true, recognition(&settings, false)));
        assert_eq!(at_start(false, true, None), Some(SafeGraphics::Active));
        before.write(&mut settings);
        assert!(left_by_hand(true, recognition(&settings, false)));
        assert!(left_by_hand(true, recognition(&settings, true)));
        assert_eq!(at_start(false, false, None), None);
    }

    /// A landed publication switches unless a manual request was
    /// withdrawn or overtaken by an edit; automatic always switches.
    #[test]
    fn a_landed_publication_switches_unless_withdrawn_or_edited() {
        assert_eq!(safe_finish(false, false, false), SafeFinish::Apply);
        assert_eq!(safe_finish(false, true, false), SafeFinish::Leave);
        assert_eq!(safe_finish(false, false, true), SafeFinish::Leave);
        assert_eq!(safe_finish(true, true, true), SafeFinish::Settled);
        assert_eq!(safe_finish(true, false, true), SafeFinish::Settled);
        assert_eq!(safe_finish(true, false, false), SafeFinish::Apply);
    }

    /// An edit made while an automatic backup publishes counts even
    /// when the level masks the field: Potato has the shadows off,
    /// so `shadow_softness` does not show in `matching`, yet the
    /// landing must settle for the edit instead of writing the
    /// level's size back over it.
    #[test]
    fn an_edit_to_a_masked_field_since_potato_counts() {
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        let after_potato = BackupSnapshot::take(&settings);
        assert!(!edited_since(&after_potato, &settings));
        settings.shadow_softness = 1.7;
        assert_eq!(Preset::matching(&settings), Some(Preset::Potato));
        assert!(edited_since(&after_potato, &settings));
        assert_eq!(
            safe_finish(true, false, edited_since(&after_potato, &settings)),
            SafeFinish::Settled
        );
    }

    /// The weather quality follows the level but is not one of its
    /// values: an edit to it while a backup publishes leaves the
    /// values unchanged, yet the landing must settle for it instead
    /// of reapplying Potato's Low over it.
    #[test]
    fn an_edit_to_the_weather_quality_since_potato_counts() {
        use crate::weather::WeatherQuality;
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        assert_eq!(settings.weather.quality, WeatherQuality::Low);
        let after_potato = BackupSnapshot::take(&settings);
        settings.weather.quality = WeatherQuality::High;
        assert_eq!(Values::read(&settings.to_saved()), after_potato.values);
        assert_eq!(Preset::matching(&settings), Some(Preset::Potato));
        assert!(edited_since(&after_potato, &settings));
        assert_eq!(
            safe_finish(true, false, edited_since(&after_potato, &settings)),
            SafeFinish::Settled
        );
        // and a manual request overtaken by the same edit leaves
        assert_eq!(safe_finish(false, false, edited_since(&after_potato, &settings)), SafeFinish::Leave);
    }

    /// Automatic recovery may replace only the spent copy this session
    /// kept, still holding the values it kept: a copy published since
    /// (another viewer on this profile) is not ours to replace.
    #[test]
    fn only_the_spent_copy_this_session_kept_is_ours_to_replace() {
        let mut settings = crate::settings::Settings::default();
        Preset::Deluxe.apply(&mut settings);
        let spent = Values::read(&settings);
        assert!(spent_owned(Some(&spent), Some(&spent)));
        Preset::Potato.apply(&mut settings);
        let replaced = Values::read(&settings);
        assert!(!spent_owned(Some(&spent), Some(&replaced)));
        assert!(!spent_owned(None, Some(&spent)));
        assert!(!spent_owned(Some(&spent), None));
    }

    /// A backup kept after a restore does not prove the safe graphics
    /// are still on: only a profile still on Potato keeps the first
    /// kept settings, so a recovery after a restore (and a change
    /// since, High here) backs up the settings as they are now.
    #[test]
    fn a_kept_backup_is_only_active_while_still_on_potato() {
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        assert!(backup_is_active(&settings, true, false));
        assert!(backup_is_active(&settings, true, true));
        assert!(!backup_is_active(&settings, false, false));
        // a profile of then, its refresh read as the default: active
        // against a backup of then, not against one of now
        settings.probe_refresh = crate::settings::PROBE_REFRESH_DEFAULT;
        assert!(backup_is_active(&settings, true, true));
        assert!(!backup_is_active(&settings, true, false));
        // restored and set to High since: the kept file is spent
        Preset::High.apply(&mut settings);
        assert!(!backup_is_active(&settings, true, false));
        assert!(!backup_is_active(&settings, true, true));
        // Potato again but the refresh set by hand since: spent too
        Preset::Potato.apply(&mut settings);
        settings.probe_refresh = 30;
        assert!(!backup_is_active(&settings, true, true));
    }

    /// A kept backup holding the settings already on offers no way
    /// back: the profile was Potato before the safe graphics, or a
    /// restore of Potato has just landed. Anything else restores.
    #[test]
    fn a_backup_that_restores_nothing_is_spent() {
        let mut settings = crate::settings::Settings::default();
        Preset::Potato.apply(&mut settings);
        let dir = std::env::temp_dir().join(format!("aurora-safe-graphics-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(FILE);
        // nothing kept aside, or kept aside unreadable: restores nothing
        assert!(!backup_restores_nothing(&settings, &path));
        std::fs::write(&path, b"not json").unwrap();
        assert!(!backup_restores_nothing(&settings, &path));
        // the settings already on: restoring changes nothing
        std::fs::write(&path, serde_json::to_vec(&Values::read(&settings)).unwrap()).unwrap();
        assert!(backup_restores_nothing(&settings, &path));
        // one field since: a restore would put it back
        settings.draw_distance += 1.0;
        assert!(!backup_restores_nothing(&settings, &path));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
