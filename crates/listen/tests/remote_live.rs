//! oplisten against OpenPresenter's real phone remote server (core actor + web crate,
//! as in the app): reading the live slide, auto-advancing, and refusing to advance
//! when the operator already moved or the output is blanked.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use listen::engine::LiveSlide;
use listen::remote::{AdvanceReq, Remote, advance};
use opcore::{Command, CoreConfig};
use web::{Images, WebConfig, WebRemote};

fn wait_for(
    r: &mut Remote,
    what: &str,
    ok: impl Fn(&Option<LiveSlide>) -> bool,
) -> Option<LiveSlide> {
    let start = Instant::now();
    loop {
        let l = r.live().unwrap();
        if ok(&l) {
            return l;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}: {l:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn reads_and_advances_through_the_phone_remote() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let song = fixtures.join("song_1024x768.pro6");
    let (core, _) = opcore::spawn(CoreConfig::default()).unwrap();
    let remote = WebRemote::start(
        core.clone(),
        core.subscribe(None),
        &WebConfig {
            bind: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            port: 0,
            pin_length: 4,
        },
        Images::default(),
    )
    .unwrap();
    let mut r = Remote::new(remote.url(), &remote.pin());
    r.login().unwrap();
    core.send(Command::GoTo {
        presentation: song,
        position: 0,
    });
    let l = wait_for(&mut r, "slide 1", |l| {
        l.as_ref().is_some_and(|l| l.position == 1)
    })
    .unwrap();
    println!("{l:?}");
    assert!(l.next_known);
    let to = l.advance_target().expect("slide 2 has text");
    let req = AdvanceReq {
        id: l.id.clone(),
        title: l.title.clone(),
        from: 1,
        to,
    };
    assert_eq!(advance(&mut r, &req), (true, "advanced".into()));
    wait_for(&mut r, "the advance", |n| {
        n.as_ref().is_some_and(|n| n.position == to)
    });
    // A late request for the same move does nothing: the slide already changed.
    assert_eq!(
        advance(&mut r, &req),
        (false, "the operator already moved".into())
    );
    // Never while the output is blanked.
    core.send(Command::Blank(true));
    let l = wait_for(&mut r, "blank", |n| n.as_ref().is_some_and(|n| n.held)).unwrap();
    if let Some(next) = l.advance_target() {
        let req = AdvanceReq {
            id: l.id.clone(),
            title: l.title.clone(),
            from: l.position,
            to: next,
        };
        assert_eq!(
            advance(&mut r, &req),
            (false, "the output is frozen or blanked".into())
        );
    }
    let after = r.live().unwrap().unwrap();
    assert_eq!(after.position, to, "nothing moved");
    // A wrong PIN is refused, not retried.
    let mut bad = Remote::new(remote.url(), "x");
    assert!(bad.login().is_err());
}
