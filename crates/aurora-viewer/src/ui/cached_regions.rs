//! The Cached Regions window (World › Cached regions): every baked impostor
//! in the store, newest first, with its size and capture age and a delete
//! button per row. The app refreshes the list on open and after each
//! delete; the window only shows it and answers.

use super::widgets::{self, ActionKind, Floater};
use crate::theme::Palette;
use crate::world::region_impostors::CachedEntry;
use egui::{Pos2, Vec2};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const WINDOW: &str = "cached_regions";

/// One row of the window: the display name resolved by the app, with the
/// entry behind it for the delete button.
#[derive(Clone, Debug)]
pub struct CachedRegionRow {
    pub name: String,
    pub entry: CachedEntry,
}

pub enum CachedRegionsAction {
    Delete(PathBuf),
    Preview(PathBuf),
    ClosePreview,
    BakeCurrent,
}

fn size_label(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes as f64 >= KB {
        format!("{:.0} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}

fn age_label(captured_ms: u64, now: SystemTime) -> String {
    let age = now
        .duration_since(UNIX_EPOCH.checked_add(Duration::from_millis(captured_ms)).unwrap_or(UNIX_EPOCH))
        .unwrap_or(Duration::ZERO);
    if age < Duration::from_secs(60) {
        aurora_i18n::tr!("cached-regions-age-now").to_owned()
    } else if age < Duration::from_secs(3600) {
        aurora_i18n::tr!("cached-regions-age-minutes", n = age.as_secs() / 60)
    } else if age < Duration::from_secs(86400) {
        aurora_i18n::tr!("cached-regions-age-hours", n = age.as_secs() / 3600)
    } else {
        aurora_i18n::tr!("cached-regions-age-days", n = age.as_secs() / 86400)
    }
}

fn details(entry: &CachedEntry, now: SystemTime) -> String {
    aurora_i18n::tr!(
        "cached-regions-details",
        triangles = entry.triangles,
        size = size_label(entry.bytes),
        age = age_label(entry.captured_ms, now)
    )
}

pub fn show(
    ctx: &egui::Context,
    p: &Palette,
    rows: &[CachedRegionRow],
    open: &mut bool,
    now: SystemTime,
    previewed: Option<&PathBuf>,
) -> Option<CachedRegionsAction> {
    if !*open {
        return None;
    }
    let mut action = None;
    let screen = ctx.content_rect();
    let pos = Pos2::new((screen.width() - 420.0).max(0.0) * 0.5, 140.0);
    let mut floater = Floater::new(WINDOW, aurora_i18n::tr!("cached-regions-title"), pos, Vec2::new(420.0, 300.0));
    floater.min_size = Vec2::new(360.0, 200.0);
    floater.show(ctx, p, open, |ui| {
        if widgets::action_button(
            ui,
            p,
            "database-filled",
            aurora_i18n::tr!("region-sweep-bake-current"),
            ActionKind::Flat,
            Vec2::new(0.0, 28.0),
        )
        .clicked()
        {
            action = Some(CachedRegionsAction::BakeCurrent);
        }
        widgets::divider(ui, p);
        if rows.is_empty() {
            ui.label(aurora_i18n::tr!("cached-regions-empty"));
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for row in rows {
                // The active preview row reads Primary; every other row
                // offers the preview flat, beside the delete.
                let showing = previewed.is_some_and(|file| file == &row.entry.file);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(&row.name);
                        ui.label(details(&row.entry, now));
                    });
                    // A zero width fits the content: 28 px is the icon-only
                    // size and clips these text labels.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::action_button(
                            ui,
                            p,
                            "trash-filled",
                            aurora_i18n::tr!("cached-regions-delete"),
                            ActionKind::Flat,
                            Vec2::new(0.0, 28.0),
                        )
                        .clicked()
                        {
                            action = Some(CachedRegionsAction::Delete(row.entry.file.clone()));
                        }
                        let (label, kind, preview_action) = if showing {
                            (
                                aurora_i18n::tr!("cached-regions-close-preview"),
                                ActionKind::Primary,
                                CachedRegionsAction::ClosePreview,
                            )
                        } else {
                            (
                                aurora_i18n::tr!("cached-regions-preview"),
                                ActionKind::Flat,
                                CachedRegionsAction::Preview(row.entry.file.clone()),
                            )
                        };
                        if widgets::action_button(ui, p, "eye-filled", label, kind, Vec2::new(0.0, 28.0)).clicked() {
                            action = Some(preview_action);
                        }
                    });
                });
                widgets::divider(ui, p);
            }
        });
    });
    action
}
