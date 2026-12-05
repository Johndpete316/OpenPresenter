//! The screen pickers: the connected screens drawn in their real arrangement (like
//! Windows' display settings), sized to scale, with what each one is used for. Click a
//! screen to put the audience output or the stage display on it; hover for details.

use egui::{Color32, FontFamily, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use opcore::Settings;

use crate::displays::Screen;
use crate::ui::{SettingsTab, UiAction, UiState};

pub const AUDIENCE: Color32 = Color32::from_rgb(52, 168, 83);
pub const STAGE: Color32 = Color32::from_rgb(230, 140, 40);
const OPERATOR: Color32 = Color32::from_rgb(70, 110, 170);
const IDLE: Color32 = Color32::from_rgb(58, 58, 66);

/// Where things are right now (filled by the app each time the screens change or a
/// window opens or closes).
#[derive(Debug, Clone, Default)]
pub struct ScreenState {
    pub screens: Vec<Screen>,
    /// Screen (index) the operator window is on.
    pub operator: Option<usize>,
    /// Screen the audience output is on, when it is open.
    pub audience: Option<usize>,
    /// The output is on a stand-in screen: its saved one isn't connected.
    pub audience_fallback: bool,
    /// Screen the stage display fills, when it is open full screen.
    pub stage: Option<usize>,
    /// The stage display is open (full screen or in a window).
    pub stage_open: bool,
    /// The saved stage screen isn't connected.
    pub stage_missing: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Audience,
    Stage,
}

/// Draw the screens; returns the screen clicked, if one was.
fn map(ui: &mut egui::Ui, st: &ScreenState, pick: Pick, width: f32) -> Option<usize> {
    let screens = &st.screens;
    if screens.is_empty() {
        ui.label(RichText::new("No screens found.").weak());
        return None;
    }
    let min_x = screens.iter().map(|s| s.pos.0).min().unwrap_or(0) as f32;
    let min_y = screens.iter().map(|s| s.pos.1).min().unwrap_or(0) as f32;
    let max_x = screens
        .iter()
        .map(|s| s.pos.0 + s.size.0 as i32)
        .max()
        .unwrap_or(1) as f32;
    let max_y = screens
        .iter()
        .map(|s| s.pos.1 + s.size.1 as i32)
        .max()
        .unwrap_or(1) as f32;
    let (bw, bh) = ((max_x - min_x).max(1.0), (max_y - min_y).max(1.0));
    let max_h = 150.0;
    let scale = (width / bw).min(max_h / bh);
    let (resp, painter) = ui.allocate_painter(Vec2::new(width, bh * scale + 4.0), Sense::hover());
    let origin = Pos2::new(
        resp.rect.left() + (width - bw * scale) / 2.0,
        resp.rect.top() + 2.0,
    );
    let mut clicked = None;
    for s in screens {
        let r = Rect::from_min_size(
            origin
                + Vec2::new(
                    (s.pos.0 as f32 - min_x) * scale,
                    (s.pos.1 as f32 - min_y) * scale,
                ),
            Vec2::new(s.size.0 as f32 * scale, s.size.1 as f32 * scale),
        )
        .shrink(2.0);
        let is_audience = st.audience == Some(s.index);
        let is_stage = st.stage == Some(s.index);
        let is_operator = st.operator == Some(s.index);
        let mine = match pick {
            Pick::Audience => is_audience,
            Pick::Stage => is_stage,
        };
        // Why this screen can't be chosen here, if it can't.
        let blocked = if is_operator {
            Some("The operator window is on this screen, so it can't be covered.")
        } else if pick == Pick::Audience && is_stage {
            Some("The stage display uses this screen.")
        } else if pick == Pick::Stage && is_audience {
            Some("The audience output uses this screen.")
        } else {
            None
        };
        let id = ui.scope_id().with(("screen", pick as u8, s.index));
        let sense = if blocked.is_none() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let r_resp = ui.interact(r, id, sense);
        let fill = if is_audience {
            AUDIENCE
        } else if is_stage {
            STAGE
        } else if is_operator {
            OPERATOR
        } else {
            IDLE
        };
        let fill = if r_resp.hovered() && blocked.is_none() {
            fill.gamma_multiply(1.25)
        } else {
            fill
        };
        let stroke = if mine {
            Stroke::new(3.0, Color32::WHITE)
        } else if r_resp.hovered() && blocked.is_none() {
            Stroke::new(2.0, Color32::from_gray(200))
        } else {
            Stroke::new(1.0, Color32::from_gray(25))
        };
        painter.rect(r, 4.0, fill, stroke, StrokeKind::Inside);
        let p = painter.with_clip_rect(r.shrink(2.0));
        let big = (r.height() * 0.32).clamp(12.0, 34.0);
        p.text(
            Pos2::new(r.center().x, r.top() + r.height() * 0.32),
            egui::Align2::CENTER_CENTER,
            s.number.to_string(),
            FontId::new(big, FontFamily::Proportional),
            Color32::WHITE,
        );
        let small = (r.height() * 0.11).clamp(9.0, 13.0);
        p.text(
            Pos2::new(r.center().x, r.top() + r.height() * 0.6),
            egui::Align2::CENTER_CENTER,
            s.subtitle(),
            FontId::new(small, FontFamily::Proportional),
            Color32::from_gray(225),
        );
        let mut tags = Vec::new();
        if is_audience {
            tags.push("Audience");
        }
        if is_stage {
            tags.push("Stage");
        }
        if is_operator {
            tags.push("You are here");
        }
        if !tags.is_empty() {
            p.text(
                Pos2::new(r.center().x, r.top() + r.height() * 0.82),
                egui::Align2::CENTER_CENTER,
                tags.join(" · "),
                FontId::new(small, FontFamily::Proportional),
                Color32::WHITE,
            );
        }
        let mut tip = s.details(screens);
        tip.push_str("\n\n");
        tip.push_str(match (blocked, mine, pick) {
            (Some(why), _, _) => why,
            (None, true, Pick::Audience) => "The audience output is here.",
            (None, true, Pick::Stage) => "The stage display is here.",
            (None, false, Pick::Audience) => "Click to show the audience output here.",
            (None, false, Pick::Stage) => "Click to show the stage display here.",
        });
        if r_resp.on_hover_text(tip).clicked() {
            clicked = Some(s.index);
        }
    }
    clicked
}

fn screen_name(st: &ScreenState, index: Option<usize>) -> Option<String> {
    index
        .and_then(|i| st.screens.iter().find(|s| s.index == i))
        .map(Screen::name)
}

/// The audience output's screen: map, Automatic, and where it is now.
pub fn audience_picker(
    ui: &mut egui::Ui,
    st: &UiState,
    settings: &Settings,
    output_enabled: bool,
    actions: &mut Vec<UiAction>,
) {
    let s = &st.screens;
    if let Some(i) = map(ui, s, Pick::Audience, 380.0) {
        actions.push(UiAction::ChooseMonitor(Some(i)));
    }
    ui.horizontal(|ui| {
        let auto = settings.output.monitor_name.is_none();
        if ui
            .selectable_label(auto, "Automatic")
            .on_hover_text("Use a screen that isn't the main screen or the operator's")
            .clicked()
            && !auto
        {
            actions.push(UiAction::ChooseMonitor(None));
        }
        let now = match screen_name(s, s.audience) {
            Some(n) if s.audience_fallback => RichText::new(format!(
                "Its screen ({}) isn't connected: showing on {n} for now",
                settings
                    .output
                    .monitor_model
                    .as_deref()
                    .or(settings.output.monitor_name.as_deref())
                    .unwrap_or("?")
            ))
            .color(Color32::from_rgb(230, 180, 60)),
            Some(n) => RichText::new(format!("Showing on {n}")).weak(),
            None if output_enabled => {
                RichText::new("Not showing: no free screen").color(Color32::from_rgb(230, 180, 60))
            }
            None => RichText::new("Output is off").weak(),
        };
        ui.label(now.small());
    });
}

/// The stage display: on/off, its screen, and windowed.
pub fn stage_picker(
    ui: &mut egui::Ui,
    st: &mut UiState,
    settings: &Settings,
    actions: &mut Vec<UiAction>,
    with_layout_link: bool,
) {
    let stage = &settings.stage;
    ui.horizontal(|ui| {
        let mut on = stage.enabled;
        if ui
            .checkbox(&mut on, "Show the stage display")
            .on_hover_text("A confidence monitor for the people on stage: the live slide, the next slide, a clock and the slide notes")
            .changed()
        {
            actions.push(UiAction::StageEnable(on));
        }
        if with_layout_link && ui.small_button("Layout…").clicked() {
            st.settings_open = true;
            st.settings_tab = SettingsTab::Stage;
        }
    });
    if let Some(i) = map(ui, &st.screens, Pick::Stage, 380.0) {
        actions.push(UiAction::StageScreen(i));
    }
    let mut windowed = stage.windowed;
    if ui
        .checkbox(&mut windowed, "In a window instead of full screen")
        .on_hover_text("To try it out with one screen, or to place it by hand")
        .changed()
    {
        actions.push(UiAction::StageWindowed(windowed));
    }
    let s = &st.screens;
    let status = if !stage.enabled {
        RichText::new("Stage display is off").weak()
    } else if stage.windowed && s.stage_open {
        RichText::new("Showing in a window").weak()
    } else if let Some(n) = screen_name(s, s.stage) {
        RichText::new(format!("Showing on {n}")).weak()
    } else if stage.monitor_name.is_none() {
        RichText::new("Click a screen above to show it there")
            .color(Color32::from_rgb(230, 180, 60))
    } else if s.stage_missing {
        RichText::new(format!(
            "Its screen ({}) isn't connected. It comes back when that screen is plugged in.",
            stage
                .monitor_model
                .as_deref()
                .or(stage.monitor_name.as_deref())
                .unwrap_or("?")
        ))
        .color(Color32::from_rgb(230, 180, 60))
    } else {
        RichText::new("Not showing").color(Color32::from_rgb(230, 180, 60))
    };
    ui.label(status.small());
}

/// Settings → Stage: the picker and what the stage display shows.
pub fn stage_settings(
    ui: &mut egui::Ui,
    st: &mut UiState,
    settings: &Settings,
    actions: &mut Vec<UiAction>,
) {
    ui.heading("Stage display");
    stage_picker(ui, st, settings, actions, false);
    ui.separator();
    ui.heading("Layout");
    let mut l = settings.stage.layout.clone();
    let before = l.clone();
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut l.current, "Current slide");
        ui.checkbox(&mut l.next, "Next slide");
        ui.checkbox(&mut l.notes, "Slide notes");
    });
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut l.clock, "Clock");
        ui.add_enabled(l.clock, egui::Checkbox::new(&mut l.clock_24h, "24-hour"));
        ui.checkbox(&mut l.slide_timer, "Slide timer countdown")
            .on_hover_text(
                "While slides advance on their timers, the time left on the current slide",
            );
        ui.checkbox(&mut l.status, "Warn when the audience sees no text")
            .on_hover_text("Shows TEXT CLEARED, BLANK, FROZEN or OUTPUT OFF in red");
    });
    ui.horizontal(|ui| {
        ui.label("Largest text size");
        ui.add(
            egui::Slider::new(&mut l.text_size, 24.0..=200.0)
                .step_by(1.0)
                .fixed_decimals(0)
                .suffix(" pt"),
        )
        .on_hover_text("Text shrinks below this to fit long slides");
    });
    ui.add_enabled_ui(l.current && l.next, |ui| {
        ui.horizontal(|ui| {
            ui.label("Next slide's share");
            let mut pct = (l.next_share * 100.0).round();
            if ui
                .add(
                    egui::Slider::new(&mut pct, 20.0..=60.0)
                        .step_by(1.0)
                        .fixed_decimals(0)
                        .suffix(" %"),
                )
                .on_hover_text("How much of the screen the next slide gets")
                .changed()
            {
                l.next_share = pct / 100.0;
            }
        });
    });
    if l != before {
        actions.push(UiAction::StageLayout(l));
    }
}
