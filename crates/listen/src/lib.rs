//! oplisten: a stand-alone listener that records the piano feed and logs where it
//! would have advanced the slides. It is a separate program: it never runs inside
//! OpenPresenter and never sends it a command (it only reads the phone remote's
//! state, like a phone). See `docs/AUDIO-FOLLOW-PLAN.md`.

pub mod capture;
pub mod dsp;
pub mod engine;
pub mod follow;
pub mod output;
pub mod remote;
