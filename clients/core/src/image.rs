//! Screen pixels to the JPEG frames the brain gets: 32-bit rows (X11
//! ZPixmaps, Windows DIB sections) to RGB, windows painted onto a black canvas
//! (Private mode), masking, a box-filter downscale to the long-edge cap, and
//! JPEG. Pure, so it runs and is tested on every OS.

/// The other clients' defaults: long edge at most 1280 px, JPEG quality 70.
pub const MAX_EDGE: u32 = 1280;
pub const JPEG_QUALITY: u8 = 70;
/// Larger canvases are refused rather than allocated (bogus geometry).
pub const MAX_CANVAS_EDGE: u32 = 16_384;

/// Frame size with the long edge capped at `max_edge`, aspect kept, never
/// upscaled; rounded half away from zero like the Swift client.
pub fn fit_size(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= max_edge {
        return (width, height);
    }
    let k = max_edge as f64 / long as f64;
    let side = |v: u32| ((v as f64 * k).round() as u32).max(1);
    (side(width), side(height))
}

/// How the X server lays out one ZPixmap pixel (from its connection setup
/// and the visual of the drawable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub scanline_pad: u8,
    /// Image byte order MSBFirst (big endian pixels).
    pub msb_first: bool,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
}

impl PixelFormat {
    /// 24- and 32-bit TrueColor on a little-endian server: B, G, R, X bytes.
    /// Depth-32 (ARGB) windows use it too, alpha in the X byte, premultiplied.
    pub const BGRX: PixelFormat = PixelFormat {
        bits_per_pixel: 32,
        scanline_pad: 32,
        msb_first: false,
        red_mask: 0x00ff_0000,
        green_mask: 0x0000_ff00,
        blue_mask: 0x0000_00ff,
    };

    /// Bytes per scanline, padded to `scanline_pad` bits.
    pub fn stride(&self, width: u32) -> usize {
        let bits = width as usize * self.bits_per_pixel as usize;
        let pad = (self.scanline_pad as usize).max(8);
        bits.div_ceil(pad) * pad / 8
    }
}

fn channel_shift(mask: u32) -> Result<u32, String> {
    if mask == 0 || mask >> mask.trailing_zeros() != 0xff {
        return Err(format!("unsupported X11 color mask {mask:#x}"));
    }
    Ok(mask.trailing_zeros())
}

/// An RGB image, 3 bytes per pixel, rows top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// A rectangle in pixels: `[x, y, w, h]`.
pub type Rect = [i64; 4];

/// `r` minus `cut`: at most four rectangles.
pub fn subtract(r: Rect, cut: Rect) -> Vec<Rect> {
    let (x0, y0, x1, y1) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
    let (cx0, cy0) = (cut[0].max(x0), cut[1].max(y0));
    let (cx1, cy1) = ((cut[0] + cut[2]).min(x1), (cut[1] + cut[3]).min(y1));
    if r[2] <= 0 || r[3] <= 0 {
        return Vec::new();
    }
    if cx1 <= cx0 || cy1 <= cy0 {
        return vec![r];
    }
    let mut out = Vec::new();
    if cy0 > y0 {
        out.push([x0, y0, r[2], cy0 - y0]);
    }
    if cy1 < y1 {
        out.push([x0, cy1, r[2], y1 - cy1]);
    }
    if cx0 > x0 {
        out.push([x0, cy0, cx0 - x0, cy1 - cy0]);
    }
    if cx1 < x1 {
        out.push([cx1, cy0, x1 - cx1, cy1 - cy0]);
    }
    out
}

/// Past this many pieces a window counts as fully covered (fail closed).
pub const MAX_UNCOVERED_PARTS: usize = 512;

/// The parts of `r` that none of `above` covers.
pub fn uncovered(r: Rect, above: &[Rect]) -> Vec<Rect> {
    let mut parts = vec![r];
    for &a in above {
        parts = parts.into_iter().flat_map(|p| subtract(p, a)).collect();
        if parts.is_empty() || parts.len() > MAX_UNCOVERED_PARTS {
            return Vec::new();
        }
    }
    parts
}

fn clip(r: Rect, w: u32, h: u32) -> Option<(usize, usize, usize, usize)> {
    let x0 = r[0].max(0);
    let y0 = r[1].max(0);
    let x1 = r[0].saturating_add(r[2]).min(w as i64);
    let y1 = r[1].saturating_add(r[3]).min(h as i64);
    (x1 > x0 && y1 > y0).then_some((x0 as usize, y0 as usize, x1 as usize, y1 as usize))
}

impl Rgb {
    pub fn black(width: u32, height: u32) -> Result<Rgb, String> {
        if width == 0 || height == 0 || width > MAX_CANVAS_EDGE || height > MAX_CANVAS_EDGE {
            return Err(format!("refusing a {width}x{height} canvas"));
        }
        Ok(Rgb {
            width,
            height,
            data: vec![0; width as usize * height as usize * 3],
        })
    }

    /// Decode ZPixmap data as GetImage returns it.
    pub fn from_zpixmap(data: &[u8], width: u32, height: u32, f: &PixelFormat) -> Result<Rgb, String> {
        if !matches!(f.bits_per_pixel, 24 | 32) {
            return Err(format!(
                "unsupported X11 pixel format: {} bits per pixel",
                f.bits_per_pixel
            ));
        }
        let (rs, gs, bs) = (
            channel_shift(f.red_mask)?,
            channel_shift(f.green_mask)?,
            channel_shift(f.blue_mask)?,
        );
        let mut out = Rgb::black(width, height)?;
        let stride = f.stride(width);
        if data.len() < stride * height as usize {
            return Err("short X11 image".into());
        }
        let bpp = f.bits_per_pixel as usize / 8;
        let (w, fast) = (width as usize, *f == PixelFormat::BGRX);
        for (y, dst) in out.data.chunks_exact_mut(w * 3).enumerate() {
            let row = &data[y * stride..y * stride + w * bpp];
            if fast {
                for (d, s) in dst.chunks_exact_mut(3).zip(row.chunks_exact(4)) {
                    d.copy_from_slice(&[s[2], s[1], s[0]]);
                }
                continue;
            }
            for (d, s) in dst.chunks_exact_mut(3).zip(row.chunks_exact(bpp)) {
                let v = if f.msb_first {
                    s.iter().fold(0u32, |a, &b| (a << 8) | b as u32)
                } else {
                    s.iter().rev().fold(0u32, |a, &b| (a << 8) | b as u32)
                };
                d.copy_from_slice(&[(v >> rs) as u8, (v >> gs) as u8, (v >> bs) as u8]);
            }
        }
        Ok(out)
    }

    /// Copy `src` with its top-left at `(x, y)`, clipped to this canvas and
    /// to `within` (canvas pixels).
    pub fn paint(&mut self, src: &Rgb, x: i64, y: i64, within: Rect) {
        let Some((x0, y0, x1, y1)) = clip([x, y, src.width as i64, src.height as i64], self.width, self.height) else {
            return;
        };
        let Some((cx0, cy0, cx1, cy1)) = clip(within, self.width, self.height) else {
            return;
        };
        let (x0, y0, x1, y1) = (x0.max(cx0), y0.max(cy0), x1.min(cx1), y1.min(cy1));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (sw, dw) = (src.width as usize, self.width as usize);
        for row in y0..y1 {
            let sy = (row as i64 - y) as usize;
            let sx = (x0 as i64 - x) as usize;
            let s = &src.data[(sy * sw + sx) * 3..(sy * sw + sx + (x1 - x0)) * 3];
            self.data[(row * dw + x0) * 3..(row * dw + x1) * 3].copy_from_slice(s);
        }
    }

    /// Black out every pixel outside the `keep` rectangles.
    pub fn keep_only(&mut self, keep: &[Rect]) {
        let (w, h) = (self.width as usize, self.height as usize);
        let rects: Vec<_> = keep.iter().filter_map(|r| clip(*r, self.width, self.height)).collect();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for y in 0..h {
            spans.clear();
            spans.extend(rects.iter().filter(|r| r.1 <= y && y < r.3).map(|r| (r.0, r.2)));
            spans.sort_unstable();
            let row = &mut self.data[y * w * 3..(y + 1) * w * 3];
            let mut x = 0;
            for &(a, b) in &spans {
                if a > x {
                    row[x * 3..a * 3].fill(0);
                }
                x = x.max(b);
            }
            row[x * 3..].fill(0);
        }
    }

    /// Black out one rectangle.
    pub fn black_out(&mut self, r: Rect) {
        let Some((x0, y0, x1, y1)) = clip(r, self.width, self.height) else {
            return;
        };
        let w = self.width as usize;
        for y in y0..y1 {
            self.data[(y * w + x0) * 3..(y * w + x1) * 3].fill(0);
        }
    }

    /// Area-average (box filter) resize; each source pixel counts once.
    pub fn downscale(&self, width: u32, height: u32) -> Rgb {
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        let (sw, sh, dw, dh) = (
            self.width as usize,
            self.height as usize,
            width.max(1) as usize,
            height.max(1) as usize,
        );
        let span = |i: usize, s: usize, d: usize| {
            let a = (i * s / d).min(s - 1);
            (a, ((i + 1) * s / d).clamp(a + 1, s))
        };
        let xs: Vec<(usize, usize)> = (0..dw).map(|x| span(x, sw, dw)).collect();
        let mut out = vec![0u8; dw * dh * 3];
        let mut acc = vec![0u32; dw * 3];
        for y in 0..dh {
            let (y0, y1) = span(y, sh, dh);
            acc.fill(0);
            for sy in y0..y1 {
                let row = &self.data[sy * sw * 3..(sy + 1) * sw * 3];
                for (a, &(x0, x1)) in acc.chunks_exact_mut(3).zip(&xs) {
                    for p in row[x0 * 3..x1 * 3].chunks_exact(3) {
                        a[0] += p[0] as u32;
                        a[1] += p[1] as u32;
                        a[2] += p[2] as u32;
                    }
                }
            }
            for (dx, (a, &(x0, x1))) in acc.chunks_exact(3).zip(&xs).enumerate() {
                let n = ((x1 - x0) * (y1 - y0)) as u32;
                for c in 0..3 {
                    out[(y * dw + dx) * 3 + c] = ((a[c] + n / 2) / n) as u8;
                }
            }
        }
        Rgb {
            width: dw as u32,
            height: dh as u32,
            data: out,
        }
    }

    pub fn jpeg(&self, quality: u8) -> Result<Vec<u8>, String> {
        let (w, h) = (u16::try_from(self.width), u16::try_from(self.height));
        let (Ok(w), Ok(h)) = (w, h) else {
            return Err("frame too large for JPEG".into());
        };
        let mut out = Vec::new();
        jpeg_encoder::Encoder::new(&mut out, quality)
            .encode(&self.data, w, h, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| format!("JPEG: {e}"))?;
        Ok(out)
    }

    /// Downscale to the frame cap and encode: `(jpeg, width, height)`.
    pub fn frame(&self) -> Result<(Vec<u8>, u32, u32), String> {
        let (w, h) = fit_size(self.width, self.height, MAX_EDGE);
        let small = self.downscale(w, h);
        Ok((small.jpeg(JPEG_QUALITY)?, w, h))
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = (y as usize * self.width as usize + x as usize) * 3;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: [u8; 3]) -> Rgb {
        Rgb {
            width: w,
            height: h,
            data: c.iter().copied().cycle().take(w as usize * h as usize * 3).collect(),
        }
    }

    #[test]
    fn fit_size_caps_the_long_edge_like_the_other_clients() {
        assert_eq!(fit_size(1920, 1080, 1280), (1280, 720));
        assert_eq!(fit_size(3840, 2160, 1280), (1280, 720));
        assert_eq!(fit_size(1000, 3000, 1280), (427, 1280));
        assert_eq!(fit_size(800, 600, 1280), (800, 600), "never upscaled");
        assert_eq!(fit_size(5000, 1, 1280), (1280, 1));
    }

    #[test]
    fn decodes_bgrx_and_other_layouts() {
        // Two pixels, red then blue, 32 bpp little endian (B G R X).
        let rgb = Rgb::from_zpixmap(&[0, 0, 255, 0, 255, 0, 0, 0], 2, 1, &PixelFormat::BGRX).unwrap();
        assert_eq!(rgb.data, vec![255, 0, 0, 0, 0, 255]);
        // The same pixels, big endian (X R G B).
        let msb = PixelFormat {
            msb_first: true,
            ..PixelFormat::BGRX
        };
        let rgb = Rgb::from_zpixmap(&[0, 255, 0, 0, 0, 0, 0, 255], 2, 1, &msb).unwrap();
        assert_eq!(rgb.data, vec![255, 0, 0, 0, 0, 255]);
        // 24 bpp packed, rows padded to 32 bits: one green pixel per 4-byte row.
        let packed = PixelFormat {
            bits_per_pixel: 24,
            ..PixelFormat::BGRX
        };
        assert_eq!(packed.stride(1), 4);
        let rgb = Rgb::from_zpixmap(&[0, 255, 0, 9, 0, 255, 0, 9], 1, 2, &packed).unwrap();
        assert_eq!(rgb.data, vec![0, 255, 0, 0, 255, 0]);
        assert!(
            Rgb::from_zpixmap(&[0; 4], 2, 1, &PixelFormat::BGRX).is_err(),
            "short data"
        );
        let wide = PixelFormat {
            bits_per_pixel: 16,
            ..PixelFormat::BGRX
        };
        assert!(Rgb::from_zpixmap(&[0; 4], 2, 1, &wide).is_err());
        let odd = PixelFormat {
            red_mask: 0xf800,
            ..PixelFormat::BGRX
        };
        assert!(Rgb::from_zpixmap(&[0; 8], 2, 1, &odd).is_err());
        assert!(Rgb::black(0, 1).is_err() && Rgb::black(MAX_CANVAS_EDGE + 1, 1).is_err());
    }

    #[test]
    fn paints_clipped_and_masks_outside_the_kept_rects() {
        let mut canvas = Rgb::black(10, 10).unwrap();
        let win = solid(4, 4, [9, 9, 9]);
        canvas.paint(&win, -2, 8, [0, 0, 10, 10]); // only its top-right 2x2 corner fits
        assert_eq!(canvas.pixel(0, 8), [9, 9, 9]);
        assert_eq!(canvas.pixel(1, 9), [9, 9, 9]);
        assert_eq!(canvas.pixel(2, 8), [0, 0, 0]);
        let mut canvas = Rgb::black(10, 10).unwrap();
        canvas.paint(&solid(10, 10, [5, 5, 5]), 0, 0, [2, 2, 3, 3]); // clipped to `within`
        assert_eq!(
            (canvas.pixel(2, 2), canvas.pixel(4, 4), canvas.pixel(5, 5)),
            ([5; 3], [5; 3], [0; 3])
        );

        let mut full = solid(10, 10, [7, 7, 7]);
        full.keep_only(&[[1, 1, 2, 2], [2, 2, 3, 1], [50, 50, 5, 5]]);
        let kept: Vec<(u32, u32)> = (0..10)
            .flat_map(|y| (0..10).map(move |x| (x, y)))
            .filter(|&(x, y)| full.pixel(x, y) != [0; 3])
            .collect();
        assert_eq!(kept, vec![(1, 1), (2, 1), (1, 2), (2, 2), (3, 2), (4, 2)]);
        full.black_out([0, 0, 2, 2]);
        assert_eq!(full.pixel(1, 1), [0; 3]);
    }

    #[test]
    fn uncovered_parts_leave_out_every_window_above() {
        let area = |parts: &[Rect]| parts.iter().map(|r| r[2] * r[3]).sum::<i64>();
        assert_eq!(
            subtract([0, 0, 10, 10], [20, 20, 5, 5]),
            vec![[0, 0, 10, 10]],
            "no overlap"
        );
        assert_eq!(
            subtract([0, 0, 10, 10], [-5, -5, 50, 50]),
            Vec::<Rect>::new(),
            "fully covered"
        );
        let ring = subtract([0, 0, 10, 10], [3, 3, 4, 4]);
        assert_eq!((ring.len(), area(&ring)), (4, 100 - 16));
        let parts = uncovered([0, 0, 100, 100], &[[50, 0, 50, 100], [0, 50, 100, 50]]);
        assert_eq!(parts, vec![[0, 0, 50, 50]]);
        // No piece of what is left overlaps a window above.
        let above = [[10, 10, 30, 30], [25, 5, 10, 80], [60, 60, 100, 100]];
        let parts = uncovered([0, 0, 100, 100], &above);
        for p in &parts {
            for a in &above {
                assert_eq!(subtract(*p, *a), vec![*p], "{p:?} overlaps {a:?}");
            }
        }
        assert_eq!(
            area(&parts),
            10_000 - (900 + 800 - 10 * 30) - 40 * 40,
            "the union of what covers it"
        );
        let many: Vec<Rect> = (0..100)
            .flat_map(|i| [[i * 3, 0, 1, 1000], [0, i * 3, 1000, 1]])
            .collect();
        assert!(
            uncovered([0, 0, 1000, 1000], &many).is_empty(),
            "too many pieces: treated as covered"
        );
    }

    #[test]
    fn box_downscale_averages_and_frames_encode() {
        let mut img = solid(4, 2, [0, 0, 0]);
        for x in 0..2 {
            for y in 0..2 {
                let i = (y * 4 + x) * 3;
                img.data[i..i + 3].copy_from_slice(&[200, 100, 40]);
            }
        }
        let small = img.downscale(2, 1);
        assert_eq!(small.data, vec![200, 100, 40, 0, 0, 0]);
        let odd = solid(3, 3, [30, 60, 90]).downscale(2, 2);
        assert_eq!(odd.data, [30, 60, 90].repeat(4));

        let big = solid(1920, 1080, [10, 200, 30]);
        let (jpeg, w, h) = big.frame().unwrap();
        assert_eq!((w, h), (1280, 720));
        assert_eq!(&jpeg[..3], &[0xff, 0xd8, 0xff], "a JPEG SOI marker");
        assert!(jpeg.len() < 200_000);
    }
}
