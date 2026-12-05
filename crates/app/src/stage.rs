//! Stage display: a confidence monitor for the people on stage. A second egui window,
//! full screen on its own screen (off the taskbar, like the output) or in an ordinary
//! window, showing the live slide's text, the next slide, a clock, the slide timer and
//! the live slide's notes. It reads the same core snapshots as the operator window;
//! nothing on the show path waits for it.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::text::LayoutJob;
use egui::{Align, Color32, FontFamily, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use opcore::{ShowState, StageLayout};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::monitor::MonitorHandle;
use winit::window::{Fullscreen, Window, WindowId};

use crate::UserEvent;
use crate::displays::Screen;
use crate::error::OutputError;
use crate::operator::OperatorWindow;

pub struct StageWindow {
    pub win: OperatorWindow,
    /// The screen it fills (`None` = an ordinary window).
    pub screen: Option<Screen>,
}

impl StageWindow {
    /// Full screen on `on`, or an ordinary window when `on` is `None`.
    pub fn create(
        el: &ActiveEventLoop,
        on: Option<(Screen, MonitorHandle)>,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Result<StageWindow, OutputError> {
        let mut attrs = crate::with_icon(Window::default_attributes())
            .with_title("OpenPresenter Stage Display");
        attrs = match &on {
            // Don't take the keyboard from the operator window when it opens.
            Some((_, m)) => attrs
                .with_active(false)
                .with_decorations(false)
                .with_fullscreen(Some(Fullscreen::Borderless(Some(m.clone())))),
            None => attrs.with_inner_size(winit::dpi::LogicalSize::new(960.0, 540.0)),
        };
        // Like the output: the full-screen stage display is part of the app, so it stays
        // off the taskbar. The windowed one stays on it so it can be found.
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows as _;
            attrs = attrs.with_skip_taskbar(on.is_some());
        }
        let win = OperatorWindow::create_with(el, attrs, move |delay| {
            let _ = proxy.send_event(UserEvent::StageRepaint(delay));
        })?;
        if on.is_some() {
            win.window.set_cursor_visible(false);
        }
        let screen = on.map(|(s, _)| s);
        tracing::info!(screen = ?screen.as_ref().map(Screen::name), "stage display open");
        Ok(StageWindow { win, screen })
    }

    pub fn id(&self) -> WindowId {
        self.win.window.id()
    }

    pub fn destroy(mut self) {
        self.win.destroy();
        tracing::info!("stage display closed");
    }
}

/// One slide as the stage display shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct StageSlide {
    /// Group name ("Chorus"), else the slide's label.
    pub label: String,
    pub color: Option<Color32>,
    pub text: String,
    /// The presentation's title, when it isn't the live one (the next song).
    pub other_presentation: Option<String>,
}

/// Everything the stage display draws, worked out from a snapshot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StageView {
    pub current: Option<StageSlide>,
    pub next: Option<StageSlide>,
    pub notes: String,
    /// Time until the slide timer changes the slide.
    pub timer: Option<Duration>,
    /// Why the audience sees no text right now, if it doesn't.
    pub status: Option<&'static str>,
}

fn slide_at(d: &doc::Document, group: usize, slide: usize) -> Option<(&doc::Group, &doc::Slide)> {
    let g = d.groups.get(group)?;
    Some((g, g.slides.get(slide)?))
}

/// The slide at `flat` (all slides in natural order) and its group.
fn slide_flat(d: &doc::Document, flat: usize) -> Option<(&doc::Group, &doc::Slide)> {
    d.groups
        .iter()
        .flat_map(|g| g.slides.iter().map(move |s| (g, s)))
        .nth(flat)
}

fn stage_slide(g: &doc::Group, s: &doc::Slide, other: Option<&Path>) -> StageSlide {
    let label = if !g.name.trim().is_empty() {
        g.name.trim().to_owned()
    } else {
        s.label.trim().to_owned()
    };
    StageSlide {
        label,
        color: g
            .color
            .filter(|c| c.a > 0.0)
            .map(|c| crate::ui::color32(Some(c))),
        text: s.plain_text().trim().to_owned(),
        other_presentation: other.map(crate::ui::title),
    }
}

impl StageView {
    pub fn from_show(show: &ShowState, now: Instant) -> StageView {
        let mut v = StageView::default();
        if let Some(l) = &show.live
            && let Some((g, s)) = slide_at(&l.doc, l.slide.group, l.slide.slide)
        {
            v.current = Some(stage_slide(g, s, None));
            v.notes = s.notes.trim().to_owned();
        }
        if let Some((path, d, _pos, flat)) = show.next_slide()
            && let Some((g, s)) = slide_flat(&d, flat)
        {
            let other = (!show.is_live(&path)).then_some(path.as_path());
            v.next = Some(stage_slide(g, s, other));
        }
        v.timer = show
            .looping
            .as_ref()
            .and_then(|l| l.next_at)
            .map(|at| at.saturating_duration_since(now));
        v.status = if !show.output_enabled {
            Some("OUTPUT OFF")
        } else if show.blanked {
            Some("BLANK")
        } else if show.frozen {
            Some("FROZEN")
        } else if show.live.is_some() && !show.text_visible {
            Some("TEXT CLEARED")
        } else {
            None
        };
        v
    }
}

/// "10:42 AM" or "10:42".
pub fn clock_text(hour: i8, minute: i8, h24: bool) -> String {
    if h24 {
        format!("{hour:02}:{minute:02}")
    } else {
        let h = match hour % 12 {
            0 => 12,
            h => h,
        };
        let ampm = if hour < 12 { "AM" } else { "PM" };
        format!("{h}:{minute:02} {ampm}")
    }
}

fn local_clock(h24: bool) -> String {
    let now = jiff::ZonedDateTime::now();
    clock_text(now.hour(), now.minute(), h24)
}

/// "0:08" / "1:30" for the slide timer (rounded up, so it never shows 0:00 early).
pub fn countdown_text(d: Duration) -> String {
    let s = d.as_secs() + u64::from(d.subsec_nanos() > 0);
    format!("{}:{:02}", s / 60, s % 60)
}

const NEXT_COLOR: Color32 = Color32::from_rgb(255, 214, 102);
const LABEL_COLOR: Color32 = Color32::from_gray(150);
const RULE: Color32 = Color32::from_gray(55);

/// Draw the stage display.
pub fn draw(ui: &mut egui::Ui, view: &StageView, layout: &StageLayout) {
    let full = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(full, 0.0, Color32::BLACK);
    let m = (full.height() * 0.02).clamp(8.0, 32.0);
    let mut area = full.shrink(m);
    let small = (full.height() * 0.045).clamp(14.0, 48.0);

    // Top bar: clock, slide timer, status.
    if layout.clock || layout.slide_timer || layout.status {
        let bar_h = small * 1.6;
        let bar = Rect::from_min_size(area.min, Vec2::new(area.width(), bar_h));
        area.min.y += bar_h + m * 0.5;
        if layout.clock {
            p.text(
                bar.left_center(),
                egui::Align2::LEFT_CENTER,
                local_clock(layout.clock_24h),
                FontId::new(small * 1.3, FontFamily::Proportional),
                Color32::WHITE,
            );
        }
        if layout.slide_timer
            && let Some(t) = view.timer
        {
            p.text(
                bar.center(),
                egui::Align2::CENTER_CENTER,
                format!("{} {}", crate::theme::icon::TIMER, countdown_text(t)),
                FontId::new(small * 1.1, FontFamily::Proportional),
                Color32::from_rgb(120, 220, 170),
            );
        }
        if layout.status
            && let Some(s) = view.status
        {
            let galley = p.layout_no_wrap(
                s.to_owned(),
                FontId::new(small * 0.8, FontFamily::Proportional),
                Color32::WHITE,
            );
            let pad = Vec2::new(small * 0.5, small * 0.2);
            let r = Rect::from_min_size(
                Pos2::new(
                    bar.right() - galley.size().x - pad.x * 2.0,
                    bar.center().y - galley.size().y / 2.0 - pad.y,
                ),
                galley.size() + pad * 2.0,
            );
            p.rect_filled(r, 4.0, Color32::from_rgb(200, 40, 40));
            p.galley(r.min + pad, galley, Color32::WHITE);
        }
        p.hline(
            area.x_range(),
            area.min.y - m * 0.25,
            Stroke::new(1.0, RULE),
        );
    }

    // Notes strip at the bottom (only when the live slide has notes).
    if layout.notes && !view.notes.is_empty() {
        let h = (area.height() * 0.2).max(small * 2.0);
        let r = Rect::from_min_max(Pos2::new(area.left(), area.bottom() - h), area.max);
        area.max.y = r.top() - m * 0.5;
        p.hline(area.x_range(), r.top() - m * 0.25, Stroke::new(1.0, RULE));
        let inner = r.shrink2(Vec2::new(0.0, m * 0.25));
        let galley = fit(
            &p,
            &view.notes,
            inner.size(),
            small,
            Align::LEFT,
            Color32::from_gray(210),
        );
        p.galley(inner.min, galley, Color32::WHITE);
    }

    let share = layout.next_share.clamp(0.2, 0.6);
    let (cur_rect, next_rect) = match (layout.current, layout.next) {
        (true, true) => {
            let split = area.top() + area.height() * (1.0 - share);
            (
                Some(Rect::from_min_max(
                    area.min,
                    Pos2::new(area.right(), split - m * 0.5),
                )),
                Some(Rect::from_min_max(
                    Pos2::new(area.left(), split + m * 0.5),
                    area.max,
                )),
            )
        }
        (true, false) => (Some(area), None),
        (false, true) => (None, Some(area)),
        (false, false) => (None, None),
    };
    if let (Some(_), Some(n)) = (cur_rect, next_rect) {
        p.hline(n.x_range(), n.top() - m * 0.5, Stroke::new(1.0, RULE));
    }
    if let Some(r) = cur_rect {
        slide_block(
            &p,
            r,
            view.current.as_ref(),
            "",
            Color32::WHITE,
            small,
            layout.text_size,
            "No slide live",
        );
    }
    if let Some(r) = next_rect {
        slide_block(
            &p,
            r,
            view.next.as_ref(),
            "NEXT",
            NEXT_COLOR,
            small,
            layout.text_size * 0.8,
            "End of the playlist",
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn slide_block(
    p: &egui::Painter,
    r: Rect,
    slide: Option<&StageSlide>,
    prefix: &str,
    color: Color32,
    small: f32,
    max_size: f32,
    empty: &str,
) {
    let label_font = FontId::new(small * 0.75, FontFamily::Proportional);
    let mut body = r;
    let mut label = prefix.to_owned();
    if let Some(s) = slide {
        if let Some(t) = &s.other_presentation {
            if !label.is_empty() {
                label.push_str(" · ");
            }
            label.push_str(t);
        }
        if !s.label.is_empty() {
            if !label.is_empty() {
                label.push_str(" · ");
            }
            label.push_str(&s.label.to_uppercase());
        }
    }
    if !label.is_empty() {
        let lh = small * 1.1;
        let mut x = r.left();
        if let Some(c) = slide.and_then(|s| s.color) {
            let chip = Rect::from_min_size(
                Pos2::new(x, r.top() + lh * 0.2),
                Vec2::new(lh * 0.35, lh * 0.6),
            );
            p.rect(chip, 2.0, c, Stroke::NONE, StrokeKind::Inside);
            x = chip.right() + lh * 0.3;
        }
        p.text(
            Pos2::new(x, r.top() + lh * 0.5),
            egui::Align2::LEFT_CENTER,
            label,
            label_font,
            LABEL_COLOR,
        );
        body.min.y += lh;
    }
    let (text, color) = match slide {
        Some(s) if !s.text.is_empty() => (s.text.as_str(), color),
        Some(_) => ("(no text)", Color32::from_gray(90)),
        None => (empty, Color32::from_gray(90)),
    };
    let galley = fit(p, text, body.size(), max_size, Align::Center, color);
    let pos = Pos2::new(body.center().x, body.center().y - galley.size().y / 2.0);
    p.galley(pos, galley, color);
}

/// Lay out `text` at the largest size up to `max` (points) that fits `size`.
fn fit(
    p: &egui::Painter,
    text: &str,
    size: Vec2,
    max: f32,
    halign: Align,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let job = |pt: f32| {
        let mut j = LayoutJob::simple(
            text.to_owned(),
            FontId::new(pt, FontFamily::Proportional),
            color,
            size.x.max(10.0),
        );
        j.halign = halign;
        j
    };
    let fits = |g: &egui::Galley| g.size().y <= size.y && g.size().x <= size.x + 1.0;
    let (mut lo, mut hi) = (8.0_f32, max.max(8.0));
    let top = p.layout_job(job(hi));
    if fits(&top) {
        return top;
    }
    for _ in 0..8 {
        let mid = (lo + hi) / 2.0;
        if fits(&p.layout_job(job(mid))) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    p.layout_job(job(lo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_formats() {
        assert_eq!(clock_text(0, 5, false), "12:05 AM");
        assert_eq!(clock_text(12, 0, false), "12:00 PM");
        assert_eq!(clock_text(15, 30, false), "3:30 PM");
        assert_eq!(clock_text(9, 7, true), "09:07");
    }

    #[test]
    fn countdown_rounds_up() {
        assert_eq!(countdown_text(Duration::from_millis(7_200)), "0:08");
        assert_eq!(countdown_text(Duration::from_secs(90)), "1:30");
        assert_eq!(countdown_text(Duration::ZERO), "0:00");
    }
}
