//! The region baking window: sweep the neighbouring regions up to a chosen
//! radius, or walk the mapped neighbourhood teleport by teleport, each with
//! progress and cancellation. The app starts what the window asks for and
//! ticks it; the window only shows state and answers.

use super::widgets::{self, ActionKind, Floater};
use crate::theme::Palette;
use crate::world::region_sweep::{RegionSweep, SweepStatus};
use crate::world::region_tour::{RegionTour, TourStatus};
use egui::{Pos2, Vec2};

pub const WINDOW: &str = "region_sweep";

/// The two radii the window offers (metres): AgentUpdate's `Far` for the
/// sweep, the map disc for the tour.
pub const RADII: [f32; 2] = [512.0, 1024.0];

pub enum SweepUiAction {
    Start { radius_m: f32, skip_baked: bool },
    Cancel,
    BakeCurrent,
    StartTour(f32),
    CancelTour,
}

#[derive(Default)]
pub struct RegionSweepUi {
    radius_m: f32,
    /// Only fill the holes: leave every region that already has a bake.
    skip_baked: bool,
}

impl RegionSweepUi {
    fn radius_label(radius_m: f32) -> String {
        if radius_m >= 1000.0 {
            aurora_i18n::tr!("region-sweep-1km").to_owned()
        } else {
            aurora_i18n::tr!("region-sweep-512m").to_owned()
        }
    }

    fn current_line(name: &str, phase_key: &'static str) -> String {
        let mut args = aurora_i18n::Args::new();
        args.set("name", name.to_owned());
        args.set("phase", aurora_i18n::text(phase_key).to_owned());
        aurora_i18n::format("region-tour-current", &args)
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        sweep: &RegionSweep,
        tour: &RegionTour,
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
            if sweep.is_active() {
                Self::show_sweep_progress(ui, p, sweep, now, &mut action);
                return;
            }
            if tour.is_active() {
                Self::show_tour_progress(ui, p, tour, now, &mut action);
                return;
            }
            ui.label(aurora_i18n::tr!("region-sweep-radius"));
            for radius_m in RADII {
                widgets::radio_value(ui, p, &mut self.radius_m, radius_m, Self::radius_label(radius_m));
            }
            ui.add_space(6.0);
            widgets::switch_labeled(ui, p, &mut self.skip_baked, aurora_i18n::tr!("region-sweep-skip-baked"));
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
                action = Some(SweepUiAction::Start {
                    radius_m: self.radius_m,
                    skip_baked: self.skip_baked,
                });
            }
            ui.add_space(4.0);
            if widgets::action_button(
                ui,
                p,
                "map-pin-filled",
                aurora_i18n::tr!("region-sweep-start-tour"),
                ActionKind::Flat,
                Vec2::new(0.0, 28.0),
            )
            .clicked()
            {
                action = Some(SweepUiAction::StartTour(self.radius_m));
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
        });
        action
    }

    fn show_sweep_progress(
        ui: &mut egui::Ui,
        p: &Palette,
        sweep: &RegionSweep,
        now: std::time::Instant,
        action: &mut Option<SweepUiAction>,
    ) {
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
            *action = Some(SweepUiAction::Cancel);
        }
    }

    fn show_tour_progress(ui: &mut egui::Ui, p: &Palette, tour: &RegionTour, now: std::time::Instant, action: &mut Option<SweepUiAction>) {
        match tour.status(now) {
            Some(TourStatus::Mapping { found }) => {
                ui.label(aurora_i18n::tr!("region-tour-mapping", found = found));
                widgets::progress(ui, p, "region_tour_progress", 0.0, ui.available_width(), "", None);
            }
            Some(status) => {
                let (baked, total) = match status {
                    TourStatus::Running { baked, total }
                    | TourStatus::Done { baked, total }
                    | TourStatus::TimedOut { baked, total }
                    | TourStatus::Cancelled { baked, total } => (baked, total),
                    TourStatus::Mapping { .. } => (0, 0),
                };
                ui.label(aurora_i18n::tr!("region-tour-progress", baked = baked, total = total));
                widgets::progress(ui, p, "region_tour_progress", status.fraction(), ui.available_width(), "", None);
            }
            None => {}
        }
        if let Some((name, phase_key)) = tour.current_label() {
            ui.add_space(4.0);
            ui.label(Self::current_line(&name, phase_key));
        }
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
            *action = Some(SweepUiAction::CancelTour);
        }
    }
}
