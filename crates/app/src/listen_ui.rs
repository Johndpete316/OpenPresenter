//! Audio follow in the operator window: the toolbar's Listen and Auto buttons (with
//! the confidence), and Settings → Audio follow.

use std::time::Duration;

use egui::{Color32, RichText};
use opcore::Settings;

use crate::listen::{RunState, Status};
use crate::theme::{brand, icon, tool_button};
use crate::ui::{ListenAction, UiAction, UiState};

const OFF: Color32 = Color32::from_rgb(110, 110, 116);
const ON: Color32 = Color32::from_rgb(132, 96, 214);
const TROUBLE: Color32 = Color32::from_rgb(214, 150, 40);
const TRAINING: Color32 = Color32::from_rgb(46, 150, 120);
/// How long the Listen button lights up after a suggestion.
const PULSE: Duration = Duration::from_millis(1500);

fn pct(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

/// Listen and Auto (in a right-to-left layout: Auto is added first so it sits right).
pub fn toolbar(ui: &mut egui::Ui, st: &UiState, settings: &Settings, actions: &mut Vec<UiAction>) {
    let s = st.listen.as_ref();
    let k = &settings.keys;
    let auto_on = s.is_some_and(|s| s.auto);
    let threshold = s.map_or(settings.listen.threshold, |s| s.threshold);
    let auto = tool_button(
        ui,
        icon::LIGHTNING,
        "Auto",
        if auto_on { brand::ACCENT } else { OFF },
        auto_on,
        s.is_some(),
    )
    .on_hover_text(match s {
        None => "Auto-advance: start listening first.".to_owned(),
        Some(_) if auto_on => format!(
            "Auto-advance is ON: moves to the next verse when it's at least {} sure. Click to turn it off{}.",
            pct(threshold),
            key_hint(&k.listen_auto)
        ),
        Some(_) => format!(
            "Auto-advance is off: it only shows where it would advance. Click to advance on its own above {}{}.",
            pct(threshold),
            key_hint(&k.listen_auto)
        ),
    });
    if auto.clicked() {
        actions.push(UiAction::Listen(ListenAction::Auto(!auto_on)));
    }

    let pulse = s
        .and_then(|s| s.suggested.as_ref())
        .is_some_and(|(at, ..)| at.elapsed() < PULSE);
    if pulse {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    let (caption, disc) = match s {
        None => ("Listen".to_owned(), OFF),
        Some(s) => {
            let disc = if pulse { brand::ACCENT } else { ON };
            match &s.run {
                RunState::Failed(_) => ("Listen".to_owned(), TROUBLE),
                RunState::Restarting(_) => ("Restarting".to_owned(), TROUBLE),
                RunState::Starting => ("Starting".to_owned(), ON),
                RunState::Running if s.training => ("Training".to_owned(), TRAINING),
                RunState::Running => match (s.phase.as_str(), s.confidence) {
                    ("learning", _) => ("Learning".to_owned(), disc),
                    ("following", Some(c)) if settings.listen.show_confidence => (pct(c), disc),
                    _ => ("Listening".to_owned(), disc),
                },
            }
        }
    };
    let resp = tool_button(ui, icon::EAR, &caption, disc, s.is_some(), true)
        .on_hover_text("Audio follow: listens to the piano and follows the hymn");
    egui::Popup::menu(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(300.0);
            popup(ui, s, settings, actions);
        });
}

fn key_hint(keys: &[String]) -> String {
    keys.first().map(|k| format!(" ({k})")).unwrap_or_default()
}

fn popup(ui: &mut egui::Ui, s: Option<&Status>, settings: &Settings, actions: &mut Vec<UiAction>) {
    ui.label(RichText::new("Audio follow").strong());
    // Keep the level meter moving while this is open.
    ui.ctx().request_repaint_after(Duration::from_millis(250));
    let Some(s) = s else {
        ui.label(RichText::new("Not listening.").weak());
        if ui.button("Start listening").clicked() {
            actions.push(UiAction::Listen(ListenAction::Start));
        }
        return;
    };
    match &s.run {
        RunState::Starting => {
            ui.label("Starting…");
        }
        RunState::Restarting(why) => {
            ui.label(RichText::new(format!("Stopped ({why}); starting again…")).color(TROUBLE));
        }
        RunState::Failed(why) => {
            ui.label(RichText::new(format!("Not listening: {why}.")).color(TROUBLE));
        }
        RunState::Running => {
            let what = match s.phase.as_str() {
                "idle" => "Nothing live.".to_owned(),
                "learning" if s.training => format!("{}: relearning.", s.group),
                "learning" => format!("{}: learning (first time heard).", s.group),
                "waiting" => format!("{}: waiting for the music.", s.group),
                _ => match s.confidence {
                    Some(c) => format!("{}: following, {} sure.", s.group, pct(c)),
                    None => format!("{}: following.", s.group),
                },
            };
            ui.label(what);
            level_meter(ui, s.level_db);
        }
    }
    if let Some((at, conf, what)) = &s.suggested {
        ui.label(
            RichText::new(format!(
                "Last suggestion {} s ago at {}: {what}",
                at.elapsed().as_secs(),
                pct(*conf)
            ))
            .small()
            .weak(),
        );
    }
    ui.separator();
    let mut auto = s.auto;
    if ui
        .checkbox(&mut auto, "Advance automatically")
        .on_hover_text("Off: it only shows where it would advance.")
        .changed()
    {
        actions.push(UiAction::Listen(ListenAction::Auto(auto)));
    }
    threshold_slider(ui, settings, actions);
    let mut train = s.training;
    if ui
        .checkbox(&mut train, "Retrain this song")
        .on_hover_text(
            "For a song it follows badly: it stops following and relearns this song's verses \
             from scratch, then replaces what it had saved (the old ones are kept in \
             references\\_replaced). Turns itself off when the next song goes live.",
        )
        .changed()
    {
        actions.push(UiAction::Listen(ListenAction::Training(train)));
    }
    if s.training {
        ui.label(
            RichText::new("Retraining: no suggestions or auto-advance until the next song.")
                .small()
                .color(TRAINING),
        );
    }
    let mut show = settings.listen.show_confidence;
    if ui
        .checkbox(&mut show, "Show confidence on the toolbar")
        .changed()
    {
        let mut new = settings.listen.clone();
        new.show_confidence = show;
        actions.push(UiAction::Listen(ListenAction::Settings(Box::new(new))));
    }
    ui.separator();
    if ui.button("Stop listening").clicked() {
        actions.push(UiAction::Listen(ListenAction::Stop));
    }
    ui.label(
        RichText::new("Input, recordings and more: Settings → Audio follow.")
            .small()
            .weak(),
    );
}

fn level_meter(ui: &mut egui::Ui, db: f32) {
    // -60 dB .. 0 dB.
    let v = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Input").small());
        ui.add(
            egui::ProgressBar::new(v)
                .desired_width(180.0)
                .desired_height(8.0)
                .fill(if db > -3.0 {
                    Color32::from_rgb(214, 68, 58)
                } else {
                    Color32::from_rgb(52, 168, 83)
                }),
        );
        ui.label(RichText::new(format!("{db:.0} dB")).small().weak());
    })
    .response
    .on_hover_text("The piano's level as oplisten hears it (silence below about -55 dB).");
}

fn threshold_slider(ui: &mut egui::Ui, settings: &Settings, actions: &mut Vec<UiAction>) {
    let id = egui::Id::unique("listen-threshold");
    // While dragging, the slider shows its own value; it's saved when let go.
    let mut v: f32 = ui
        .data(|d| d.get_temp(id))
        .unwrap_or(settings.listen.threshold * 100.0);
    let r = ui
        .add(
            egui::Slider::new(&mut v, 50.0..=100.0)
                .step_by(1.0)
                .fixed_decimals(0)
                .suffix("%")
                .text("sure enough to advance"),
        )
        .on_hover_text(
            "How sure it must be to advance on its own. 95% is careful; 85-92% advances more often.",
        );
    if r.dragged() || r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, v));
    }
    if r.drag_stopped() || (r.changed() && !r.dragged()) {
        ui.data_mut(|d| d.remove::<f32>(id));
        let mut new = settings.listen.clone();
        new.threshold = v / 100.0;
        actions.push(UiAction::Listen(ListenAction::Settings(Box::new(new))));
    }
}

/// Settings → Audio follow.
pub fn settings(
    ui: &mut egui::Ui,
    st: &mut UiState,
    settings: &Settings,
    actions: &mut Vec<UiAction>,
) {
    let l = &settings.listen;
    let push = |actions: &mut Vec<UiAction>, f: &dyn Fn(&mut opcore::ListenSettings)| {
        let mut new = l.clone();
        f(&mut new);
        actions.push(UiAction::Listen(ListenAction::Settings(Box::new(new))));
    };
    ui.heading("Audio follow");
    ui.label(
        RichText::new(
            "Listens to the piano (a feed from the mixer) and follows each hymn. It learns a \
             verse the first time it hears it played, then shows where the next slide would \
             go, or advances on its own when Auto is on. It never moves onto a blank slide or \
             into the next item. Runs as a separate program (oplisten), so the show never \
             waits for it.",
        )
        .small()
        .weak(),
    );
    let mut on = l.enabled;
    if ui
        .checkbox(&mut on, "Enabled (Listen and Auto on the toolbar)")
        .changed()
    {
        push(actions, &|n| n.enabled = on);
    }
    if !l.enabled {
        return;
    }
    ui.add_space(6.0);
    let devices = st.listen_devices.clone();
    let (list, busy) = match devices.try_lock() {
        Ok(d) => (d.list.clone(), d.busy),
        Err(_) => (None, true),
    };
    if list.is_none() && !busy {
        crate::listen::refresh_devices(&devices, ui.ctx());
    }
    egui::Grid::new("listen-settings")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Input");
            ui.horizontal(|ui| {
                let shown = l.device.clone().unwrap_or_else(|| "System default".into());
                egui::ComboBox::from_id_salt("listen-device")
                    .selected_text(shown)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(l.device.is_none(), "System default")
                            .clicked()
                        {
                            push(actions, &|n| n.device = None);
                        }
                        if let Some(Ok(names)) = &list {
                            for name in names {
                                let sel = l.device.as_deref() == Some(name.as_str());
                                if ui.selectable_label(sel, name).clicked() {
                                    let name = name.clone();
                                    push(actions, &|n| n.device = Some(name.clone()));
                                }
                            }
                        }
                    });
                if busy {
                    ui.spinner();
                } else if ui.button("Refresh").clicked() {
                    crate::listen::refresh_devices(&devices, ui.ctx());
                }
            });
            ui.end_row();
            if let Some(Err(e)) = &list {
                ui.label("");
                ui.label(RichText::new(e).color(TROUBLE));
                ui.end_row();
            }
            ui.label("Channel");
            ui.horizontal(|ui| {
                let mut ch = l.channel;
                if ui
                    .add(egui::DragValue::new(&mut ch).range(0..=64))
                    .changed()
                {
                    push(actions, &|n| n.channel = ch);
                }
                ui.label(RichText::new("0 mixes all channels").small().weak());
            });
            ui.end_row();
            ui.label("Recordings");
            ui.horizontal(|ui| {
                let shown = l.folder.as_ref().map_or_else(
                    || "Documents\\OpenPresenter Listen".to_owned(),
                    |f| f.display().to_string(),
                );
                ui.label(RichText::new(shown).monospace());
                if ui.button("Choose…").clicked() {
                    actions.push(UiAction::Listen(ListenAction::ChooseFolder));
                }
                if l.folder.is_some() && ui.button("Default").clicked() {
                    push(actions, &|n| n.folder = None);
                }
            });
            ui.end_row();
        });
    ui.add_space(6.0);
    for (label, hover, get, set) in [
        (
            "Start listening when OpenPresenter starts",
            "",
            l.listen_on_start,
            (|n: &mut opcore::ListenSettings, v| n.listen_on_start = v) as fn(&mut _, bool),
        ),
        (
            "Auto-advance is on when listening starts",
            "Otherwise turn it on with the Auto button.",
            l.auto_on_start,
            |n, v| n.auto_on_start = v,
        ),
        (
            "Show confidence on the toolbar",
            "",
            l.show_confidence,
            |n, v| n.show_confidence = v,
        ),
        (
            "Keep recordings",
            "Each run's audio and log (for checking how it did, in Audacity).",
            l.keep_recordings,
            |n, v| n.keep_recordings = v,
        ),
        (
            "Remember what it learns",
            "Save the verses it learned, so next time it can follow them from the first verse.",
            l.learn,
            |n, v| n.learn = v,
        ),
    ] {
        let mut v = get;
        let r = ui.checkbox(&mut v, label);
        let r = if hover.is_empty() {
            r
        } else {
            r.on_hover_text(hover)
        };
        if r.changed() {
            push(actions, &|n| set(n, v));
        }
    }
    threshold_slider(ui, settings, actions);
    ui.add_space(6.0);
    ui.label(
        RichText::new(format!(
            "Input, channel, recordings and learning apply the next time listening starts. \
             The Auto key is {}.",
            settings
                .keys
                .listen_auto
                .first()
                .map_or("not set", String::as_str)
        ))
        .small()
        .weak(),
    );
}
