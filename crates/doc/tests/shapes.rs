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

/// Changing the canvas (an all-slides theme with another size) scales shapes like
/// everything else: frame, path points, line width and corner radius. A `.pro6` save
/// writes the new geometry.
#[test]
fn canvas_rescale_scales_shapes_and_saves_them() {
    let (mut d, _) = load();
    if let Element::Pro6(p) = &mut d.groups[0].slides[0].elements[0] {
        p.shape.as_mut().unwrap().corner_radius = 40.0;
    }
    let tri_before = shape(&d, 1).clone();
    doc::theme::rescale(
        &mut d,
        doc::CanvasSize {
            width: 960,
            height: 540,
        },
    );
    let rect = shape(&d, 0);
    assert_eq!((rect.frame.x, rect.frame.width), (50.0, 200.0));
    assert_eq!(rect.stroke.unwrap().width, 10.0);
    assert_eq!(rect.corner_radius, 20.0);
    let (ShapePath::Bezier { points, .. }, ShapePath::Bezier { points: before, .. }) =
        (&shape(&d, 1).path, &tri_before.path)
    else {
        panic!("triangle path")
    };
    assert_eq!(points[1].point, (650.0, 50.0));
    assert_eq!(
        points[1].front,
        (before[1].front.0 / 2.0, before[1].front.1 / 2.0)
    );

    let (_, xml) = load();
    let mut d = doc::from_pro6(pro6::parse_str(&xml, &path()).unwrap());
    doc::theme::rescale(
        &mut d,
        doc::CanvasSize {
            width: 960,
            height: 540,
        },
    );
    let written = pro6::write_string(&doc::to_pro6(&d).unwrap());
    assert!(written.contains(r#"point="{650, 50}""#), "points scaled");
    assert!(
        written.contains(r#"hint="double">10<"#),
        "line width scaled"
    );
    let back = doc::from_pro6(pro6::parse_str(&written, &path()).unwrap());
    for i in 0..3 {
        assert_eq!(
            shape(&back, i),
            shape(&d, i),
            "shape {i} reads back as saved"
        );
    }
}

/// Rounded text boxes keep their look when the canvas changes size.
#[test]
fn canvas_rescale_scales_text_box_corner_radius() {
    let canvas = doc::CanvasSize {
        width: 1920,
        height: 1080,
    };
    let mut d = doc::Theme::plain(canvas).to_document();
    let Some(Element::Text(t)) = d.groups[0].slides[0].elements.first_mut() else {
        panic!("no text box")
    };
    t.corner_radius = 60.0;
    doc::theme::rescale(
        &mut d,
        doc::CanvasSize {
            width: 960,
            height: 540,
        },
    );
    let t = d.groups[0].slides[0].text_boxes().next().unwrap();
    assert_eq!(t.corner_radius, 30.0);
}

/// A background picture flipped in the `.pro6` is read flipped (and drawn so), also
/// from a `.opres` saved before flips were kept.
#[test]
fn flipped_background_images_are_read_and_filled_in_for_older_files() {
    let xml = std::fs::read_to_string(path()).unwrap().replacen(
        r#"flippedHorizontally="false" flippedVertically="false""#,
        r#"flippedHorizontally="true" flippedVertically="false""#,
        1,
    );
    let d = doc::from_pro6(pro6::parse_str(&xml, &path()).unwrap());
    let bg = d.groups[0].slides[1].background_image.as_ref().unwrap();
    assert!(bg.flip_h && !bg.flip_v);
    assert_eq!(pro6::write_string(&doc::to_pro6(&d).unwrap()), xml);

    let mut v = serde_json::to_value(&d).unwrap();
    let bgv = v["groups"][0]["slides"][1]["background_image"]
        .as_object_mut()
        .unwrap();
    assert!(bgv.remove("flip_h").is_some());
    let old = doc::file::from_json(&serde_json::to_vec(&v).unwrap(), &d.path).unwrap();
    assert!(
        old.groups[0].slides[1]
            .background_image
            .as_ref()
            .unwrap()
            .flip_h
    );
}

/// A `.opres` saved when `scaleBehavior="3"` images weren't understood holds them as
/// raw `.pro6` elements: opening it draws them, under the same ID.
#[test]
fn older_opres_raw_images_become_images_again() {
    let (d, xml) = load();
    let band = d.groups[0].slides[1].images().next().unwrap().clone();
    let mut v = serde_json::to_value(&d).unwrap();
    let els = v["groups"][0]["slides"][1]["elements"]
        .as_array_mut()
        .unwrap();
    let i = els.iter().position(|e| e["type"] == "image").unwrap();
    els[i] = serde_json::json!({
        "type": "pro6",
        "uuid": "e0000000-0006-4000-8000-000000000004",
        "kind": "RVImageElement",
        "src": band.src,
    });
    let old = doc::file::from_json(&serde_json::to_vec(&v).unwrap(), &d.path).unwrap();
    assert_eq!(old.groups, d.groups);
    assert_eq!(pro6::write_string(&doc::to_pro6(&old).unwrap()), xml);
}
