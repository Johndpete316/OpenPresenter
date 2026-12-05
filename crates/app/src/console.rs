//! The app is a Windows GUI program (`windows_subsystem = "windows"`), so Windows
//! gives it no console window. When it's started from a terminal (development,
//! `--help`, `--bench`, `--capture`), reattach to that terminal so printed output
//! and the stderr log still show there. Started from the Start menu or a shortcut
//! there is no parent console, and nothing appears.
#![allow(unsafe_code)] // one Win32 call; confined to `attach_parent`.

#[cfg(windows)]
pub fn attach_parent() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: AttachConsole takes a process id and has no pointer arguments; failure
    // (no parent console, or one already attached) is harmless and ignored.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
pub fn attach_parent() {}

/// A failure that ends the app, which the operator must see: logged, printed for a terminal, and
/// shown in a dialog, because a GUI program has no console to print to.
pub fn fatal(message: &str) {
    tracing::error!(%message, "couldn't start");
    crate::crash::flush_log();
    eprintln!("{message}");
    if std::env::var_os("OPENPRESENTER_NO_CRASH_DIALOG").is_none() {
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("OpenPresenter couldn't start")
            .set_description(message)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}
