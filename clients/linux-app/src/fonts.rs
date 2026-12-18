//! Text for the Drop ([`freefall_app_core::drop::Fonts`]) from the desktop's
//! own fonts: fontconfig names the files (`fc-match`, as every desktop has
//! it), `skrifa` reads them (the glyphs, their widths, a variable font's
//! weight) and `ab_glyph_rasterizer` fills the outlines. Pure Rust, no C
//! library; no kerning, as the Windows app's GDI text has none. Widths, lines
//! and masks are cached: the bubble types on a character at a time and asks
//! for every prefix.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use ab_glyph_rasterizer::{Point, Rasterizer, point};
use freefall_app_core::drop::{Face, Fonts, Mask};
use skrifa::instance::{Location, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};

/// Entries each cache keeps before it starts over.
const KEEP: usize = 512;

/// A glyph larger than this (in pixels, either way) is not drawn: no font
/// the Drop asks for has one, so it can only be a broken file.
const MAX_GLYPH: f32 = 2048.0;

type Key = (String, Face, u32);

/// `k` as a key: the same scale always gives the same sizes.
fn scale_key(k: f64) -> u32 {
    (k * 1000.0).round() as u32
}

/// The fontconfig pattern for a face: a sans-serif (or monospace) family at
/// the face's weight (fontconfig's own names for 400, 500 and 600).
pub fn pattern(face: Face) -> String {
    let family = if face.mono() { "monospace" } else { "sans-serif" };
    let weight = match face.weight() {
        w if w >= 600 => "semibold",
        w if w >= 500 => "medium",
        _ => "regular",
    };
    format!("{family}:weight={weight}")
}

/// Font files often found when fontconfig cannot be asked.
const FALLBACK_FILES: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/ubuntu/Ubuntu[wdth,wght].ttf",
    "/usr/share/fonts/cantarell/Cantarell-VF.otf",
];

/// The file fontconfig picks for `pattern`, and the face index in it.
fn fc_match(pattern: &str) -> Option<(PathBuf, u32)> {
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}\n", pattern])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let file = PathBuf::from(lines.next()?.trim());
    let index = lines.next().and_then(|i| i.trim().parse().ok()).unwrap_or(0);
    file.is_file().then_some((file, index))
}

/// One face, ready to draw: the font file, its weight (where a variable
/// font is), and where its baseline and line are against its em.
struct Loaded {
    data: Vec<u8>,
    index: u32,
    location: Location,
    /// Ascent / units per em: the baseline's depth in a line, for a 1 px em.
    ascent_per_em: f32,
    /// (ascent - descent) / units per em: a line's height, for a 1 px em.
    line_per_em: f32,
}

impl Loaded {
    /// Face `index` of the font file at `path`, at `weight`.
    fn open(path: &Path, index: u32, weight: u32) -> Option<Loaded> {
        let data = std::fs::read(path).ok()?;
        let font = FontRef::from_index(&data, index).ok()?;
        // Variable fonts (Cantarell, Ubuntu): one file, every weight. A
        // font without a weight axis keeps its own.
        let location = font.axes().location([("wght", weight as f32)]);
        let m = font.metrics(Size::unscaled(), &location);
        let upem = f32::from(m.units_per_em.max(1));
        let ascent_per_em = m.ascent / upem;
        let line_per_em = ((m.ascent - m.descent) / upem).max(0.5);
        Some(Loaded {
            data,
            index,
            location,
            ascent_per_em,
            line_per_em,
        })
    }

    /// The font, read again from its bytes (it was read once at `open`).
    fn font(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.data, self.index).ok()
    }
}

/// One glyph's outline as straight and curved pieces, in the line's pixels
/// (y down), as the rasterizer takes them.
enum Piece {
    Line([Point; 2]),
    Quad([Point; 3]),
    Cubic([Point; 4]),
}

impl Piece {
    fn points(&self) -> &[Point] {
        match self {
            Piece::Line(p) => p,
            Piece::Quad(p) => p,
            Piece::Cubic(p) => p,
        }
    }
}

/// Collects a glyph's outline from `skrifa` (pixels, y up from the
/// baseline) as pieces placed in the line: its origin is the pen's position
/// on the baseline.
struct Pen {
    origin: Point,
    pieces: Vec<Piece>,
    start: Point,
    at: Point,
    open: bool,
}

impl Pen {
    fn new(origin: Point) -> Pen {
        Pen {
            origin,
            pieces: Vec::new(),
            start: origin,
            at: origin,
            open: false,
        }
    }

    fn place(&self, x: f32, y: f32) -> Point {
        point(self.origin.x + x, self.origin.y - y)
    }

    /// Back to the contour's start: the rasterizer fills closed shapes.
    fn finish_contour(&mut self) {
        if self.open {
            self.pieces.push(Piece::Line([self.at, self.start]));
            self.open = false;
        }
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.finish_contour();
        self.start = self.place(x, y);
        self.at = self.start;
        self.open = true;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.place(x, y);
        self.pieces.push(Piece::Line([self.at, p]));
        self.at = p;
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (c, p) = (self.place(cx0, cy0), self.place(x, y));
        self.pieces.push(Piece::Quad([self.at, c, p]));
        self.at = p;
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (c0, c1, p) = (self.place(cx0, cy0), self.place(cx1, cy1), self.place(x, y));
        self.pieces.push(Piece::Cubic([self.at, c0, c1, p]));
        self.at = p;
    }

    fn close(&mut self) {
        self.finish_contour();
    }
}

/// Fills `pieces` into the `w` x `h` coverage mask `cov` (darkest wins where
/// glyphs overlap). The outline's points bound it, curves included.
fn fill(pieces: &[Piece], cov: &mut [u8], w: usize, h: usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in pieces.iter().flat_map(Piece::points) {
        if !(p.x.is_finite() && p.y.is_finite()) {
            return; // a broken outline
        }
        (x0, y0, x1, y1) = (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y));
    }
    let (left, top) = (x0.floor(), y0.floor());
    let (gw, gh) = (x1.ceil() - left, y1.ceil() - top);
    // No piece, or one too large to be a glyph.
    if !(gw > 0.0 && gh > 0.0 && gw <= MAX_GLYPH && gh <= MAX_GLYPH) {
        return;
    }
    let mut r = Rasterizer::new(gw as usize, gh as usize);
    let at = |p: &Point| point(p.x - left, p.y - top);
    for piece in pieces {
        match piece {
            Piece::Line([a, b]) => r.draw_line(at(a), at(b)),
            Piece::Quad([a, b, c]) => r.draw_quad(at(a), at(b), at(c)),
            Piece::Cubic([a, b, c, d]) => r.draw_cubic(at(a), at(b), at(c), at(d)),
        }
    }
    r.for_each_pixel_2d(|gx, gy, c| {
        let px = left as i64 + i64::from(gx);
        let py = top as i64 + i64::from(gy);
        if px < 0 || py < 0 || px as usize >= w || py as usize >= h {
            return;
        }
        let i = py as usize * w + px as usize;
        let v = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        cov[i] = cov[i].max(v);
    });
}

pub struct SystemFonts {
    faces: HashMap<Face, Rc<Loaded>>,
    /// For characters the face's font lacks.
    fallback: Option<Rc<Loaded>>,
    widths: HashMap<Key, f64>,
    masks: HashMap<Key, Rc<Mask>>,
}

/// Where a character is drawn: by the face's own font (0) or the fallback
/// (1), which glyph, and the pen's position on the line.
type Placed = (usize, GlyphId, f32);

impl SystemFonts {
    /// The desktop's fonts; Err when not one font file can be read.
    pub fn new() -> Result<SystemFonts, String> {
        let fallback = FALLBACK_FILES
            .iter()
            .find_map(|f| Loaded::open(Path::new(f), 0, 400))
            .or_else(|| fc_match("sans-serif").and_then(|(p, i)| Loaded::open(&p, i, 400)))
            .map(Rc::new);
        let mut faces = HashMap::new();
        for face in [Face::Label, Face::Bubble, Face::Callout, Face::Mono] {
            let found = fc_match(&pattern(face))
                .and_then(|(p, i)| Loaded::open(&p, i, face.weight()))
                .map(Rc::new);
            if let Some(l) = found.or_else(|| fallback.clone()) {
                faces.insert(face, l);
            }
        }
        if faces.is_empty() {
            return Err("no font file could be read (install fontconfig and a font such as DejaVu Sans)".into());
        }
        Ok(SystemFonts {
            faces,
            fallback,
            widths: HashMap::new(),
            masks: HashMap::new(),
        })
    }

    fn face(&self, face: Face) -> Rc<Loaded> {
        self.faces
            .get(&face)
            .or_else(|| self.faces.values().next())
            .cloned()
            .expect("at least one face is loaded")
    }

    /// The face's own font and the fallback, in the order [`Placed`] names them.
    fn fonts(&self, face: Face) -> [Option<Rc<Loaded>>; 2] {
        [Some(self.face(face)), self.fallback.clone()]
    }

    /// Each character's font, glyph and pen position, and the line's width.
    fn layout(&self, text: &str, face: Face, k: f64) -> (Vec<Placed>, f32) {
        let em = Size::new((face.points() * k) as f32);
        let loaded = self.fonts(face);
        let fonts = loaded.each_ref().map(|l| l.as_ref().and_then(|l| l.font()));
        let maps = fonts.each_ref().map(|f| f.as_ref().map(|f| f.charmap()));
        let metrics: Vec<_> = (0..2)
            .map(|i| match (&fonts[i], &loaded[i]) {
                (Some(f), Some(l)) => Some(f.glyph_metrics(em, &l.location)),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        let mut x = 0.0f32;
        for c in text.chars() {
            // The face's own glyph; else the fallback's; else the face's
            // "missing" box.
            let (which, id) = (0..2)
                .find_map(|i| {
                    let id = maps[i].as_ref()?.map(c).filter(|id| *id != GlyphId::NOTDEF)?;
                    Some((i, id))
                })
                .unwrap_or((0, GlyphId::NOTDEF));
            out.push((which, id, x));
            x += metrics[which].as_ref().and_then(|m| m.advance_width(id)).unwrap_or(0.0);
        }
        (out, x)
    }
}

impl Fonts for SystemFonts {
    fn measure(&mut self, text: &str, face: Face, k: f64) -> f64 {
        let key = (text.to_string(), face, scale_key(k));
        if let Some(w) = self.widths.get(&key) {
            return *w;
        }
        let w = self.layout(text, face, k).1.ceil() as f64;
        if self.widths.len() >= KEEP {
            self.widths.clear();
        }
        self.widths.insert(key, w);
        w
    }

    fn line_height(&mut self, face: Face, k: f64) -> f64 {
        let em = (face.points() * k) as f32;
        ((self.face(face).line_per_em * em).ceil() as f64).max(1.0)
    }

    fn render(&mut self, text: &str, face: Face, k: f64) -> Option<Rc<Mask>> {
        let key = (text.to_string(), face, scale_key(k));
        if let Some(m) = self.masks.get(&key) {
            return Some(m.clone());
        }
        let w = self.measure(text, face, k) as usize;
        let h = self.line_height(face, k) as usize;
        if w == 0 || h == 0 {
            return None;
        }
        let em = (face.points() * k) as f32;
        let mut cov = vec![0u8; w * h];
        let (glyphs, _) = self.layout(text, face, k);
        let loaded = self.fonts(face);
        let fonts = loaded.each_ref().map(|l| l.as_ref().and_then(|l| l.font()));
        let outlines = fonts.each_ref().map(|f| f.as_ref().map(|f| f.outline_glyphs()));
        for (which, id, x) in glyphs {
            let (Some(l), Some(outlines)) = (&loaded[which], &outlines[which]) else {
                continue;
            };
            let Some(glyph) = outlines.get(id) else {
                continue; // a space
            };
            let mut pen = Pen::new(point(x, l.ascent_per_em * em));
            if glyph
                .draw(DrawSettings::unhinted(Size::new(em), &l.location), &mut pen)
                .is_err()
            {
                continue;
            }
            pen.finish_contour();
            fill(&pen.pieces, &mut cov, w, h);
        }
        if self.masks.len() >= KEEP {
            self.masks.clear();
        }
        let m = Rc::new(Mask { w, h, cov });
        self.masks.insert(key, m.clone());
        Some(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square drawn as a font would (y up, from the baseline) fills its
    /// pixels, closed or not, and nothing outside it.
    #[test]
    fn outlines_fill_their_inside() {
        for close in [true, false] {
            let mut pen = Pen::new(point(2.0, 8.0));
            pen.move_to(0.0, 0.0);
            pen.line_to(4.0, 0.0);
            pen.quad_to(4.0, 2.0, 4.0, 4.0);
            pen.curve_to(3.0, 4.0, 1.0, 4.0, 0.0, 4.0);
            if close {
                pen.close();
            }
            pen.finish_contour();
            let (w, h) = (10, 10);
            let mut cov = vec![0u8; w * h];
            fill(&pen.pieces, &mut cov, w, h);
            for y in 0..h {
                for x in 0..w {
                    let inside = (2..6).contains(&x) && (4..8).contains(&y);
                    assert_eq!(
                        cov[y * w + x],
                        if inside { 255 } else { 0 },
                        "({x}, {y}) closed: {close}"
                    );
                }
            }
        }
        // Off the mask, broken, or nothing: no pixel, no panic.
        let mut cov = vec![0u8; 4];
        let far = [Piece::Line([point(-50.0, -50.0), point(-40.0, -30.0)])];
        fill(&far, &mut cov, 2, 2);
        let broken = [
            Piece::Line([point(0.0, 0.0), point(2.0, 2.0)]),
            Piece::Line([point(f32::NAN, 0.0), point(1.0, 1.0)]),
        ];
        fill(&broken, &mut cov, 2, 2);
        fill(&[], &mut cov, 2, 2);
        assert_eq!(cov, [0; 4]);
    }

    #[test]
    fn faces_ask_fontconfig_for_their_weight() {
        assert_eq!(pattern(Face::Label), "sans-serif:weight=semibold");
        assert_eq!(pattern(Face::Bubble), "sans-serif:weight=medium");
        assert_eq!(pattern(Face::Callout), "sans-serif:weight=regular");
        assert_eq!(pattern(Face::Mono), "monospace:weight=semibold");
    }

    /// Needs a font on this computer; skipped when there is none.
    #[test]
    fn text_is_measured_and_drawn_with_the_desktops_fonts() {
        let Ok(mut f) = SystemFonts::new() else {
            eprintln!("no font here: skipped");
            return;
        };
        let w1 = f.measure("Pensando", Face::Label, 1.0);
        let w2 = f.measure("Pensando", Face::Label, 2.0);
        assert!(w1 > 20.0 && w1 < 120.0, "{w1}");
        assert!(
            (w2 / w1 - 2.0).abs() < 0.2,
            "twice the scale, about twice as wide: {w1} {w2}"
        );
        assert!(f.measure("Pensando…", Face::Label, 1.0) > w1);
        assert_eq!(f.measure("", Face::Label, 1.0), 0.0);
        let h = f.line_height(Face::Bubble, 1.0);
        assert!((13.0..30.0).contains(&h), "{h}");
        let m = f.render("Olá, ação!", Face::Bubble, 1.0).unwrap();
        assert_eq!(
            (m.w, m.h),
            (f.measure("Olá, ação!", Face::Bubble, 1.0) as usize, h as usize)
        );
        let inked = m.cov.iter().filter(|&&c| c > 128).count();
        assert!(inked > 20 && inked < m.w * m.h / 2, "{inked} of {}", m.w * m.h);
        assert!(f.render("", Face::Bubble, 1.0).is_none());
        assert!(Rc::ptr_eq(&f.render("Olá, ação!", Face::Bubble, 1.0).unwrap(), &m));
    }
}
