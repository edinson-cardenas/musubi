//! S0.5: renders the shared scene of `escena` with krilla.
//!
//! Usage: `musubi-s0-5-krilla <workdir> [variant]`. The working directory must
//! lie under the repository's `target/` and contain `fonts/` (SHA-256 checked)
//! and the `evidence/` written by `escena`. The PDF is written to
//! `evidence/krilla[-variant].pdf`.
//!
//! Every glyph is drawn at the scene position with the same glyph id, size and
//! rotation. Text ranges carry the logical text, so the PDF keeps a Unicode
//! mapping for extraction. Variants:
//!
//! * none: one transform per line and one run per font change;
//! * `per-glyph`: one transform and one text object per glyph;
//! * `actual-text`: a span with ActualText around each line;
//! * `shift-<px>` and `shift-y-<px>`: the text moved right or down;
//! * `scale-<factor>`: every glyph size multiplied by `<factor>`;
//! * `rotate-<degrees>`: `<degrees>` added to the rotated label;
//! * `gid0`: draws GID 0 for the fallback glyph, keeping its Unicode text;
//! * `tounicode`: maps the first «é» to «e» while drawing the right glyph;
//! * `actual-text-wrong`: like `actual-text`, but the span of the second line
//!   says «e» for its first «é» while ToUnicode stays right;
//! * `actual-text-empty`: an ActualText span without glyphs before the text;
//! * `glyph-rotate-<degrees>`, `skew-<sine>` and `mirror`: per-glyph layout
//!   with every glyph rotated, sheared or flipped about its own origin, so the
//!   origins stay put. The shear keeps the y axis at unit length, so only the
//!   angle between the axes changes.
//!
//! The default and `per-glyph` must pass the verifier; every other variant is
//! a control with a declared set of failing checks.

use std::{fs, path::PathBuf};

use krilla::{
    Document,
    color::rgb,
    geom::{Point, Size, Transform},
    image::Image,
    num::NormalizedF32,
    page::PageSettings,
    paint::Fill,
    surface::Surface,
    tagging::{ContentTag, SpanTag},
    text::{Font, GlyphId, KrillaGlyph},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const FONTS: [&str; 2] = ["Lato-Regular.ttf", "NotoSansSymbols2-Regular.ttf"];
/// SHA-256 of Lato Regular 2.015 and Noto Sans Symbols 2 2.008 (OFL 1.1),
/// duplicated in `escena` and `verificacion` for this spike.
const FONT_SHA256: [&str; 2] = [
    "d636e4683231f931eda222d588e944d082bfd3bdba02f928bee461c0f185b251",
    "7d5fb73b7ca67a6798101741f5d280a3d016a56a197afcd4199dbb57b4b82a21",
];
const FALLBACK: &str = "⏳";

type Error = Box<dyn std::error::Error>;

#[derive(Deserialize)]
struct Scene {
    width: u32,
    height: u32,
    dpi: f32,
    ink: [u8; 3],
    lines: Vec<Line>,
}

#[derive(Deserialize)]
struct Line {
    logical: String,
    origin: [f32; 2],
    degrees: f32,
    glyphs: Vec<Glyph>,
}

#[derive(Deserialize)]
struct Glyph {
    face: usize,
    gid: u16,
    logical: String,
    x: f32,
    y: f32,
    size: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    PerGlyph,
    PerLine,
    ActualText,
}

struct Variant {
    layout: Layout,
    /// Extra transform of every glyph about its own origin (per-glyph only).
    local: Transform,
    wrong_actual_text: bool,
    empty_actual_text: bool,
    shift_px: [f32; 2],
    scale: f32,
    rotate_degrees: f32,
    gid0: bool,
    wrong_unicode: bool,
}

fn parse_variant(name: Option<&str>) -> Result<Variant, Error> {
    let mut variant = Variant {
        layout: Layout::PerLine,
        local: Transform::identity(),
        wrong_actual_text: false,
        empty_actual_text: false,
        shift_px: [0.0, 0.0],
        scale: 1.0,
        rotate_degrees: 0.0,
        gid0: false,
        wrong_unicode: false,
    };
    match name {
        None => {}
        Some("per-glyph") => variant.layout = Layout::PerGlyph,
        Some("actual-text") => variant.layout = Layout::ActualText,
        Some("gid0") => variant.gid0 = true,
        Some("tounicode") => variant.wrong_unicode = true,
        Some("actual-text-wrong") => {
            variant.layout = Layout::ActualText;
            variant.wrong_actual_text = true;
        }
        Some("actual-text-empty") => variant.empty_actual_text = true,
        Some("mirror") => {
            variant.layout = Layout::PerGlyph;
            variant.local = Transform::from_row(1.0, 0.0, 0.0, -1.0, 0.0, 0.0);
        }
        Some(other) => {
            let number = |prefix: &str| -> Result<Option<f32>, Error> {
                let Some(value) = other.strip_prefix(prefix) else {
                    return Ok(None);
                };
                let value: f32 = value.parse()?;
                if !value.is_finite() {
                    return Err(format!("{other}: not a finite number").into());
                }
                Ok(Some(value))
            };
            if let Some(degrees) = number("glyph-rotate-")? {
                let (sin, cos) = degrees.to_radians().sin_cos();
                variant.layout = Layout::PerGlyph;
                variant.local = Transform::from_row(cos, sin, -sin, cos, 0.0, 0.0);
            } else if let Some(sine) = number("skew-")? {
                if !(0.0..1.0).contains(&sine) {
                    return Err(format!("{other}: the sine must be in [0, 1)").into());
                }
                variant.layout = Layout::PerGlyph;
                let cosine = (1.0 - sine * sine).sqrt();
                variant.local = Transform::from_row(1.0, 0.0, sine, cosine, 0.0, 0.0);
            } else if let Some(dy) = number("shift-y-")? {
                variant.shift_px[1] = dy;
            } else if let Some(dx) = number("shift-")? {
                variant.shift_px[0] = dx;
            } else if let Some(factor) = number("scale-")? {
                variant.scale = factor;
            } else if let Some(degrees) = number("rotate-")? {
                variant.rotate_degrees = degrees;
            } else {
                return Err(format!("unknown variant {other}").into());
            }
        }
    }
    Ok(variant)
}

/// Rejects working directories outside the repository's ignored `target/`,
/// so evidence and fonts never land in the versioned tree.
fn workdir(argument: &str) -> Result<PathBuf, Error> {
    let target = fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../target"))?;
    let path = fs::canonicalize(argument)?;
    if !path.starts_with(&target) {
        return Err(format!("{} is not under {}", path.display(), target.display()).into());
    }
    Ok(path)
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = workdir(args.first().ok_or("usage: <workdir> [variant]")?)?;
    let variant_name = args.get(1).map(String::as_str);
    let variant = parse_variant(variant_name)?;
    let output = variant_name.map_or("krilla.pdf".to_owned(), |name| format!("krilla-{name}.pdf"));
    let evidence = root.join("evidence");
    let mut scene: Scene = serde_json::from_slice(&fs::read(evidence.join("scene.json"))?)?;
    let pt = 72.0 / scene.dpi;
    let (width, height) = (scene.width as f32 * pt, scene.height as f32 * pt);

    let mut fonts = Vec::new();
    for (name, expected) in FONTS.into_iter().zip(FONT_SHA256) {
        let bytes = fs::read(root.join("fonts").join(name))?;
        let actual: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if actual != expected {
            return Err(format!("{name}: SHA-256 {actual}, expected {expected}").into());
        }
        fonts.push(Font::new(bytes.into(), 0).ok_or_else(|| format!("invalid font {name}"))?);
    }
    let background = Image::from_png(fs::read(evidence.join("art.png"))?.into(), false)?;

    let mut document = Document::new();
    let settings = PageSettings::from_wh(width, height).ok_or("invalid page size")?;
    let mut page = document.start_page_with(settings);
    let mut surface = page.surface();
    surface.draw_image(
        background,
        Size::from_wh(width, height).ok_or("invalid image size")?,
    );
    surface.set_fill(Some(Fill {
        paint: rgb::Color::new(scene.ink[0], scene.ink[1], scene.ink[2]).into(),
        opacity: NormalizedF32::ONE,
        rule: Default::default(),
    }));
    surface.push_transform(&Transform::from_translate(
        variant.shift_px[0] * pt,
        variant.shift_px[1] * pt,
    ));
    if variant.empty_actual_text {
        surface.start_tagged(ContentTag::Span(
            SpanTag::empty().with_actual_text(Some("¡Hola!")),
        ));
        surface.end_tagged();
    }
    let mut wrong_unicode = variant.wrong_unicode;
    for (index, line) in scene.lines.iter_mut().enumerate() {
        if variant.wrong_actual_text && index == 1 {
            line.logical = line.logical.replacen('é', "e", 1);
        }
        if line.degrees != 0.0 {
            line.degrees += variant.rotate_degrees;
        }
        if line.glyphs.iter().any(|glyph| glyph.face >= fonts.len()) {
            return Err("scene glyph with an unknown face".into());
        }
        let line = &*line;
        let glyphs: Vec<Drawn> = line
            .glyphs
            .iter()
            .map(|glyph| {
                let mut drawn = Drawn {
                    face: glyph.face,
                    gid: glyph.gid,
                    logical: glyph.logical.clone(),
                    x: glyph.x,
                    y: glyph.y,
                    size: glyph.size * variant.scale,
                };
                if variant.gid0 && glyph.logical == FALLBACK {
                    drawn.gid = 0;
                }
                if wrong_unicode && glyph.logical == "é" {
                    drawn.logical = "e".to_owned();
                    wrong_unicode = false;
                }
                drawn
            })
            .collect();
        if variant.layout == Layout::PerGlyph {
            draw_per_glyph(&mut surface, line, &glyphs, &fonts, pt, variant.local);
        } else {
            draw_line(
                &mut surface,
                line,
                &glyphs,
                &fonts,
                pt,
                variant.layout == Layout::ActualText,
            );
        }
    }
    surface.pop();
    surface.finish();
    page.finish();

    let pdf = document.finish().map_err(|error| format!("{error:?}"))?;
    fs::write(evidence.join(&output), pdf)?;
    println!(
        "{output}: {}x{} px at {} DPI",
        scene.width, scene.height, scene.dpi
    );
    Ok(())
}

struct Drawn {
    face: usize,
    gid: u16,
    logical: String,
    x: f32,
    y: f32,
    size: f32,
}

/// One transform per glyph, rotated about the glyph origin, like a text
/// matrix per glyph. Readers then see every glyph with its own rotation.
fn draw_per_glyph(
    surface: &mut Surface,
    line: &Line,
    glyphs: &[Drawn],
    fonts: &[Font],
    pt: f32,
    local: Transform,
) {
    let (sin, cos) = line.degrees.to_radians().sin_cos();
    for glyph in glyphs {
        let x = line.origin[0] + cos * glyph.x - sin * glyph.y;
        let y = line.origin[1] + sin * glyph.x + cos * glyph.y;
        surface.push_transform(&Transform::from_row(cos, sin, -sin, cos, x * pt, y * pt));
        surface.push_transform(&local);
        let run = [KrillaGlyph::new(
            GlyphId::new(glyph.gid.into()),
            0.0,
            0.0,
            0.0,
            0.0,
            0..glyph.logical.len(),
            None,
        )];
        surface.draw_glyphs(
            Point::from_xy(0.0, 0.0),
            &run,
            fonts[glyph.face].clone(),
            &glyph.logical,
            glyph.size * pt,
            false,
        );
        surface.pop();
        surface.pop();
    }
}

/// One transform per line, as a shaped line would be placed, split into runs
/// where the face changes.
fn draw_line(
    surface: &mut Surface,
    line: &Line,
    glyphs: &[Drawn],
    fonts: &[Font],
    pt: f32,
    actual_text: bool,
) {
    let (sin, cos) = line.degrees.to_radians().sin_cos();
    let (ox, oy) = (line.origin[0] * pt, line.origin[1] * pt);
    surface.push_transform(&Transform::from_row(cos, sin, -sin, cos, ox, oy));
    if actual_text {
        surface.start_tagged(ContentTag::Span(
            SpanTag::empty()
                .with_lang(Some("es-419"))
                .with_actual_text(Some(&line.logical)),
        ));
    }
    let mut start = 0;
    while start < glyphs.len() {
        let face = glyphs[start].face;
        let end = glyphs[start..]
            .iter()
            .position(|glyph| glyph.face != face)
            .map_or(glyphs.len(), |offset| start + offset);
        let run = &glyphs[start..end];
        let mut text = String::new();
        let mut shaped = Vec::new();
        for (index, glyph) in run.iter().enumerate() {
            let range = text.len()..text.len() + glyph.logical.len();
            text.push_str(&glyph.logical);
            // Advances and offsets are normalised by the font size.
            let next_x = run.get(index + 1).map_or(glyph.x, |next| next.x);
            shaped.push(KrillaGlyph::new(
                GlyphId::new(glyph.gid.into()),
                (next_x - glyph.x) / glyph.size,
                0.0,
                -(glyph.y - run[0].y) / glyph.size,
                0.0,
                range,
                None,
            ));
        }
        surface.draw_glyphs(
            Point::from_xy(run[0].x * pt, run[0].y * pt),
            &shaped,
            fonts[face].clone(),
            &text,
            run[0].size * pt,
            false,
        );
        start = end;
    }
    if actual_text {
        surface.end_tagged();
    }
    surface.pop();
}
