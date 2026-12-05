//! Slide background media (a slide's video). **Sketch: not verified against a real
//! PP6 6 file with a video, and not wired into loading or saving yet.**
//!
//! What it is based on (2026-12-05):
//! - A PP6 6 file with a slide *image* background (build 6016, Windows; the MIT-licensed
//!   "v6 - Feature Test.pro6" sample in github.com/ChrisMBarr/ProPresenter-Parser). The
//!   cue is **not** in the slide's `cues` array, as PLAN.md guessed, but a direct child
//!   of `RVDisplaySlide`:
//!   `<RVMediaCue UUID=".." displayName="ImageSample1.jpg" actionType="0" enabled="1"
//!   timeStamp="0" delayTime="0" tags="" nextCueUUID="00000000-..." behavior="1"
//!   alignment="4" dateAdded="" rvXMLIvarName="backgroundMediaCue">` holding an
//!   `<RVImageElement rvXMLIvarName="element" .. source="C%3A%5C..%5CImageSample1.jpg">`
//!   (the Windows path, percent-encoded) with `position`, `shadow`, `stroke` and
//!   `effects` children.
//! - A PP5 file with a slide video (same sample repo): an `RVMediaCue` with
//!   `elementClassName="RVVideoElement"` whose element carries `audioVolume="1"
//!   inPoint="0" outPoint="11992" playRate="1" playbackBehavior="1" timeScale="600"
//!   endPoint="11992"`, `scaleBehavior="3"` and picture settings (`brightness`,
//!   `contrast`, `saturation`, `hue`). Points are in `timeScale` units (11992 / 600 =
//!   20 s).
//!
//! Assumed until a real church file confirms it: PP6 writes a video the same way as the
//! image (`backgroundMediaCue` holding an `RVVideoElement rvXMLIvarName="element"`) with
//! the PP5 video attributes. Still unknown: the `playbackBehavior` codes (assumed 0 stop,
//! 1 loop, 2 next, from PP's "Stop / Loop / Next" menu), `behavior` on the cue,
//! `scaleBehavior` codes (3 seen for fill on both), picture value ranges, and whether
//! PP6 also needs a timeline entry or the media in the playlist's resources.

use crate::model::Slide;
use crate::raw::{RawElement, RawNode};

const IVAR: &str = "backgroundMediaCue";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Image,
    /// Audio or something not met yet (element name kept in [`BackgroundMedia::element`]).
    Other,
}

/// What a slide's `backgroundMediaCue` says, as far as it is understood.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundMedia {
    pub kind: MediaKind,
    /// The element's name (`RVVideoElement`, `RVImageElement`, ...).
    pub element: String,
    /// The file, decoded (`%XX` and a `file://` prefix removed).
    pub path: String,
    pub enabled: bool,
    /// Video only; `None` when missing or unreadable.
    pub volume: Option<f64>,
    /// Seconds (`inPoint` / `timeScale`).
    pub in_point: Option<f64>,
    pub out_point: Option<f64>,
    /// Raw `playbackBehavior` (meaning unverified, see the module docs).
    pub playback_behavior: Option<i64>,
    /// Raw `scaleBehavior`.
    pub scale_behavior: Option<i64>,
    /// `flippedHorizontally` / `flippedVertically` (images).
    pub flip_h: bool,
    pub flip_v: bool,
}

/// The end setting as PP is assumed to store it (`playbackBehavior`). Unverified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackBehavior {
    Stop = 0,
    Loop = 1,
    Next = 2,
}

/// What to write for a slide's video.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoCue {
    /// A file path as PP6 on Windows expects it (`C:\...`); written percent-encoded.
    pub path: String,
    pub volume: f64,
    pub playback: PlaybackBehavior,
}

impl Slide {
    /// The slide's `backgroundMediaCue`, if it has one.
    pub fn background_media(&self) -> Option<BackgroundMedia> {
        let cue = self.extra.find_ivar(IVAR)?;
        let el = cue
            .elements()
            .map(|(_, e)| e)
            .find(|e| e.ivar_name() == Some("element"))?;
        let attr = |e: &RawElement, n: &str| {
            e.attr(n)
                .and_then(|a| a.value().ok())
                .map(|v| v.trim().to_owned())
        };
        let num = |n: &str| {
            attr(el, n)
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite())
        };
        let int = |n: &str| attr(el, n).and_then(|v| v.parse::<i64>().ok());
        let kind = match el.name.as_str() {
            "RVVideoElement" => MediaKind::Video,
            "RVImageElement" => MediaKind::Image,
            _ => MediaKind::Other,
        };
        let scale = num("timeScale").filter(|s| *s > 0.0);
        let secs = |n: &str| Some(num(n)? / scale?);
        let mut path = percent_decode(&attr(el, "source").unwrap_or_default());
        if let Some(p) = path.strip_prefix("file://localhost") {
            path = p.to_owned();
        } else if let Some(p) = path.strip_prefix("file://") {
            path = p.to_owned();
        }
        Some(BackgroundMedia {
            kind,
            element: el.name.clone(),
            path,
            enabled: !matches!(attr(cue, "enabled").as_deref(), Some("0" | "false")),
            volume: num("audioVolume"),
            in_point: secs("inPoint"),
            out_point: secs("outPoint"),
            playback_behavior: int("playbackBehavior"),
            scale_behavior: int("scaleBehavior"),
            flip_h: matches!(
                attr(el, "flippedHorizontally").as_deref(),
                Some("1" | "true")
            ),
            flip_v: matches!(attr(el, "flippedVertically").as_deref(), Some("1" | "true")),
        })
    }

    /// Set or remove the slide's background video. An existing video cue keeps its
    /// UUIDs and every attribute not set here; anything else in the slot (an image) is
    /// replaced. Unverified format: see the module docs. Not called by the app yet.
    pub fn set_background_video(&mut self, video: Option<&VideoCue>) {
        let pos = self
            .extra
            .element
            .children
            .iter()
            .position(|n| matches!(n, RawNode::Element(e) if e.ivar_name() == Some(IVAR)));
        let Some(v) = video else {
            if let Some(p) = pos {
                // With the indentation before it.
                // Only when nothing typed (`displayElements`) sits between them.
                let from = match p.checked_sub(1).map(|q| &self.extra.element.children[q]) {
                    Some(RawNode::Text(t))
                        if t.trim().is_empty()
                            && self.combined_index(p - 1) + 1 == self.combined_index(p) =>
                    {
                        p - 1
                    }
                    _ => p,
                };
                self.remove_raw_children(from..p + 1);
            }
            return;
        };
        let children = &mut self.extra.element.children;
        let name = v.path.rsplit(['/', '\\']).next().unwrap_or(&v.path);
        let source = percent_encode(&v.path);
        let volume = crate::write::fmt_f64(v.volume.clamp(0.0, 1.0));
        let playback = (v.playback as i64).to_string();
        let existing = pos.and_then(|p| match &mut children[p] {
            RawNode::Element(cue) => cue.children.iter_mut().find_map(|n| match n {
                RawNode::Element(e) if e.name == "RVVideoElement" => Some(e),
                _ => None,
            }),
            _ => None,
        });
        if let Some(el) = existing {
            el.set_attr("displayName", name);
            el.set_attr("source", &source);
            el.set_attr("audioVolume", &volume);
            el.set_attr("playbackBehavior", &playback);
            if let Some(RawNode::Element(cue)) = pos.map(|p| &mut children[p]) {
                cue.set_attr("displayName", name);
            }
            return;
        }
        let uuid = crate::ops::new_uuid();
        let mut cue = RawElement::new(
            "RVMediaCue",
            &[
                ("UUID", uuid.as_str()),
                ("displayName", name),
                ("actionType", "0"),
                ("enabled", "1"),
                ("timeStamp", "0"),
                ("delayTime", "0"),
                ("tags", ""),
                ("nextCueUUID", "00000000-0000-0000-0000-000000000000"),
                ("behavior", "1"),
                ("alignment", "4"),
                ("dateAdded", ""),
                ("rvXMLIvarName", IVAR),
            ],
        );
        // The element's UUID is the cue's in lower case in the image sample.
        let lower = uuid.to_ascii_lowercase();
        let mut el = RawElement::new(
            "RVVideoElement",
            &[
                ("rvXMLIvarName", "element"),
                ("displayName", name),
                ("UUID", lower.as_str()),
                ("displayDelay", "0"),
                ("locked", "0"),
                ("persistent", "0"),
                ("typeID", "0"),
                ("fromTemplate", "0"),
                ("bezelRadius", "0"),
                ("drawingFill", "0"),
                ("drawingShadow", "0"),
                ("drawingStroke", "0"),
                ("fillColor", "1 1 1 1"),
                ("rotation", "0"),
                ("source", source.as_str()),
                ("flippedHorizontally", "false"),
                ("flippedVertically", "false"),
                ("scaleBehavior", "3"),
                ("manufactureURL", ""),
                ("manufactureName", ""),
                ("format", ""),
                ("scaleSize", "{1.0, 1.0}"),
                ("imageOffset", "{0.0, 0.0}"),
                ("audioVolume", volume.as_str()),
                ("playRate", "1"),
                ("playbackBehavior", playback.as_str()),
                // In/out points are left out: PP is assumed to use the whole file
                // without them (needs checking; PP5 wrote them with `timeScale`).
            ],
        );
        let mut position = RawElement::new("RVRect3D", &[("rvXMLIvarName", "position")]);
        position.set_text("{0 0 0 0 0}");
        let mut shadow = RawElement::new("shadow", &[("rvXMLIvarName", "shadow")]);
        shadow.set_text("0|0 0 0 0|{0, 0}");
        el.children = vec![
            RawNode::Element(position),
            RawNode::Element(shadow),
            RawNode::Element(RawElement::new("array", &[("rvXMLIvarName", "effects")])),
        ];
        el.self_closing = false;
        cue.children = vec![RawNode::Element(el)];
        cue.self_closing = false;
        match pos {
            Some(p) => children[p] = RawNode::Element(cue),
            None => {
                // Right after `cues` (so before `displayElements`), as in the sample,
                // indented like it.
                let cues = children.iter().position(
                    |n| matches!(n, RawNode::Element(e) if e.ivar_name() == Some("cues")),
                );
                let (at, indent) = match cues {
                    Some(c) => {
                        let indent = match c.checked_sub(1).map(|q| &children[q]) {
                            Some(RawNode::Text(t)) if t.trim().is_empty() => Some(t.clone()),
                            _ => None,
                        };
                        (c + 1, indent)
                    }
                    None => (0, None),
                };
                let mut new: Vec<RawNode> = indent.into_iter().map(RawNode::Text).collect();
                new.push(RawNode::Element(cue));
                self.insert_raw_children(at, new);
            }
        }
    }

    /// Where raw child `j` sits among all children (raw and typed), for `typed_slots`.
    fn combined_index(&self, j: usize) -> usize {
        let mut raw = 0;
        let mut i = 0;
        loop {
            if !self.extra.typed_slots.iter().any(|(s, _)| *s == i) {
                if raw == j {
                    return i;
                }
                raw += 1;
            }
            i += 1;
        }
    }

    /// Insert raw children before raw child `at`, keeping the typed children
    /// (`displayElements`) where they were relative to the raw ones.
    fn insert_raw_children(&mut self, at: usize, nodes: Vec<RawNode>) {
        let ci = self.combined_index(at);
        let n = nodes.len();
        for (s, _) in &mut self.extra.typed_slots {
            if *s >= ci {
                *s += n;
            }
        }
        self.extra.element.children.splice(at..at, nodes);
        self.extra.element.self_closing = false;
    }

    fn remove_raw_children(&mut self, range: std::ops::Range<usize>) {
        let ci = self.combined_index(range.start);
        let n = range.len();
        for (s, _) in &mut self.extra.typed_slots {
            if *s > ci {
                *s -= n;
            }
        }
        self.extra.element.children.drain(range);
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Encode as the image sample does: `C:\a b\c.jpg` → `C%3A%5Ca%20b%5Cc.jpg`.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3 / 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A one-slide document, `media` placed where the image sample has it.
    fn doc(media: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<RVPresentationDocument height="1080" width="1920" docType="0" versionNumber="600" usedCount="0" backgroundColor="0 0 0 1" drawingBackgroundColor="false" CCLIDisplay="false" lastDateUsed="" selectedArrangementID="" category="Song" resourcesDirectory="" notes="" chordChartPath="" os="1" buildNumber="6016">
  <array rvXMLIvarName="groups">
    <RVSlideGrouping name="Verse" uuid="A1A1A1A1-0000-0000-0000-000000000000" color="0 0 0 0">
      <array rvXMLIvarName="slides">
        <RVDisplaySlide backgroundColor="0 0 0 1" highlightColor="" drawingBackgroundColor="false" enabled="true" hotKey="" label="" notes="" UUID="0B5E1D2A-3C4F-4A6B-9D8E-7F6A5B4C3D2E" chordChartPath="">
          <array rvXMLIvarName="cues" />{media}
          <array rvXMLIvarName="displayElements" />
        </RVDisplaySlide>
      </array>
    </RVSlideGrouping>
  </array>
  <array rvXMLIvarName="arrangements" />
</RVPresentationDocument>
"#
        )
    }

    const VIDEO: &str = r#"
          <RVMediaCue UUID="C0FFEE00-1234-4ABC-8DEF-0123456789AB" displayName="Waves.mp4" actionType="0" enabled="1" timeStamp="0" delayTime="0" tags="" nextCueUUID="00000000-0000-0000-0000-000000000000" behavior="1" alignment="4" dateAdded="" rvXMLIvarName="backgroundMediaCue">
            <RVVideoElement rvXMLIvarName="element" displayName="Waves.mp4" UUID="c0ffee00-1234-4abc-8def-0123456789ab" source="C%3A%5CMedia%5CMy%20Waves.mp4" scaleBehavior="3" audioVolume="0.5" inPoint="0" outPoint="11992" timeScale="600" playRate="1" playbackBehavior="1">
              <RVRect3D rvXMLIvarName="position">{0 0 0 0 0}</RVRect3D>
            </RVVideoElement>
          </RVMediaCue>"#;

    fn first(d: &mut crate::Document) -> &mut Slide {
        &mut d.groups.as_mut().unwrap().items[0]
            .slides
            .as_mut()
            .unwrap()
            .items[0]
    }

    fn parse(src: &str) -> crate::Document {
        crate::parse_str(src, Path::new("t.pro6")).unwrap()
    }

    #[test]
    fn reads_a_background_video() {
        let d = parse(&doc(VIDEO));
        let m = d.slides().next().unwrap().background_media().unwrap();
        assert_eq!(m.kind, MediaKind::Video);
        assert_eq!(m.path, r"C:\Media\My Waves.mp4");
        assert_eq!(m.volume, Some(0.5));
        assert_eq!(m.out_point, Some(11992.0 / 600.0));
        assert_eq!(m.playback_behavior, Some(1));
        assert!(m.enabled);
    }

    #[test]
    fn a_stray_percent_before_non_ascii_is_kept() {
        assert_eq!(percent_decode("100%礼拝.mp4"), "100%礼拝.mp4");
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("C%3A%5Cx"), r"C:\x");
    }

    #[test]
    fn removing_keeps_whitespace_before_display_elements() {
        // The cue right after `displayElements`, no whitespace between: the raw
        // child before the cue is the indentation before the typed array.
        let src = doc("").replace(
            "          <array rvXMLIvarName=\"displayElements\" />\n",
            &format!(
                "          <array rvXMLIvarName=\"displayElements\" />{}\n",
                VIDEO.trim_start()
            ),
        );
        let mut d = parse(&src);
        first(&mut d).set_background_video(None);
        let out = crate::write_string(&d);
        let expected = doc("");
        assert_eq!(out, expected);
    }

    #[test]
    fn untouched_video_round_trips_byte_exact() {
        let src = doc(VIDEO);
        let d = parse(&src);
        assert_eq!(crate::write_string(&d), src);
    }

    #[test]
    fn writes_reads_back_and_removes_a_video() {
        let mut d = parse(&doc(""));
        let slide = first(&mut d);
        assert!(slide.background_media().is_none());
        let cue = VideoCue {
            path: r"C:\Media\Intro clip.mp4".into(),
            volume: 0.8,
            playback: PlaybackBehavior::Next,
        };
        slide.set_background_video(Some(&cue));
        let out = crate::write_string(&d);
        assert!(
            out.contains(r#"source="C%3A%5CMedia%5CIntro%20clip.mp4""#),
            "{out}"
        );
        let cues = out.find("rvXMLIvarName=\"cues\"").unwrap();
        let media = out.find("backgroundMediaCue").unwrap();
        let elements = out.find("rvXMLIvarName=\"displayElements\"").unwrap();
        assert!(cues < media && media < elements, "placed as in the sample");
        let mut d = parse(&out);
        let slide = first(&mut d);
        let m = slide.background_media().unwrap();
        assert_eq!(m.path, cue.path);
        assert_eq!(m.volume, Some(0.8));
        assert_eq!(m.playback_behavior, Some(2));
        // Changing it keeps the cue's UUID.
        let before = crate::write_string(&d);
        let uuid = |s: &str| s[s.find("<RVMediaCue UUID=\"").unwrap() + 18..][..36].to_owned();
        let slide = first(&mut d);
        slide.set_background_video(Some(&VideoCue { volume: 0.2, ..cue }));
        let after = crate::write_string(&d);
        assert_eq!(uuid(&before), uuid(&after));
        assert!(after.contains(r#"audioVolume="0.2""#));
        let slide = first(&mut d);
        slide.set_background_video(None);
        assert!(slide.background_media().is_none());
        assert_eq!(crate::write_string(&d), doc(""));
    }
}
