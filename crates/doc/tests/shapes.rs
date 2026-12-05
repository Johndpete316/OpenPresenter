#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `.pro6` shapes and slide background images (structure from the public PP6 samples).

use std::path::PathBuf;

use doc::{Edit, Element, Fit, Shape, ShapePath};
use pretty_assertions::assert_eq;

fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/shapes_1920x1080.pro6")
}

fn load() -> (doc::Document, String) {
    let xml = std::fs::read_to_string(path()).unwrap();
    let d = doc::from_pro6(pro6::parse_str(&xml, &path()).unwrap());
    (d, xml)
}

fn shape(d: &doc::Document, i: usize) -> &Shape {
    match &d.groups[0].slides[0].elements[i] {
        Element::Pro6(p) => p.shape.as_ref().expect("shape read"),
        e => panic!("element {i} is {e:?}"),
    }
}

#[test]
fn shapes_are_read_for_drawing() {
    let (d, _) = load();
    let rect = shape(&d, 0);
    assert_eq!(rect.path, ShapePath::Rectangle);
    assert_eq!((rect.frame.x, rect.frame.width), (100.0, 400.0));
    assert_eq!(rect.opacity, 0.5);
    assert_eq!(rect.fill.unwrap().to_rgba8(), [255, 0, 0, 255]);
    let line = rect.stroke.unwrap();
    assert_eq!(
        (line.width, line.color.to_rgba8()),
        (20.0, [0, 0, 255, 255])
    );
    assert!(!rect.shadow);

    let tri = shape(&d, 1);
    match &tri.path {
        ShapePath::Bezier { points, closed } => {
            assert!(closed);
            assert_eq!(points.len(), 3);
            assert_eq!(points[1].point, (1300.0, 100.0));
        }
        p => panic!("{p:?}"),
    }
    assert!(tri.stroke.is_none(), "drawingStroke is false");
    assert!(tri.shadow);

    let circle = shape(&d, 2);
    assert_eq!(circle.path, ShapePath::Ellipse);
    assert!(circle.stroke.is_none(), "zero width: no line");
}

#[test]
fn background_cue_image_and_fill_scaled_images_are_read() {
    let (d, _) = load();
    let s = &d.groups[0].slides[1];
    let bg = s.background_image.as_ref().expect("background image");
    assert_eq!(bg.media.path, r"C:\Media\bg.jpg");
    assert_eq!(bg.fit, Fit::Fill);
    let band = s.images().next().expect("band is an image");
    assert_eq!(band.fit, Some(Fit::Fill));
    assert_eq!(band.media.path, r"C:\Media\band.jpg");
    assert!(d.groups[0].slides[0].background_image.is_none());
}

#[test]
fn untouched_file_writes_back_byte_identical() {
    let (d, xml) = load();
    assert_eq!(pro6::write_string(&doc::to_pro6(&d).unwrap()), xml);
    let opres = serde_json::to_string(&d).unwrap();
    let back: doc::Document = serde_json::from_str(&opres).unwrap();
    assert_eq!(back.groups, d.groups, "shapes survive the native format");
}

#[test]
fn removing_a_read_background_image_removes_the_cue() {
    let (mut d, xml) = load();
    assert!(xml.contains("backgroundMediaCue"));
    let e = Edit::SetBackgroundImage {
        group: 0,
        slide: 1,
        image: None,
    };
    let check = doc::check(&d, &e);
    e.apply(&mut d).unwrap();
    if let doc::Check::NeedsNative { slides, .. } = check {
        doc::mark_native(&mut d, &slides);
    }
    let (out, _) = doc::export_pro6(&d, doc::ExportChoice::DropUnsupported).unwrap();
    let written = pro6::write_string(&out);
    assert!(!written.contains("backgroundMediaCue"));
    assert!(written.contains("band.jpg"), "the rest stays");
}

/// A `.opres` saved before background cues and shapes were read (no
/// `pro6_background`, no `shape`): opening it shows them, and saving it back to
/// `.pro6` keeps the cue.
#[test]
fn older_opres_files_get_the_background_and_shapes_and_keep_the_cue() {
    let (d, xml) = load();
    let mut v = serde_json::to_value(&d).unwrap();
    for s in v["groups"][0]["slides"].as_array_mut().unwrap() {
        let s = s.as_object_mut().unwrap();
        s.remove("background_image");
        s.remove("pro6_background");
        for e in s["elements"].as_array_mut().unwrap() {
            if e["type"] == "pro6" {
                e.as_object_mut().unwrap().remove("shape");
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("op-legacy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("old.opres");
    std::fs::write(&file, serde_json::to_vec(&v).unwrap()).unwrap();
    let old = doc::load(&file).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(old.groups, d.groups, "filled in on load");
    assert_eq!(pro6::write_string(&doc::to_pro6(&old).unwrap()), xml);

    // The same file, as an older version could have left it: no background flag but a
    // picture of its own. The cue stays.
    let mut mixed = old.clone();
    let s = &mut mixed.groups[0].slides[1];
    s.pro6_background = false;
    s.background_image.as_mut().unwrap().media.path = "Media/other.png".into();
    assert!(pro6::write_string(&doc::to_pro6(&mixed).unwrap()).contains("backgroundMediaCue"));
}

#[test]
fn background_scale_code_0_stretches() {
    let xml = std::fs::read_to_string(path()).unwrap().replacen(
        r#"scaleBehavior="3" manufactureURL"#,
        r#"scaleBehavior="0" manufactureURL"#,
        1,
    );
    let d = doc::from_pro6(pro6::parse_str(&xml, &path()).unwrap());
    assert_eq!(
        d.groups[0].slides[1].background_image.as_ref().unwrap().fit,
        Fit::Stretch
    );
}
