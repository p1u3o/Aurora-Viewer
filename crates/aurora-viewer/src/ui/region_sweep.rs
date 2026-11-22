//! The region sweep window: bake the neighbouring regions up to a chosen
//! radius, with progress and cancellation. The app starts the sweep the
//! window asks for and ticks it; the window only shows state and answers.

use super::widgets::{self, ActionKind, Floater};
use crate::theme::Palette;
use crate::world::region_sweep::{RegionSweep, SweepStatus};
use egui::{Pos2, Vec2};

pub const WINDOW: &str = "region_sweep";

/// The two radii the window offers (metres, as AgentUpdate's `Far`).
pub const RADII: [f32; 2] = [512.0, 1024.0];

pub enum SweepUiAction {
    Start(f32),
    Cancel,
    BakeCurrent,
}

#[derive(Default)]
pub struct RegionSweepUi {
    radius_m: f32,
}

impl RegionSweepUi {
    fn radius_label(radius_m: f32) -> String {
        if radius_m >= 1000.0 {
            aurora_i18n::tr!("region-sweep-1km").to_owned()
        } else {
            aurora_i18n::tr!("region-sweep-512m").to_owned()
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        sweep: &RegionSweep,
        open: &mut bool,
        now: std::time::Instant,
    ) -> Option<SweepUiAction> {
        if !*open {
            return None;
        }
        if self.radius_m <= 0.0 {
            self.radius_m = RADII[0];
        }
        let screen = ctx.content_rect();
        let pos = Pos2::new((screen.width() - 380.0).max(0.0) * 0.5, 140.0);
        let mut action = None;
        let mut floater = Floater::new(WINDOW, aurora_i18n::tr!("region-sweep-title"), pos, Vec2::new(380.0, 190.0));
        floater.min_size = Vec2::new(340.0, 150.0);
        floater.show(ctx, p, open, |ui| {
            if !sweep.is_active() {
                ui.label(aurora_i18n::tr!("region-sweep-radius"));
                for radius_m in RADII {
                    widgets::radio_value(ui, p, &mut self.radius_m, radius_m, Self::radius_label(radius_m));
                }
                ui.add_space(8.0);
                if widgets::action_button(
                    ui,
                    p,
                    "player-play-filled",
                    aurora_i18n::tr!("region-sweep-start"),
                    ActionKind::Primary,
                    Vec2::new(0.0, 28.0),
                )
                .clicked()
                {
                    action = Some(SweepUiAction::Start(self.radius_m));
                }
                widgets::divider(ui, p);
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
                    action = Some(SweepUiAction::BakeCurrent);
                }
                return;
            }
            let (baked, tracked, fraction) = match sweep.status(now) {
                Some(SweepStatus::Running { baked, tracked }) => (baked, tracked, SweepStatus::Running { baked, tracked }.fraction()),
                Some(SweepStatus::Done { baked }) => (baked, baked, 1.0),
                Some(SweepStatus::TimedOut { baked, tracked }) | Some(SweepStatus::Cancelled { baked, tracked }) => {
                    (baked, tracked, SweepStatus::Running { baked, tracked }.fraction())
                }
                None => (0, 0, 0.0),
            };
            ui.label(aurora_i18n::tr!("region-sweep-progress", baked = baked, tracked = tracked));
            widgets::progress(ui, p, "region_sweep_progress", fraction, ui.available_width(), "", None);
            ui.add_space(8.0);
            if widgets::action_button(
                ui,
                p,
                "x",
                aurora_i18n::tr!("common-cancel"),
                ActionKind::Flat,
                Vec2::new(0.0, 28.0),
            )
            .clicked()
            {
                action = Some(SweepUiAction::Cancel);
            }
        });
        action
    }
}
