//! `.pro6` shapes (rectangles, ellipses, freeform Bézier paths), drawn read-only.
//!
//! Assumed (unverified against PP6): the line is centred on the outline (Cocoa), and
//! rotation is degrees clockwise about the frame's centre, as for text boxes.

use doc::{Rgba, Shape, ShapePath};
use tiny_skia::{
    FillRule, Mask, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Rect, Stroke, Transform,
};

use crate::error::RenderWarning;
use crate::frame::SlideFrame;

/// Draw `sh` onto the frame's element layer, clipped to the canvas.
pub(crate) fn render(uuid: &str, sh: &Shape, frame: &mut SlideFrame) {
    if sh.shadow {
        frame.warnings.push(RenderWarning {
            element_uuid: uuid.to_owned(),
            message: "the shape's drop shadow isn't drawn yet".into(),
            overflow: false,
            media: false,
        });
    }
    let opacity = sh.opacity.clamp(0.0, 1.0) as f32;
    if opacity == 0.0 || (sh.fill.is_none() && sh.stroke.is_none()) {
        return;
    }
    let Some(path) = path(sh) else {
        return;
    };
    let p = frame.placement;
    let r = sh.frame;
    let (cx, cy) = ((r.x + r.width / 2.0) as f32, (r.y + r.height / 2.0) as f32);
    let rotation = sh.rotation.rem_euclid(360.0) as f32;
    let transform = Transform::from_translate(p.canvas.x as f32, p.canvas.y as f32)
        .pre_scale(p.scale, p.scale)
        .pre_concat(Transform::from_rotate_at(rotation, cx, cy));
    let (w, h) = (frame.width, frame.height);
    let mut clip = Mask::new(w, h);
    if let (Some(mask), Some(rect)) = (
        clip.as_mut(),
        Rect::from_xywh(
            p.canvas.x as f32,
            p.canvas.y as f32,
            p.canvas.width as f32,
            p.canvas.height as f32,
        ),
    ) {
        mask.fill_path(
            &PathBuilder::from_rect(rect),
            FillRule::Winding,
            false,
            Transform::identity(),
        );
    }

    // Fill and line overlap: with transparency they're drawn together, then faded.
    let group = opacity < 1.0 && sh.fill.is_some() && sh.stroke.is_some();
    let paint_alpha = if group { 1.0 } else { opacity };
    let draw = |target: &mut PixmapMut<'_>, mask: Option<&Mask>| {
        if let Some(fill) = sh.fill {
            target.fill_path(
                &path,
                &paint(fill, paint_alpha),
                FillRule::Winding,
                transform,
                mask,
            );
        }
        if let Some(line) = sh.stroke {
            let stroke = Stroke {
                width: line.width as f32,
                ..Stroke::default()
            };
            target.stroke_path(
                &path,
                &paint(line.color, paint_alpha),
                &stroke,
                transform,
                mask,
            );
        }
    };
    if group {
        let Some(mut layer) = Pixmap::new(w, h) else {
            return;
        };
        draw(&mut layer.as_mut(), None);
        if let Some(mut dst) = PixmapMut::from_bytes(&mut frame.text, w, h) {
            dst.draw_pixmap(
                0,
                0,
                layer.as_ref(),
                &PixmapPaint {
                    opacity,
                    ..PixmapPaint::default()
                },
                Transform::identity(),
                clip.as_ref(),
            );
        }
    } else if let Some(mut dst) = PixmapMut::from_bytes(&mut frame.text, w, h) {
        draw(&mut dst, clip.as_ref());
    }
}

fn paint(c: Rgba, alpha: f32) -> Paint<'static> {
    let [r, g, b, a] = c.to_rgba8();
    let mut p = Paint::default();
    p.set_color_rgba8(r, g, b, (f32::from(a) * alpha).round() as u8);
    p.anti_alias = true;
    p
}

/// The outline in canvas pixels.
fn path(sh: &Shape) -> Option<tiny_skia::Path> {
    let r = sh.frame;
    let (x, y, w, h) = (r.x as f32, r.y as f32, r.width as f32, r.height as f32);
    let mut pb = PathBuilder::new();
    match &sh.path {
        ShapePath::Rectangle => {
            let rad = (sh.corner_radius as f32).min(w / 2.0).min(h / 2.0).max(0.0);
            if rad > 0.0 {
                push_round_rect(&mut pb, x, y, w, h, rad);
            } else {
                pb.push_rect(Rect::from_xywh(x, y, w, h)?);
            }
        }
        ShapePath::Ellipse => pb.push_oval(Rect::from_xywh(x, y, w, h)?),
        ShapePath::Bezier { points, closed } => {
            let pt = |p: (f64, f64)| (p.0 as f32, p.1 as f32);
            let first = points.first()?;
            let (sx, sy) = pt(first.point);
            pb.move_to(sx, sy);
            let mut segment = |a: &doc::BezierPoint, b: &doc::BezierPoint| {
                let (c1x, c1y) = pt(a.front);
                let (c2x, c2y) = pt(b.behind);
                let (ex, ey) = pt(b.point);
                pb.cubic_to(c1x, c1y, c2x, c2y, ex, ey);
            };
            for pair in points.windows(2) {
                segment(&pair[0], &pair[1]);
            }
            if *closed {
                segment(points.last()?, first);
                pb.close();
            }
        }
    }
    pb.finish()
}

/// A rectangle with circular corners of radius `r` (cubic approximation).
fn push_round_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    const K: f32 = 0.552_284_8;
    let k = r * K;
    let (x1, y1) = (x + w, y + h);
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

/// Fill a rounded rectangle (output pixels) into a premultiplied buffer `width`
/// pixels wide, clipped to `clip` `(x0, y0, x1, y1)`. `color` is straight alpha.
pub(crate) fn fill_round_rect(
    buf: &mut [u8],
    width: usize,
    clip: (i32, i32, i32, i32),
    (x, y, w, h): (f32, f32, f32, f32),
    radius: f32,
    color: [u8; 4],
) {
    let height = buf.len() / 4 / width.max(1);
    let (Ok(pw), Ok(ph)) = (u32::try_from(width), u32::try_from(height)) else {
        return;
    };
    let rad = radius.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    push_round_rect(&mut pb, x, y, w, h, rad);
    let Some(path) = pb.finish() else {
        return;
    };
    let whole = clip == (0, 0, width as i32, height as i32);
    let mask = (!whole)
        .then(|| {
            let mut m = Mask::new(pw, ph)?;
            let r = Rect::from_ltrb(clip.0 as f32, clip.1 as f32, clip.2 as f32, clip.3 as f32)?;
            m.fill_path(
                &PathBuilder::from_rect(r),
                FillRule::Winding,
                false,
                Transform::identity(),
            );
            Some(m)
        })
        .flatten();
    let mut p = Paint::default();
    p.set_color_rgba8(color[0], color[1], color[2], color[3]);
    p.anti_alias = true;
    if let Some(mut dst) = PixmapMut::from_bytes(buf, pw, ph) {
        dst.fill_path(
            &path,
            &p,
            FillRule::Winding,
            Transform::identity(),
            mask.as_ref(),
        );
    }
}
