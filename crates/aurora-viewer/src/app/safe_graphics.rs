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
/// recognizes by `Preset::matching`, so a hand edit of the refresh
/// still counts as the user's own.
fn recognition(settings: &crate::settings::Settings, legacy_backup: bool) -> Option<Preset> {
    if legacy_backup && crate::graphics_presets::is_potato_apart_from_probe_refresh(settings) {
        Some(Preset::Potato)
    } else {
        Preset::matching(settings)
    }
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
        }
        let demo = std::env::var_os("AURORA_DEMO").and_then(|_| std::env::var("AURORA_DEMO_SAFE_GRAPHICS").ok());
        self.login_form.safe_graphics = at_start(trouble, kept, demo.as_deref());
    }

    /// A second GPU loss within a few minutes (gpu_recovery.rs): the Potato
    /// level, the settings before kept aside as the login card's choice does,
    /// so it offers them back. Settings already kept aside stay as they are
    /// (the first ones are the user's).
    pub(super) fn safe_graphics_after_losses(&mut self) {
        if backup_path().exists() || Preset::matching(&self.settings) == Some(Preset::Potato) {
            Preset::Potato.apply(&mut self.settings);
            self.settings.save();
            log::info!("safe graphics on after GPU losses (settings kept aside already)");
            return;
        }
        self.safe_graphics_choice(Choice::Use);
    }

    pub(super) fn safe_graphics_choice(&mut self, choice: Choice) {
        let path = backup_path();
        match choice {
            Choice::Use => {
                let before = Values::read(&self.settings);
                match serde_json::to_vec_pretty(&before)
                    .map_err(std::io::Error::other)
                    .and_then(|b| std::fs::write(&path, b))
                {
                    Ok(()) => {
                        Preset::Potato.apply(&mut self.settings);
                        log::info!("safe graphics on: Potato level, the settings before kept in {FILE}");
                        self.login_form.safe_graphics = Some(SafeGraphics::Active);
                    }
                    Err(e) => {
                        // never replace settings that could not be kept
                        log::warn!("safe graphics not applied: {FILE} not written ({e})");
                        self.login_form.safe_graphics = None;
                        return;
                    }
                }
            }
            Choice::Keep => {
                log::info!("safe graphics declined");
                self.login_form.safe_graphics = None;
                return;
            }
            Choice::Restore => {
                // The card was checked at start, but Preferences stays
                // reachable behind it: an edit since (the refresh rate
                // included) is the user's own, and restoring would
                // silently replace it. Recheck here, as at start; a
                // refused restore still saves below, with the settings
                // as they are now, never with the kept ones.
                let kept = path.exists();
                if left_by_hand(kept, recognition(&self.settings, kept && backup_predates_probe_refresh(&path))) {
                    let _ = std::fs::remove_file(&path);
                    log::info!("safe graphics left by hand since the card: the settings kept aside dropped, nothing restored");
                    self.login_form.safe_graphics = None;
                } else if let Some(values) = read_backup(&path) {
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
                    self.login_form.safe_graphics = None;
                }
            }
            Choice::Stay => {
                let _ = std::fs::remove_file(&path);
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
}
