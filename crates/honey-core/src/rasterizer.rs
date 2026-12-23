//! Analytic fractional subpixel area rasterizer.
//!
//! Replicates Quartz anti-hinting philosophy: outlines retain their natural Bezier geometry
//! and are sampled with subpixel fractional offsets (1/64 pixel precision) without grid snapping.

use crate::fastmath::ceil_nonneg;

/// 2D point with subpixel floating-point coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Vector path segment.
#[derive(Debug, Clone)]
pub enum PathSegment {
    MoveTo(Point),
    LineTo(Point),
    QuadTo(Point, Point),
    CubicTo(Point, Point, Point),
    Close,
}

/// Vector glyph outline made of multiple contours.
#[derive(Debug, Clone, Default)]
pub struct GlyphOutline {
    pub segments: Vec<PathSegment>,
}

impl GlyphOutline {
    pub fn new() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        self.segments.push(PathSegment::MoveTo(Point::new(x, y)));
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        self.segments.push(PathSegment::LineTo(Point::new(x, y)));
    }

    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.segments
            .push(PathSegment::QuadTo(Point::new(cx, cy), Point::new(x, y)));
    }

    pub fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        self.segments.push(PathSegment::CubicTo(
            Point::new(c1x, c1y),
            Point::new(c2x, c2y),
            Point::new(x, y),
        ));
    }

    pub fn close(&mut self) {
        self.segments.push(PathSegment::Close);
    }
}


/// Rasterized 8-bit grayscale glyph bitmap.
#[derive(Debug, Clone)]
pub struct RasterBitmap {
    pub width: usize,
    pub height: usize,
    pub left: i32,
    pub top: i32,
    pub buffer: Vec<u8>,
}

/// Maximum deviation (in pixels) tolerated between a Bezier curve and its flattened polyline.
const FLATTEN_TOLERANCE: f32 = 0.03;
/// Hard cap on subdivisions per curve segment to bound work on degenerate input.
const MAX_CURVE_SUBDIVISIONS: usize = 64;

/// Analytic area rasterizer for Quartz-grade glyph rendering.
///
/// Coverage is computed exactly from the signed area swept by every edge inside each pixel
/// (no supersampling, no grid snapping). Curves are flattened adaptively so that the polyline
/// never deviates more than `FLATTEN_TOLERANCE` pixels from the true Bezier contour.
pub struct QuartzRasterizer {
    width: usize,
    height: usize,
    subpixel_offset_x: f32,
    subpixel_offset_y: f32,
}

/// Signed-area accumulation buffer. Each row has `width + 2` cells so that edges touching the
/// right border never spill into the next row.
struct Accumulator {
    width: usize,
    height: usize,
    stride: usize,
    cells: Vec<f32>,
}

impl Accumulator {
    /// Accumulator over a recycled cell buffer (cleared and resized, no new allocation once the
    /// buffer has grown to the largest glyph seen).
    fn with_cells(width: usize, height: usize, mut cells: Vec<f32>) -> Self {
        let stride = width + 2;
        cells.clear();
        cells.resize(stride * height, 0.0);
        Self {
            width,
            height,
            stride,
            cells,
        }
    }

    /// Accumulate one straight edge from `p0` to `p1` (pixel coordinates, y grows downwards).
    fn line(&mut self, p0: Point, p1: Point) {
        if (p0.y - p1.y).abs() <= f32::EPSILON {
            return;
        }
        // Edge direction and left/right order are close to random from one edge to the next:
        // everything below uses selects instead of branches the CPU would mispredict.
        let dir = (p1.y - p0.y).signum();
        let max_x = self.width as f32;
        // Same quotient in both directions (numerator and denominator just swap sign).
        let dxdy = (p1.x - p0.x) / (p1.y - p0.y);
        let top_x = if p0.y < p1.y { p0.x } else { p1.x };
        let top_y = min(p0.y, p1.y);

        let y_start = max(top_y, 0.0);
        let y_end = min(max(p0.y, p1.y), self.height as f32);
        if y_start >= y_end {
            return;
        }
        let mut x = top_x + (y_start - top_y) * dxdy;
        if !(x.is_finite() && dxdy.is_finite()) {
            return;
        }
        let first = y_start as usize;
        let mut row_f = first as f32;

        if dxdy == 0.0 {
            // Vertical stem edge: the column and its split are the same on every row.
            let xa = min(max(x, 0.0), max_x);
            let col = trunc_index(xa);
            let mid = 0.5 * (xa + xa) - col as f32;
            for cells in self.cells.chunks_exact_mut(self.stride).skip(first) {
                if row_f >= y_end {
                    break;
                }
                let row_top = max(row_f, y_start);
                row_f += 1.0;
                let d = (min(row_f, y_end) - row_top) * dir;
                if let Some([c0, c1]) = cells.get_mut(col..col + 2) {
                    *c0 += d - d * mid;
                    *c1 += d * mid;
                }
            }
            return;
        }

        for cells in self.cells.chunks_exact_mut(self.stride).skip(first) {
            if row_f >= y_end {
                break;
            }
            let row_top = max(row_f, y_start);
            row_f += 1.0;
            let dy = min(row_f, y_end) - row_top;
            let x_next = x + dxdy * dy;
            let d = dy * dir;

            let xa = min(max(x, 0.0), max_x);
            let xb = min(max(x_next, 0.0), max_x);
            let (x0, x1) = (min(xa, xb), max(xa, xb));
            // x0, x1 are finite and clamped to [0, width]: exact inline floor/ceil.
            let x0i = trunc_index(x0);
            let x0_floor = x0i as f32;
            let x1t = trunc_index(x1);
            let x1i = x1t + usize::from((x1t as f32) < x1);

            // Every column below is at most `x1i.max(x0i + 1) <= width + 1`, inside the row.
            if x1i <= x0i + 1 {
                // Edge stays within a single pixel column on this row.
                let right = d * (0.5 * (xa + xb) - x0_floor);
                if let Some([c0, c1]) = cells.get_mut(x0i..x0i + 2) {
                    *c0 += d - right;
                    *c1 += right;
                }
            } else if let Some(span) = cells.get_mut(x0i..=x1i) {
                let s = 1.0 / (x1 - x0);
                let x0f = x0 - x0_floor;
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = x1 - x1i as f32 + 1.0;
                let am = 0.5 * s * x1f * x1f;
                let n = span.len() - 1;
                span[0] += d * a0;
                if n == 2 {
                    span[1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - x0f);
                    span[1] += d * (a1 - a0);
                    for c in &mut span[2..n - 1] {
                        *c += d * s;
                    }
                    let a2 = a1 + (n - 3) as f32 * s;
                    span[n - 1] += d * (1.0 - a2 - am);
                }
                span[n] += d * am;
            }

            x = x_next;
        }
    }

    fn quad(&mut self, p0: Point, c: Point, p2: Point) {
        let ddx = p0.x - 2.0 * c.x + p2.x;
        let ddy = p0.y - 2.0 * c.y + p2.y;
        let dd2 = ddx * ddx + ddy * ddy;
        let n = quad_subdivisions(dd2);
        let inv = n as f32;
        let mut prev = p0;
        for step in 1..n {
            let t = step as f32 / inv;
            let it = 1.0 - t;
            let (w0, w1, w2) = (it * it, 2.0 * it * t, t * t);
            let pt = Point::new(w0 * p0.x + w1 * c.x + w2 * p2.x, w0 * p0.y + w1 * c.y + w2 * p2.y);
            self.line(prev, pt);
            prev = pt;
        }
        self.line(prev, p2);
    }

    fn cubic(&mut self, p0: Point, c1: Point, c2: Point, p3: Point) {
        let len = |x: f32, y: f32| (x * x + y * y).sqrt();
        let dd1 = len(p0.x - 2.0 * c1.x + c2.x, p0.y - 2.0 * c1.y + c2.y);
        let dd2 = len(c1.x - 2.0 * c2.x + p3.x, c1.y - 2.0 * c2.y + p3.y);
        let dd = dd1.max(dd2);
        let n = subdivisions((0.75 * dd / FLATTEN_TOLERANCE).sqrt());
        let inv = n as f32;
        let mut prev = p0;
        for step in 1..n {
            let t = step as f32 / inv;
            let it = 1.0 - t;
            let (w0, w1, w2, w3) = (it * it * it, 3.0 * it * it * t, 3.0 * it * t * t, t * t * t);
            let pt = Point::new(
                w0 * p0.x + w1 * c1.x + w2 * c2.x + w3 * p3.x,
                w0 * p0.y + w1 * c1.y + w2 * c2.y + w3 * p3.y,
            );
            self.line(prev, pt);
            prev = pt;
        }
        self.line(prev, p3);
    }

    /// Integrate the signed area deltas row by row into an 8-bit coverage mask (non-zero rule):
    /// one `width`-byte row every `pitch` bytes of `dst` (top-down).
    fn write_mask(&self, dst: &mut [u8], pitch: usize) {
        if self.width == 0 {
            return;
        }
        for (cells, out) in self.cells.chunks_exact(self.stride).zip(dst.chunks_mut(pitch)) {
            let Some(out) = out.get_mut(..self.width) else {
                return;
            };
            let mut acc = 0.0f32;
            let mut value = 0u8;
            let (blocks, tail) = cells[..self.width].as_chunks::<4>();
            let (out_blocks, out_tail) = out.as_chunks_mut::<4>();
            for (block, px) in blocks.iter().zip(out_blocks) {
                // Most of a mask is background or interior, where no edge touches the cells and
                // the coverage simply repeats: skip the four dependent additions.
                if all_zero(block) {
                    *px = [value; 4];
                    continue;
                }
                for (cell, px) in block.iter().zip(px) {
                    acc += *cell;
                    value = coverage(acc);
                    *px = value;
                }
            }
            for (cell, px) in tail.iter().zip(out_tail) {
                acc += *cell;
                *px = coverage(acc);
            }
        }
    }
}

/// Whether the four cells are +0.0: no edge crossed them (or their contributions cancelled).
#[inline(always)]
fn all_zero(cells: &[f32; 4]) -> bool {
    cells.iter().fold(0, |bits, c| bits | c.to_bits()) == 0
}

/// Non-zero winding coverage of an accumulated area: `min(|area|, 1) * 255` rounded to nearest.
#[inline(always)]
fn coverage(area: f32) -> u8 {
    // At most 255.5: `trunc_index` range holds.
    trunc_index(min(area.abs(), 1.0) * 255.0 + 0.5) as u8
}

/// `minss` / `maxss`: operands are never NaN here, so the NaN handling of `f32::min` and
/// `f32::max` (several extra instructions each) is not needed.
#[inline(always)]
fn min(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

#[inline(always)]
fn max(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

/// Truncate a finite, non-negative coordinate no larger than the bitmap width.
#[inline(always)]
fn trunc_index(x: f32) -> usize {
    debug_assert!((0.0..=i32::MAX as f32 / 2.0).contains(&x));
    // SAFETY: callers pass finite values clamped to [0, width], and a bitmap edge is far below
    // 2^31. The saturating `as` cast costs three extra comparisons on every edge/row crossing.
    unsafe { x.to_int_unchecked::<i32>() as usize }
}

/// Largest squared second difference that `n` segments (n = 1..=6) still flatten within
/// `FLATTEN_TOLERANCE`: the exact `f32` breakpoints of `quad_subdivisions_exact`.
const QUAD_BREAKPOINTS: [f32; 6] = [
    f32::from_bits(0x3D6B_EDFE), // 0.0576
    f32::from_bits(0x3F6B_EDFE), // 0.9216
    f32::from_bits(0x4095_4C98), // 4.6656
    f32::from_bits(0x416B_EDFE), // 14.7456
    f32::from_bits(0x4210_0002), // 36.0
    f32::from_bits(0x4295_4C98), // 74.6496
];

/// Segments for a quadratic curve with squared second difference `dd2`.
#[inline(always)]
fn quad_subdivisions(dd2: f32) -> usize {
    if dd2 <= QUAD_BREAKPOINTS[5] {
        // Text sizes: a table lookup instead of two square roots and a division.
        1 + QUAD_BREAKPOINTS[..5].iter().map(|&b| usize::from(dd2 > b)).sum::<usize>()
    } else {
        quad_subdivisions_exact(dd2)
    }
}

fn quad_subdivisions_exact(dd2: f32) -> usize {
    subdivisions((dd2.sqrt() / (8.0 * FLATTEN_TOLERANCE)).sqrt())
}

/// `ceil(n)` limited to `1..=MAX_CURVE_SUBDIVISIONS`.
#[inline(always)]
fn subdivisions(n: f32) -> usize {
    (ceil_nonneg(n.min(MAX_CURVE_SUBDIVISIONS as f32)) as usize).max(1)
}

/// Streaming rasterizer: path operations go straight into the accumulation buffer, without an
/// intermediate segment list. Open contours are closed implicitly (non-zero fill semantics of
/// FreeType and CoreGraphics).
pub struct PathRasterizer {
    acc: Accumulator,
    curr: Point,
    start: Point,
    open: bool,
}

impl PathRasterizer {
    /// Rasterizer for a `width` x `height` mask using `cells` as recyclable scratch: the glyph
    /// cache hot path allocates nothing.
    pub fn new(width: usize, height: usize, cells: Vec<f32>) -> Self {
        Self {
            acc: Accumulator::with_cells(width, height, cells),
            curr: Point::default(),
            start: Point::default(),
            open: false,
        }
    }

    #[inline]
    pub fn move_to(&mut self, p: Point) {
        if self.open {
            self.acc.line(self.curr, self.start);
        }
        self.curr = p;
        self.start = p;
        self.open = true;
    }

    #[inline]
    pub fn line_to(&mut self, p: Point) {
        self.acc.line(self.curr, p);
        self.curr = p;
    }

    #[inline]
    pub fn quad_to(&mut self, c: Point, p: Point) {
        self.acc.quad(self.curr, c, p);
        self.curr = p;
    }

    #[inline]
    pub fn cubic_to(&mut self, c1: Point, c2: Point, p: Point) {
        self.acc.cubic(self.curr, c1, c2, p);
        self.curr = p;
    }

    #[inline]
    pub fn close(&mut self) {
        self.acc.line(self.curr, self.start);
        self.curr = self.start;
        self.open = false;
    }

    /// Write the coverage mask into `dst` (rows of `width` bytes every `pitch` bytes).
    pub fn write_mask(&mut self, dst: &mut [u8], pitch: usize) {
        if self.open {
            self.close();
        }
        self.acc.write_mask(dst, pitch.max(self.acc.width));
    }

    /// Give the scratch buffer back for the next glyph.
    pub fn into_cells(self) -> Vec<f32> {
        self.acc.cells
    }
}

impl QuartzRasterizer {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            subpixel_offset_x: 0.0,
            subpixel_offset_y: 0.0,
        }
    }

    /// Set fractional subpixel offset (e.g. 0.0, 0.25, 0.5, 0.75).
    pub fn with_subpixel_offset(mut self, x: f32, y: f32) -> Self {
        self.subpixel_offset_x = x.fract();
        self.subpixel_offset_y = y.fract();
        self
    }

    /// Rasterize an outline into an 8-bit coverage mask.
    ///
    /// Open contours are closed implicitly, matching the non-zero fill semantics of FreeType
    /// and CoreGraphics.
    pub fn rasterize(&self, outline: &GlyphOutline) -> RasterBitmap {
        let shift = |p: &Point| Point::new(p.x + self.subpixel_offset_x, p.y + self.subpixel_offset_y);
        let mut raster = PathRasterizer::new(self.width, self.height, Vec::new());
        for seg in &outline.segments {
            match seg {
                PathSegment::MoveTo(p) => raster.move_to(shift(p)),
                PathSegment::LineTo(p) => raster.line_to(shift(p)),
                PathSegment::QuadTo(c, p) => raster.quad_to(shift(c), shift(p)),
                PathSegment::CubicTo(c1, c2, p) => raster.cubic_to(shift(c1), shift(c2), shift(p)),
                PathSegment::Close => raster.close(),
            }
        }
        let mut buffer = vec![0u8; self.width * self.height];
        raster.write_mask(&mut buffer, self.width);
        RasterBitmap {
            width: self.width,
            height: self.height,
            left: 0,
            top: 0,
            buffer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rasterize_rectangle() {
        let mut outline = GlyphOutline::new();
        outline.move_to(2.0, 2.0);
        outline.line_to(6.0, 2.0);
        outline.line_to(6.0, 6.0);
        outline.line_to(2.0, 6.0);
        outline.close();

        let rasterizer = QuartzRasterizer::new(8, 8);
        let bmp = rasterizer.rasterize(&outline);

        // Center pixels (3, 3), (4, 4) should be fully covered (255)
        assert_eq!(bmp.buffer[3 * 8 + 3], 255);
        assert_eq!(bmp.buffer[4 * 8 + 4], 255);
        // Outer pixels should be 0
        assert_eq!(bmp.buffer[0 * 8 + 0], 0);
    }

    fn rect(outline: &mut GlyphOutline, x0: f32, y0: f32, x1: f32, y1: f32) {
        outline.move_to(x0, y0);
        outline.line_to(x1, y0);
        outline.line_to(x1, y1);
        outline.line_to(x0, y1);
        outline.close();
    }

    #[test]
    fn test_fractional_edges_are_exact_area() {
        // A stem covering half of column 2 and half of column 5, with a quarter-pixel top edge.
        let mut outline = GlyphOutline::new();
        rect(&mut outline, 2.5, 1.75, 5.5, 6.0);
        let bmp = QuartzRasterizer::new(8, 8).rasterize(&outline);
        assert_eq!(bmp.buffer[3 * 8 + 2], 128, "half-covered left column");
        assert_eq!(bmp.buffer[3 * 8 + 5], 128, "half-covered right column");
        assert_eq!(bmp.buffer[3 * 8 + 3], 255, "interior");
        assert_eq!(bmp.buffer[8 + 3], 64, "quarter-covered top row");
        assert_eq!(bmp.buffer[8 + 2], 32, "corner pixel = 0.5 * 0.25");
    }

    #[test]
    fn test_diagonal_triangle_area() {
        // Right triangle filling exactly half of a 4x4 square: total ink = 8 px.
        let mut outline = GlyphOutline::new();
        outline.move_to(0.0, 0.0);
        outline.line_to(4.0, 4.0);
        outline.line_to(0.0, 4.0);
        outline.close();
        let bmp = QuartzRasterizer::new(4, 4).rasterize(&outline);
        let ink: u32 = bmp.buffer.iter().map(|&v| v as u32).sum();
        assert!((ink as i32 - 8 * 255).abs() <= 4, "ink {ink}");
        // Pixels cut by the diagonal are exactly half covered.
        for i in 0..4 {
            assert_eq!(bmp.buffer[i * 4 + i], 128);
        }
    }

    #[test]
    fn test_subpixel_offset_migrates_coverage() {
        let mut outline = GlyphOutline::new();
        rect(&mut outline, 2.0, 0.0, 3.0, 4.0);
        let base = QuartzRasterizer::new(6, 4).rasterize(&outline);
        let shifted = QuartzRasterizer::new(6, 4)
            .with_subpixel_offset(0.25, 0.0)
            .rasterize(&outline);
        assert_eq!(base.buffer[2], 255);
        assert_eq!(shifted.buffer[2], 191);
        assert_eq!(shifted.buffer[3], 64);
    }

    #[test]
    fn test_overlapping_contours_nonzero() {
        // Variable fonts ship overlapping contours; the overlap must not exceed full coverage
        // nor cancel out.
        let mut outline = GlyphOutline::new();
        rect(&mut outline, 1.0, 1.0, 5.0, 5.0);
        rect(&mut outline, 3.0, 3.0, 7.0, 7.0);
        let bmp = QuartzRasterizer::new(8, 8).rasterize(&outline);
        assert_eq!(bmp.buffer[4 * 8 + 4], 255);
        assert_eq!(bmp.buffer[2 * 8 + 2], 255);
        assert_eq!(bmp.buffer[6 * 8 + 6], 255);
        assert_eq!(bmp.buffer[2 * 8 + 6], 0);
    }

    #[test]
    fn test_quad_breakpoints_match_square_roots() {
        for b in QUAD_BREAKPOINTS {
            for bits in b.to_bits() - 2000..b.to_bits() + 2000 {
                let dd2 = f32::from_bits(bits);
                assert_eq!(quad_subdivisions(dd2), quad_subdivisions_exact(dd2), "{dd2}");
            }
        }
        let mut dd2 = 0.0f32;
        while dd2 < 100.0 {
            assert_eq!(quad_subdivisions(dd2), quad_subdivisions_exact(dd2), "{dd2}");
            dd2 += 0.0007;
        }
    }

    #[test]
    fn test_counter_contour_is_hollow() {
        // Outer clockwise square with an inner counter-clockwise hole (like 'o').
        let mut outline = GlyphOutline::new();
        rect(&mut outline, 0.0, 0.0, 8.0, 8.0);
        outline.move_to(2.0, 2.0);
        outline.line_to(2.0, 6.0);
        outline.line_to(6.0, 6.0);
        outline.line_to(6.0, 2.0);
        outline.close();
        let bmp = QuartzRasterizer::new(8, 8).rasterize(&outline);
        assert_eq!(bmp.buffer[4 * 8 + 4], 0);
        assert_eq!(bmp.buffer[8 + 1], 255);
    }

    #[test]
    fn test_curve_flattening_matches_circle_area() {
        // Circle of radius 20 built from 4 cubic arcs: area = pi * r^2.
        let r = 20.0f32;
        let k = 0.552_284_8 * r;
        let (cx, cy) = (24.0f32, 24.0f32);
        let mut outline = GlyphOutline::new();
        outline.move_to(cx + r, cy);
        outline.cubic_to(cx + r, cy + k, cx + k, cy + r, cx, cy + r);
        outline.cubic_to(cx - k, cy + r, cx - r, cy + k, cx - r, cy);
        outline.cubic_to(cx - r, cy - k, cx - k, cy - r, cx, cy - r);
        outline.cubic_to(cx + k, cy - r, cx + r, cy - k, cx + r, cy);
        outline.close();
        let bmp = QuartzRasterizer::new(48, 48).rasterize(&outline);
        let area: f64 = bmp.buffer.iter().map(|&v| v as f64 / 255.0).sum();
        let expected = std::f64::consts::PI * (r as f64) * (r as f64);
        assert!((area - expected).abs() / expected < 0.002, "area {area} vs {expected}");
    }
}
