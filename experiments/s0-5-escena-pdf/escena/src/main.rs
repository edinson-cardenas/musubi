//! S0.5: builds the reference scene and its preview, and exports it with printpdf.
//!
//! Usage: `musubi-s0-5-typeset <workdir>`. The working directory must lie under
//! the repository's `target/` and contain `fonts/` with Lato Regular and Noto Sans
//! Symbols 2, whose SHA-256 is checked. The program shapes the text with
//! cosmic-text, fits it in an irregular balloon between the minimum and maximum
//! size, runs the overflow edge cases, adds a rotated label and writes
//! `evidence/scene.json`, `art.png`, `preview.png` (glyph outlines drawn from
//! the scene with tiny-skia) and `printpdf.pdf`.
//!
//! This is a spike: the fit tries one to three lines broken at spaces, with a
//! fixed baseline and line height, and reports `Overflow` without breaking
//! words. See the S0.5 log for the limits that S6 must address.

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Wrap, fontdb};
#[cfg(feature = "printpdf-spike")]
use printpdf::{
    Codepoint, Op, ParsedFont, PdfDocument, PdfFontHandle, PdfPage, PdfSaveOptions, Pt, RawImage,
    RawImageData, RawImageFormat, TextItem, TextMatrix, XObjectTransform,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

const W: u32 = 560;
const H: u32 = 360;
const DPI: f32 = 150.0;
#[cfg(feature = "printpdf-spike")]
const PT: f32 = 72.0 / DPI;
const MIN_SIZE: i32 = 21;
const MAX_SIZE: i32 = 30;
const FONTS: [(&str, &str); 2] = [
    ("Lato", "Lato-Regular.ttf"),
    ("Noto Sans Symbols 2", "NotoSansSymbols2-Regular.ttf"),
];
/// SHA-256 of Lato Regular 2.015 and Noto Sans Symbols 2 2.008 (OFL 1.1).
const FONT_SHA256: [&str; 2] = [
    "d636e4683231f931eda222d588e944d082bfd3bdba02f928bee461c0f185b251",
    "7d5fb73b7ca67a6798101741f5d280a3d016a56a197afcd4199dbb57b4b82a21",
];
/// Text for the overflow edge cases: its prefixes are cut one character at a
/// time to find the longest one that still fits.
const OVERFLOW_SOURCE: &str = "Nadie sabía qué hacer cuando el viejo faro se apagó y la \
niebla cubrió el puerto entero durante la noche más larga del invierno, mientras \
los pescadores esperaban en silencio junto a las barcas amarradas.";
const INK: [u8; 3] = [28, 28, 156];
const TEXT: &str = "¿Qué oíste aquí? ¡Qué cañón, señor! ⏳";
const ROTATED: &str = "¡RÁFAGA!";
const FALLBACK: char = '⏳';
const BALLOON: [(f32, f32); 12] = [
    (41.0, 145.0),
    (68.0, 96.0),
    (138.0, 59.0),
    (256.0, 49.0),
    (384.0, 62.0),
    (474.0, 102.0),
    (505.0, 155.0),
    (475.0, 211.0),
    (367.0, 250.0),
    (255.0, 245.0),
    (167.0, 278.0),
    (185.0, 237.0),
];

#[derive(Clone, Serialize)]
struct Glyph {
    face: usize,
    gid: u16,
    logical: String,
    cluster_start: usize,
    cluster_end: usize,
    x: f32,
    y: f32,
    size: f32,
}

#[derive(Clone, Serialize)]
struct Line {
    logical: String,
    origin: [f32; 2],
    degrees: f32,
    width: f32,
    glyphs: Vec<Glyph>,
}

#[derive(Serialize)]
struct Scene {
    width: u32,
    height: u32,
    dpi: f32,
    ink: [u8; 3],
    faces: [&'static str; 2],
    font_sha256: [&'static str; 2],
    balloon_text: &'static str,
    balloon_margin_px: f32,
    min_font_px: i32,
    max_font_px: i32,
    fitted_font_px: i32,
    overflow_cases: Vec<OverflowCase>,
    /// Safe band widths at the minimum size, for three lines (the spike's
    /// limit) and four, to tell the line cap from the balloon as the cause.
    band_widths_at_min_px: [Vec<Option<f32>>; 2],
    /// Width of the one-character-longer prefix set on one line at the minimum.
    overflow_text_width_at_min_px: f32,
    lines: Vec<Line>,
}

/// Result of fitting a text: the chosen size, or the `Overflow` incident.
#[derive(Serialize)]
struct OverflowCase {
    name: &'static str,
    text: String,
    characters: usize,
    fitted_font_px: Option<i32>,
    lines: usize,
    incident: Option<&'static str>,
}

/// The text does not fit at the minimum size; the size is never reduced.
struct Overflow;

type Error = Box<dyn std::error::Error>;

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

fn case(
    name: &'static str,
    text: &str,
    result: &Result<(i32, Vec<Line>), Overflow>,
) -> OverflowCase {
    OverflowCase {
        name,
        text: text.to_owned(),
        characters: text.chars().count(),
        fitted_font_px: result.as_ref().ok().map(|(size, _)| *size),
        lines: result.as_ref().map_or(0, |(_, lines)| lines.len()),
        incident: result.is_err().then_some("Overflow"),
    }
}

fn main() -> Result<(), Error> {
    let root = workdir(&std::env::args().nth(1).ok_or("usage: <workdir>")?)?;
    let font_bytes = FONTS
        .iter()
        .map(|(_, name)| fs::read(root.join("fonts").join(name)))
        .collect::<Result<Vec<_>, _>>()?;
    for ((_, name), (bytes, expected)) in FONTS.iter().zip(font_bytes.iter().zip(FONT_SHA256)) {
        let actual: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if actual != expected {
            return Err(format!("{name}: SHA-256 {actual}, expected {expected}").into());
        }
    }
    let faces = [
        Face::parse(&font_bytes[0], 0)?,
        Face::parse(&font_bytes[1], 0)?,
    ];
    if faces[0].glyph_index(FALLBACK).is_some() || faces[1].glyph_index(FALLBACK).is_none() {
        return Err("the fallback glyph must exist only in the second face".into());
    }
    let mut db = fontdb::Database::new();
    for bytes in &font_bytes {
        db.load_font_data(bytes.clone());
    }
    let mut ids = Vec::new();
    for (name, _) in FONTS {
        let face = db
            .faces()
            .find(|face| face.families.iter().any(|(family, _)| family == name))
            .ok_or_else(|| format!("font family {name} not loaded"))?;
        ids.push(face.id);
    }
    let ids: [fontdb::ID; 2] = [ids[0], ids[1]];
    let mut fonts = FontSystem::new_with_locale_and_db("es-419".to_owned(), db);
    let margin = 0.12 * (278.0 - 49.0);
    let safe = safe_area(margin);
    let (fitted_font_px, mut lines) = fit(&mut fonts, &ids, &faces, &safe, TEXT)
        .map_err(|Overflow| "the reference text must fit")?;
    let uses_fallback = lines
        .iter()
        .flat_map(|line| &line.glyphs)
        .any(|glyph| glyph.face == 1 && glyph.logical == FALLBACK.to_string());
    if lines.len() < 2 || !uses_fallback {
        return Err("the reference text must take two lines and use the fallback".into());
    }
    let overflow_cases = overflow_cases(&mut fonts, &ids, &faces, &safe)?;
    let mut rotated = shape(&mut fonts, &ids, &faces, ROTATED, 29.0);
    rotated.origin = [347.0, 318.0];
    rotated.degrees = -20.0;
    lines.push(rotated);
    let scene = Scene {
        width: W,
        height: H,
        dpi: DPI,
        ink: INK,
        faces: FONTS.map(|(name, _)| name),
        font_sha256: FONT_SHA256,
        balloon_text: TEXT,
        balloon_margin_px: margin,
        min_font_px: MIN_SIZE,
        max_font_px: MAX_SIZE,
        fitted_font_px,
        band_widths_at_min_px: [3, 4].map(|count| band_widths(&safe, MIN_SIZE as f32, count)),
        overflow_text_width_at_min_px: shape(
            &mut fonts,
            &ids,
            &faces,
            &overflow_cases[1].text,
            MIN_SIZE as f32,
        )
        .width,
        overflow_cases,
        lines,
    };
    let evidence = root.join("evidence");
    fs::create_dir_all(&evidence)?;
    fs::write(
        evidence.join("scene.json"),
        serde_json::to_vec_pretty(&scene)?,
    )?;
    let art = draw_art();
    write_png(&evidence.join("art.png"), &art)?;
    write_png(
        &evidence.join("preview.png"),
        &draw_preview(art.clone(), &scene, &faces),
    )?;
    #[cfg(feature = "printpdf-spike")]
    write_pdf(art, &scene, &font_bytes, &evidence)?;
    Ok(())
}

/// Edge cases of the fit: the longest prefix of `OVERFLOW_SOURCE` that fits
/// (it must need the minimum size, so the search descends from the maximum),
/// the same prefix plus one character, and a word with no break opportunity.
/// A binary search finds a boundary; every longer prefix is then checked, so
/// the boundary is the longest fitting prefix even if the fit is not monotone.
fn overflow_cases(
    fonts: &mut FontSystem,
    ids: &[fontdb::ID; 2],
    faces: &[Face; 2],
    safe: &[bool],
) -> Result<Vec<OverflowCase>, Error> {
    // Prefix ends that are not followed by trimming (no trailing space).
    let ends: Vec<usize> = OVERFLOW_SOURCE
        .char_indices()
        .map(|(offset, ch)| offset + ch.len_utf8())
        .filter(|&end| !OVERFLOW_SOURCE[..end].ends_with(' '))
        .collect();
    let (mut low, mut high) = (0, ends.len() - 1);
    if fit(fonts, ids, faces, safe, &OVERFLOW_SOURCE[..ends[low]]).is_err()
        || fit(fonts, ids, faces, safe, &OVERFLOW_SOURCE[..ends[high]]).is_ok()
    {
        return Err("the overflow source must start fitting and end overflowing".into());
    }
    // Invariant: prefix `low` fits and prefix `high` overflows.
    while high - low > 1 {
        let middle = (low + high) / 2;
        if fit(fonts, ids, faces, safe, &OVERFLOW_SOURCE[..ends[middle]]).is_ok() {
            low = middle;
        } else {
            high = middle;
        }
    }
    for &end in &ends[high..] {
        if fit(fonts, ids, faces, safe, &OVERFLOW_SOURCE[..end]).is_ok() {
            return Err("a longer prefix fits: the boundary is not the longest".into());
        }
    }
    let exact = &OVERFLOW_SOURCE[..ends[low]];
    let one_more = &OVERFLOW_SOURCE[..ends[high]];
    if one_more.chars().count() != exact.chars().count() + 1 {
        return Err("the overflowing prefix must add exactly one character".into());
    }
    let word = "Extraordinariamente".repeat(18);
    let cases = vec![
        case(
            "exacto-al-minimo",
            exact,
            &fit(fonts, ids, faces, safe, exact),
        ),
        case(
            "un-caracter-de-mas",
            one_more,
            &fit(fonts, ids, faces, safe, one_more),
        ),
        case(
            "palabra-sin-cortes",
            &word,
            &fit(fonts, ids, faces, safe, &word),
        ),
    ];
    if cases[0].fitted_font_px != Some(MIN_SIZE)
        || cases[1].incident.is_none()
        || cases[2].incident.is_none()
    {
        return Err("overflow edge cases did not behave as expected".into());
    }
    Ok(cases)
}

/// Width of the widest safe band for each line when `count` lines are set at
/// `size`, with the same baselines as `fit`. `None` when a line has no band.
fn band_widths(safe: &[bool], size: f32, count: usize) -> Vec<Option<f32>> {
    (0..count)
        .map(|i| {
            let baseline = 161.0 + (i as f32 - (count - 1) as f32 / 2.0) * size * 1.3;
            widest_band(safe, baseline - size * 0.98, baseline + size * 0.25)
                .map(|(left, right)| right - left)
        })
        .collect()
}

fn write_png(path: &Path, image: &Pixmap) -> Result<(), Error> {
    let mut encoder = png::Encoder::new(fs::File::create(path)?, W, H);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels_per_meter = (DPI / 0.0254).round() as u32;
    encoder.set_pixel_dims(Some(png::PixelDimensions {
        xppu: pixels_per_meter,
        yppu: pixels_per_meter,
        unit: png::Unit::Meter,
    }));
    encoder.write_header()?.write_image_data(image.data())?;
    Ok(())
}

fn shape(
    fonts: &mut FontSystem,
    ids: &[fontdb::ID; 2],
    faces: &[Face; 2],
    text: &str,
    size: f32,
) -> Line {
    let attributes = FONTS.map(|(name, _)| Attrs::new().family(Family::Name(name)));
    let mut spans = Vec::new();
    let mut start = 0;
    for (offset, ch) in text.char_indices() {
        if faces[0].glyph_index(ch).is_none() {
            assert!(faces[1].glyph_index(ch).is_some(), "missing glyph for {ch}");
            if start != offset {
                spans.push((&text[start..offset], attributes[0].clone()));
            }
            start = offset + ch.len_utf8();
            spans.push((&text[offset..start], attributes[1].clone()));
        }
    }
    if start < text.len() {
        spans.push((&text[start..], attributes[0].clone()));
    }
    let mut buffer = Buffer::new_empty(Metrics::new(size, size * 1.3));
    buffer.set_wrap(Wrap::None);
    buffer.set_rich_text(spans, &attributes[0], Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, false);
    let run = buffer.layout_runs().next().expect("one shaped line");
    let mut previous_cluster = None;
    let glyphs = run
        .glyphs
        .iter()
        .map(|glyph| {
            let cluster = (glyph.start, glyph.end);
            let logical = if previous_cluster == Some(cluster) {
                String::new()
            } else {
                text[glyph.start..glyph.end].to_owned()
            };
            previous_cluster = Some(cluster);
            assert_ne!(glyph.glyph_id, 0);
            Glyph {
                face: ids
                    .iter()
                    .position(|&id| id == glyph.font_id)
                    .expect("known face"),
                gid: glyph.glyph_id,
                logical,
                cluster_start: glyph.start,
                cluster_end: glyph.end,
                x: glyph.x + glyph.font_size * glyph.x_offset,
                y: glyph.y - glyph.font_size * glyph.y_offset,
                size: glyph.font_size,
            }
        })
        .collect();
    Line {
        logical: text.to_owned(),
        origin: [0.0, 0.0],
        degrees: 0.0,
        width: run.line_w,
        glyphs,
    }
}

fn safe_area(margin: f32) -> Vec<bool> {
    (0..H)
        .flat_map(|row| {
            (0..W).map(move |column| {
                let x = column as f32 + 0.5;
                let y = row as f32 + 0.5;
                let mut inside = false;
                for (i, (ax, ay)) in BALLOON.into_iter().enumerate() {
                    let (bx, by) = BALLOON[(i + 1) % BALLOON.len()];
                    if (ay > y) != (by > y) && x < ax + (bx - ax) * (y - ay) / (by - ay) {
                        inside = !inside;
                    }
                    let (dx, dy) = (bx - ax, by - ay);
                    let position =
                        (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                    if (x - ax - dx * position).hypot(y - ay - dy * position) < margin {
                        return false;
                    }
                }
                inside
            })
        })
        .collect()
}

fn widest_band(safe: &[bool], top: f32, bottom: f32) -> Option<(f32, f32)> {
    let mut best = (0, 0);
    let mut start = 0;
    let mut length = 0;
    for x in 0..W {
        if (top.floor() as u32..bottom.ceil() as u32).all(|y| safe[(y * W + x) as usize]) {
            if length == 0 {
                start = x;
            }
            length += 1;
            if length > best.1 - best.0 {
                best = (start, x + 1);
            }
        } else {
            length = 0;
        }
    }
    (best.1 > best.0).then_some((best.0 as f32, best.1 as f32))
}

fn fit(
    fonts: &mut FontSystem,
    ids: &[fontdb::ID; 2],
    faces: &[Face; 2],
    safe: &[bool],
    text: &str,
) -> Result<(i32, Vec<Line>), Overflow> {
    let mut splits = vec![0];
    splits.extend(text.match_indices(' ').map(|(offset, _)| offset + 1));
    splits.push(text.len());
    for font_size in (MIN_SIZE..=MAX_SIZE).rev() {
        let size = font_size as f32;
        let mut measured = std::collections::BTreeMap::new();
        for pair in (0..splits.len() - 1)
            .flat_map(|first| (first + 1..splits.len()).map(move |last| (first, last)))
        {
            let candidate = text[splits[pair.0]..splits[pair.1]].trim_end();
            measured.insert(pair, shape(fonts, ids, faces, candidate, size));
        }
        // Enumerate one to three lines for the small fixture, including both
        // equal and unequal partitions. Only legal word boundaries are tried.
        for count in 1..=3 {
            if count >= splits.len() {
                break;
            }
            let mut candidates = Vec::new();
            let last = splits.len() - 1;
            let partitions: Vec<Vec<usize>> = match count {
                1 => vec![vec![0, last]],
                2 => (1..last).map(|a| vec![0, a, last]).collect(),
                _ => (1..last)
                    .flat_map(|a| ((a + 1)..last).map(move |b| vec![0, a, b, last]))
                    .collect(),
            };
            for partition in partitions {
                let lines = partition
                    .windows(2)
                    .enumerate()
                    .map(|(i, pair)| {
                        let baseline = 161.0 + (i as f32 - (count - 1) as f32 / 2.0) * size * 1.3;
                        let top = baseline - size * 0.98;
                        let bottom = baseline + size * 0.25;
                        let (left, right) = widest_band(safe, top, bottom)?;
                        let mut line = measured[&(pair[0], pair[1])].clone();
                        let x = (left + right - line.width) / 2.0;
                        if x < left || x + line.width > right {
                            return None;
                        }
                        for glyph in &line.glyphs {
                            if let Some(bbox) =
                                faces[glyph.face].glyph_bounding_box(GlyphId(glyph.gid))
                            {
                                let scale =
                                    glyph.size / f32::from(faces[glyph.face].units_per_em());
                                if x + glyph.x + f32::from(bbox.x_min) * scale < left
                                    || x + glyph.x + f32::from(bbox.x_max) * scale > right
                                    || baseline + glyph.y - f32::from(bbox.y_max) * scale < top
                                    || baseline + glyph.y - f32::from(bbox.y_min) * scale > bottom
                                {
                                    return None;
                                }
                            }
                        }
                        line.origin = [x, baseline];
                        Some(line)
                    })
                    .collect::<Option<Vec<_>>>();
                if let Some(lines) = lines {
                    let narrowest = lines
                        .iter()
                        .map(|line| line.width)
                        .fold(f32::INFINITY, f32::min);
                    let widest = lines.iter().map(|line| line.width).fold(0.0_f32, f32::max);
                    candidates.push((widest - narrowest, lines));
                }
            }
            if let Some((_, best)) = candidates.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                return Ok((font_size, best));
            }
        }
    }
    Err(Overflow)
}

fn paint(rgb: [u8; 3]) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
    paint
}

fn polygon(vertices: &[(f32, f32)]) -> tiny_skia::Path {
    let mut path = PathBuilder::new();
    path.move_to(vertices[0].0, vertices[0].1);
    for &(x, y) in &vertices[1..] {
        path.line_to(x, y);
    }
    path.close();
    path.finish().expect("closed fixture shape")
}

fn draw_art() -> Pixmap {
    let mut art = Pixmap::new(W, H).expect("small raster");
    art.fill(Color::from_rgba8(232, 239, 240, 255));
    let diagonal = polygon(&[(0.0, 276.0), (560.0, 198.0), (560.0, 360.0), (0.0, 360.0)]);
    art.fill_path(
        &diagonal,
        &paint([205, 222, 223]),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    let balloon = polygon(&BALLOON);
    art.fill_path(
        &balloon,
        &paint([255, 255, 255]),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    art.stroke_path(
        &balloon,
        &paint([67, 87, 88]),
        &Stroke {
            width: 2.5,
            ..Stroke::default()
        },
        Transform::identity(),
        None,
    );
    art
}

fn coordinates(line: &Line, glyph: &Glyph) -> (f32, f32, f32, f32) {
    let (sin, cos) = line.degrees.to_radians().sin_cos();
    let [ox, oy] = line.origin;
    (
        ox + cos * glyph.x - sin * glyph.y,
        oy + sin * glyph.x + cos * glyph.y,
        sin,
        cos,
    )
}

struct GlyphPath {
    path: PathBuilder,
    x: f32,
    y: f32,
    sin: f32,
    cos: f32,
    scale: f32,
}

impl GlyphPath {
    fn point(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.x + (self.cos * x + self.sin * y) * self.scale,
            self.y + (self.sin * x - self.cos * y) * self.scale,
        )
    }
}

impl OutlineBuilder for GlyphPath {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.path.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.path.line_to(x, y);
    }
    fn quad_to(&mut self, qx: f32, qy: f32, x: f32, y: f32) {
        let (qx, qy) = self.point(qx, qy);
        let (x, y) = self.point(x, y);
        self.path.quad_to(qx, qy, x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (ax, ay) = self.point(ax, ay);
        let (bx, by) = self.point(bx, by);
        let (x, y) = self.point(x, y);
        self.path.cubic_to(ax, ay, bx, by, x, y);
    }
    fn close(&mut self) {
        self.path.close();
    }
}

fn draw_preview(mut canvas: Pixmap, scene: &Scene, faces: &[Face; 2]) -> Pixmap {
    for line in &scene.lines {
        for glyph in &line.glyphs {
            let face = &faces[glyph.face];
            let (x, y, sin, cos) = coordinates(line, glyph);
            let mut outline = GlyphPath {
                path: PathBuilder::new(),
                x,
                y,
                sin,
                cos,
                scale: glyph.size / f32::from(face.units_per_em()),
            };
            if face
                .outline_glyph(GlyphId(glyph.gid), &mut outline)
                .is_some()
                && let Some(path) = outline.path.finish()
            {
                canvas.fill_path(
                    &path,
                    &paint(INK),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
    }
    canvas
}

#[cfg(feature = "printpdf-spike")]
fn write_pdf(art: Pixmap, scene: &Scene, fonts: &[Vec<u8>], evidence: &Path) -> Result<(), Error> {
    let mut doc = PdfDocument::new("Musubi S0.5");
    let mut font_warnings = Vec::new();
    let font_ids: Vec<_> = fonts
        .iter()
        .map(|bytes| {
            ParsedFont::from_bytes(bytes, 0, &mut font_warnings)
                .map(|parsed| doc.add_font(&parsed))
                .ok_or("printpdf cannot parse a font")
        })
        .collect::<Result<_, _>>()?;
    let background = doc.add_image(&RawImage {
        width: W as usize,
        height: H as usize,
        data_format: RawImageFormat::RGB8,
        pixels: RawImageData::U8(
            art.data()
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
                .collect(),
        ),
        tag: vec![],
    });
    let mut ops = vec![
        Op::UseXobject {
            id: background,
            transform: XObjectTransform {
                dpi: Some(DPI),
                ..Default::default()
            },
        },
        Op::SetFillColor {
            col: printpdf::Color::Rgb(printpdf::Rgb::new(
                f32::from(INK[0]) / 255.0,
                f32::from(INK[1]) / 255.0,
                f32::from(INK[2]) / 255.0,
                None,
            )),
        },
    ];
    for line in &scene.lines {
        ops.push(Op::StartTextSection);
        for glyph in &line.glyphs {
            let (x, y, sin, cos) = coordinates(line, glyph);
            ops.extend([
                Op::SetFont {
                    font: PdfFontHandle::External(font_ids[glyph.face].clone()),
                    size: Pt(glyph.size * PT),
                },
                Op::SetTextMatrix {
                    matrix: TextMatrix::Raw([cos, -sin, sin, cos, x * PT, (H as f32 - y) * PT]),
                },
                Op::ShowText {
                    items: vec![TextItem::GlyphIds(vec![Codepoint::with_cid(
                        glyph.gid,
                        0.0,
                        glyph.logical.clone(),
                    )])],
                },
            ]);
        }
        ops.push(Op::EndTextSection);
    }
    doc.pages.push(PdfPage::new(
        Pt(W as f32 * PT).into(),
        Pt(H as f32 * PT).into(),
        ops,
    ));
    let mut warnings = Vec::new();
    let options = PdfSaveOptions {
        optimize: false,
        image_optimization: None,
        ..Default::default()
    };
    let bytes = doc.save(&options, &mut warnings);
    fs::write(evidence.join("printpdf.pdf"), bytes)?;
    fs::write(
        evidence.join("printpdf-warnings.txt"),
        format!("{font_warnings:#?}\n{warnings:#?}\n"),
    )?;
    Ok(())
}
