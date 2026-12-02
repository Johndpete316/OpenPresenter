//! Updates in the operator window: the toolbar button when one is available, the
//! update dialog, and the Updates section of Settings → General. The work itself is in
//! `update.rs`, run by `main.rs`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use egui::{Color32, RichText};
use opcore::{Settings, ShowState};

use crate::theme::{icon, tool_button};
use crate::ui::{UiAction, UiState};
use crate::update::Release;

#[derive(Debug, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading {
        release: Release,
        done: u64,
        total: u64,
    },
    /// `release`: what to try again with.
    Failed {
        message: String,
        release: Option<Release>,
    },
}

#[derive(Default)]
pub struct UpdateUi {
    pub status: Status,
    pub dialog_open: bool,
    /// Set to stop the download in progress.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl UpdateUi {
    /// The release on offer (found, downloading, or failed and can be tried again).
    pub fn release(&self) -> Option<&Release> {
        match &self.status {
            Status::Available(r) | Status::Downloading { release: r, .. } => Some(r),
            Status::Failed { release, .. } => release.as_ref(),
            _ => None,
        }
    }
}

/// The toolbar button, only while an update is on offer.
pub fn toolbar_button(ui: &mut egui::Ui, st: &mut UiState) {
    let Some(r) = st.update.release() else {
        return;
    };
    let label = match &st.update.status {
        Status::Downloading { done, total, .. } if *total > 0 => {
            format!("Update {}%", done * 100 / total)
        }
        _ => "Update".to_owned(),
    };
    let tip = format!(
        "OpenPresenter {} is available (this is {}). Click for details.",
        r.version,
        crate::VERSION
    );
    if tool_button(
        ui,
        icon::ARROW_DOWN,
        &label,
        Color32::from_rgb(52, 168, 83),
        st.update.dialog_open,
        true,
    )
    .on_hover_text(tip)
    .clicked()
    {
        st.update.dialog_open = true;
    }
}

/// The update dialog, while open.
pub fn dialog(
    ctx: &egui::Context,
    st: &mut UiState,
    show: &ShowState,
    actions: &mut Vec<UiAction>,
) {
    if !st.update.dialog_open {
        return;
    }
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("update-dialog")).show(ctx, |ui| {
        ui.set_width(440.0);
        match &st.update.status {
            Status::Idle => close = true,
            Status::Checking => {
                ui.heading("Checking for updates…");
                ui.spinner();
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            }
            Status::UpToDate => {
                ui.heading("OpenPresenter is up to date");
                ui.label(format!("You have the latest version, {}.", crate::VERSION));
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            }
            Status::Available(r) => {
                ui.heading(format!("OpenPresenter {} is available", r.version));
                ui.label(format!("This is {}.", crate::VERSION));
                notes(ui, r);
                ui.add_space(6.0);
                let live = show.output_enabled && show.live.is_some() && show.text_visible;
                let warning = if live {
                    "Something is on the screen now. OpenPresenter closes while the update \
                     installs (about a minute), so the projector goes dark. Best done outside \
                     a service."
                } else {
                    "OpenPresenter closes while the update installs (about a minute) and \
                     opens again by itself. Settings and playlists are kept."
                };
                ui.label(RichText::new(warning).color(if live {
                    Color32::from_rgb(240, 180, 60)
                } else {
                    ui.visuals().text_color()
                }));
                if r.installer_size > 0 {
                    ui.label(
                        RichText::new(format!("Download: {:.0} MB", mb(r.installer_size)))
                            .small()
                            .weak(),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new("Download and install").strong())
                        .clicked()
                    {
                        actions.push(UiAction::DownloadUpdate);
                    }
                    if ui.button("Later").clicked() {
                        close = true;
                    }
                });
            }
            Status::Downloading {
                release,
                done,
                total,
            } => {
                ui.heading(format!("Downloading OpenPresenter {}…", release.version));
                let frac = if *total > 0 {
                    *done as f32 / *total as f32
                } else {
                    0.0
                };
                ui.add(egui::ProgressBar::new(frac).show_percentage());
                ui.label(
                    RichText::new(format!("{:.1} of {:.1} MB", mb(*done), mb(*total)))
                        .small()
                        .weak(),
                );
                ui.label("The installer starts when the download is checked. You can keep working; the show isn't affected until then.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        actions.push(UiAction::CancelUpdate);
                    }
                    if ui.button("Hide").clicked() {
                        close = true;
                    }
                });
            }
            Status::Failed { message, release } => {
                ui.heading("Update didn't work");
                ui.label(message);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if release.is_some() && ui.button("Try again").clicked() {
                        actions.push(UiAction::DownloadUpdate);
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            }
        }
    });
    // Clicking outside or Escape hides it, unless a download is running (then it keeps
    // going in the background and the toolbar button shows its progress).
    if close || modal.should_close() {
        st.update.dialog_open = false;
    }
}

fn notes(ui: &mut egui::Ui, r: &Release) {
    if r.notes.is_empty() {
        return;
    }
    ui.add_space(6.0);
    egui::Frame::new()
        .fill(Color32::from_rgb(30, 30, 34))
        .inner_margin(8)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.label(RichText::new(&r.notes).small());
                });
        });
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// Settings → General → Updates.
pub fn settings_section(
    ui: &mut egui::Ui,
    st: &mut UiState,
    settings: &Settings,
    actions: &mut Vec<UiAction>,
) {
    ui.heading("Updates");
    let mut on = settings.updates.check_on_start;
    if ui
        .checkbox(&mut on, "Check for updates when OpenPresenter starts")
        .on_hover_text(
            "Asks GitHub for the newest release. Nothing is downloaded until you choose to update.",
        )
        .changed()
    {
        actions.push(UiAction::SetCheckUpdates(on));
    }
    ui.horizontal(|ui| {
        let busy = matches!(
            st.update.status,
            Status::Checking | Status::Downloading { .. }
        );
        if ui
            .add_enabled(!busy, egui::Button::new("Check now"))
            .clicked()
        {
            actions.push(UiAction::CheckForUpdates);
        }
        let status = match &st.update.status {
            Status::Idle => String::new(),
            Status::Checking => "Checking…".into(),
            Status::UpToDate => "Up to date.".into(),
            Status::Available(r) => format!("Version {} is available.", r.version),
            Status::Downloading { release, .. } => format!("Downloading {}…", release.version),
            Status::Failed { message, .. } => message.clone(),
        };
        ui.label(RichText::new(status).small());
        if st.update.release().is_some() && ui.button("Details…").clicked() {
            st.update.dialog_open = true;
        }
    });
}
