//! Analytic fractional subpixel area rasterizer.
//!
//! Replicates Quartz anti-hinting philosophy: outlines retain their natural Bezier geometry
//! and are sampled with subpixel fractional offsets (1/64 pixel precision) without grid snapping.

use crate::fastmath::{ceil_nonneg, floor_nonneg};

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
    fn new(width: usize, height: usize) -> Self {
        Self::with_cells(width, height, Vec::new())
    }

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

    #[inline(always)]
    fn add(&mut self, row: usize, col: isize, value: f32) {
        let col = col.clamp(0, self.stride as isize - 1) as usize;
        self.cells[row * self.stride + col] += value;
    }

    /// Accumulate one straight edge from `p0` to `p1` (pixel coordinates, y grows downwards).
    fn line(&mut self, p0: Point, p1: Point) {
        if (p0.y - p1.y).abs() <= f32::EPSILON {
            return;
        }
        let (dir, top, bottom) = if p0.y < p1.y {
            (1.0f32, p0, p1)
        } else {
            (-1.0f32, p1, p0)
        };
        let max_x = self.width as f32;
        let dxdy = (bottom.x - top.x) / (bottom.y - top.y);

        let y_start = top.y.max(0.0);
        let y_end = bottom.y.min(self.height as f32);
        if y_start >= y_end {
            return;
        }
        let mut x = top.x + (y_start - top.y) * dxdy;
        let mut row = y_start as usize;

        while row < self.height && (row as f32) < y_end {
            let row_top = (row as f32).max(y_start);
            let row_bottom = ((row + 1) as f32).min(y_end);
            let dy = row_bottom - row_top;
            let x_next = x + dxdy * dy;
            let d = dy * dir;

            let xa = x.clamp(0.0, max_x);
            let xb = x_next.clamp(0.0, max_x);
            let (x0, x1) = if xa < xb { (xa, xb) } else { (xb, xa) };
            // x0, x1 are clamped to [0, width]: exact inline floor/ceil (no libm call).
            let x0_floor = floor_nonneg(x0);
            let x0i = x0_floor as isize;
            let x1_ceil = ceil_nonneg(x1);
            let x1i = x1_ceil as isize;

            if x1i <= x0i + 1 {
                // Edge stays within a single pixel column on this row.
                let mid = 0.5 * (xa + xb) - x0_floor;
                self.add(row, x0i, d - d * mid);
                self.add(row, x0i + 1, d * mid);
            } else {
                let s = 1.0 / (x1 - x0);
                let x0f = x0 - x0_floor;
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = x1 - x1_ceil + 1.0;
                let am = 0.5 * s * x1f * x1f;
                self.add(row, x0i, d * a0);
                if x1i == x0i + 2 {
                    self.add(row, x0i + 1, d * (1.0 - a0 - am));
                } else {
                    let a1 = s * (1.5 - x0f);
                    self.add(row, x0i + 1, d * (a1 - a0));
                    for xi in (x0i + 2)..(x1i - 1) {
                        self.add(row, xi, d * s);
                    }
                    let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                    self.add(row, x1i - 1, d * (1.0 - a2 - am));
                }
                self.add(row, x1i, d * am);
            }

            x = x_next;
            row += 1;
        }
    }

    fn quad(&mut self, p0: Point, c: Point, p2: Point) {
        let ddx = p0.x - 2.0 * c.x + p2.x;
        let ddy = p0.y - 2.0 * c.y + p2.y;
        let dd = (ddx * ddx + ddy * ddy).sqrt();
        let n = (ceil_nonneg((dd / (8.0 * FLATTEN_TOLERANCE)).sqrt()) as usize).clamp(1, MAX_CURVE_SUBDIVISIONS);
        let mut prev = p0;
        for step in 1..=n {
            let t = step as f32 / n as f32;
            let it = 1.0 - t;
            let pt = Point::new(
                it * it * p0.x + 2.0 * it * t * c.x + t * t * p2.x,
                it * it * p0.y + 2.0 * it * t * c.y + t * t * p2.y,
            );
            self.line(prev, pt);
            prev = pt;
        }
    }

    fn cubic(&mut self, p0: Point, c1: Point, c2: Point, p3: Point) {
        let len = |x: f32, y: f32| (x * x + y * y).sqrt();
        let dd1 = len(p0.x - 2.0 * c1.x + c2.x, p0.y - 2.0 * c1.y + c2.y);
        let dd2 = len(c1.x - 2.0 * c2.x + p3.x, c1.y - 2.0 * c2.y + p3.y);
        let dd = dd1.max(dd2);
        let n = (ceil_nonneg((0.75 * dd / FLATTEN_TOLERANCE).sqrt()) as usize).clamp(1, MAX_CURVE_SUBDIVISIONS);
        let mut prev = p0;
        for step in 1..=n {
            let t = step as f32 / n as f32;
            let it = 1.0 - t;
            let pt = Point::new(
                it * it * it * p0.x + 3.0 * it * it * t * c1.x + 3.0 * it * t * t * c2.x + t * t * t * p3.x,
                it * it * it * p0.y + 3.0 * it * it * t * c1.y + 3.0 * it * t * t * c2.y + t * t * t * p3.y,
            );
            self.line(prev, pt);
            prev = pt;
        }
    }

    /// Integrate the signed area deltas row by row into an 8-bit coverage mask (non-zero rule).
    fn into_mask(self) -> Vec<u8> {
        let mut out = vec![0u8; self.width * self.height];
        self.write_mask(&mut out, self.width);
        out
    }

    /// Integrate into `dst`, one `width`-byte row every `pitch` bytes (top-down).
    fn write_mask(&self, dst: &mut [u8], pitch: usize) {
        for row in 0..self.height {
            let mut acc = 0.0f32;
            let cells = &self.cells[row * self.stride..row * self.stride + self.width];
            let Some(out) = dst.get_mut(row * pitch..row * pitch + self.width) else {
                return;
            };
            for (cell, px) in cells.iter().zip(out.iter_mut()) {
                acc += *cell;
                let cov = acc.abs().min(1.0);
                *px = (cov * 255.0 + 0.5) as u8;
            }
        }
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
        let acc = self.accumulate(outline, Accumulator::new(self.width, self.height));
        RasterBitmap {
            width: self.width,
            height: self.height,
            left: 0,
            top: 0,
            buffer: acc.into_mask(),
        }
    }

    /// Rasterize straight into `dst` (rows of `width` coverage bytes every `pitch` bytes), using
    /// `cells` as recyclable accumulation scratch: the glyph cache hot path allocates nothing.
    pub fn rasterize_into(&self, outline: &GlyphOutline, cells: &mut Vec<f32>, dst: &mut [u8], pitch: usize) {
        let acc = self.accumulate(outline, Accumulator::with_cells(self.width, self.height, std::mem::take(cells)));
        acc.write_mask(dst, pitch.max(self.width));
        *cells = acc.cells;
    }

    fn accumulate(&self, outline: &GlyphOutline, mut acc: Accumulator) -> Accumulator {
        let ox = self.subpixel_offset_x;
        let oy = self.subpixel_offset_y;
        let shift = |p: &Point| Point::new(p.x + ox, p.y + oy);

        let mut curr = Point::default();
        let mut start = Point::default();
        let mut open = false;

        for seg in &outline.segments {
            match seg {
                PathSegment::MoveTo(p) => {
                    if open {
                        acc.line(curr, start);
                    }
                    curr = shift(p);
                    start = curr;
                    open = true;
                }
                PathSegment::LineTo(p) => {
                    let next = shift(p);
                    acc.line(curr, next);
                    curr = next;
                }
                PathSegment::QuadTo(c, to) => {
                    let end = shift(to);
                    acc.quad(curr, shift(c), end);
                    curr = end;
                }
                PathSegment::CubicTo(c1, c2, to) => {
                    let end = shift(to);
                    acc.cubic(curr, shift(c1), shift(c2), end);
                    curr = end;
                }
                PathSegment::Close => {
                    acc.line(curr, start);
                    curr = start;
                    open = false;
                }
            }
        }
        if open {
            acc.line(curr, start);
        }
        acc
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
