//! OpenType / TrueType font vector outline extraction.
//!
//! Uses zero-allocation safe parsing via ttf-parser to convert glyph curves
//! into Quartz-compatible vector paths.

use crate::dilation::{compute_dilation_factor_with_profile, DesktopProfile};
use crate::rasterizer::{GlyphOutline, PathSegment, Point, QuartzRasterizer, RasterBitmap};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GlyphMetrics {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    pub advance: f32,
}

#[derive(Default)]
struct RawOutlineCollector {
    segments: Vec<PathSegment>,
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
    has_points: bool,
    scale: f32,
}

impl RawOutlineCollector {
    fn new(scale: f32) -> Self {
        Self {
            segments: Vec::new(),
            min_x: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            min_y: f32::INFINITY,
            max_y: f32::NEG_INFINITY,
            has_points: false,
            scale,
        }
    }

    #[inline]
    fn update_bounds(&mut self, x: f32, y: f32) {
        let sx = x * self.scale;
        let sy = y * self.scale;
        if sx < self.min_x {
            self.min_x = sx;
        }
        if sx > self.max_x {
            self.max_x = sx;
        }
        if sy < self.min_y {
            self.min_y = sy;
        }
        if sy > self.max_y {
            self.max_y = sy;
        }
        self.has_points = true;
    }
}

impl OutlineBuilder for RawOutlineCollector {
    fn move_to(&mut self, x: f32, y: f32) {
        self.update_bounds(x, y);
        self.segments.push(PathSegment::MoveTo(Point::new(x * self.scale, y * self.scale)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.update_bounds(x, y);
        self.segments.push(PathSegment::LineTo(Point::new(x * self.scale, y * self.scale)));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.update_bounds(x1, y1);
        self.update_bounds(x, y);
        self.segments.push(PathSegment::QuadTo(
            Point::new(x1 * self.scale, y1 * self.scale),
            Point::new(x * self.scale, y * self.scale),
        ));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.update_bounds(x1, y1);
        self.update_bounds(x2, y2);
        self.update_bounds(x, y);
        self.segments.push(PathSegment::CubicTo(
            Point::new(x1 * self.scale, y1 * self.scale),
            Point::new(x2 * self.scale, y2 * self.scale),
            Point::new(x * self.scale, y * self.scale),
        ));
    }

    fn close(&mut self) {
        self.segments.push(PathSegment::Close);
    }
}

/// Count number of font faces in font data (TTC collections or single fonts).
pub fn count_faces(data: &[u8]) -> u32 {
    ttf_parser::fonts_in_collection(data).unwrap_or(1)
}

/// A parsed font face backed by raw font memory.
pub struct HoneyFace<'a> {
    face: Face<'a>,
}

impl<'a> HoneyFace<'a> {
    /// Parse a font from raw byte slice (supports TTF, OTF, TTC).
    pub fn from_slice(data: &'a [u8], index: u32) -> Result<Self, ttf_parser::FaceParsingError> {
        let face = Face::parse(data, index)?;
        Ok(Self { face })
    }

    /// Resolve character to glyph index.
    pub fn glyph_index(&self, c: char) -> Option<u32> {
        self.face.glyph_index(c).map(|id| id.0 as u32)
    }

    /// Every (code point, glyph) pair reachable through `glyph_index`, sorted by code point.
    ///
    /// Candidates come from the code points declared by the Unicode `cmap` subtables and are
    /// resolved with `glyph_index` itself, so the result is exactly what probing every code point
    /// one by one would give (`FT_Get_Next_Char`), at a fraction of the cost.
    pub fn char_map(&self) -> Vec<(u32, u32)> {
        let mut codes = Vec::new();
        if let Some(cmap) = self.face.tables().cmap {
            for st in cmap.subtables {
                if st.is_unicode() {
                    st.codepoints(|c| codes.push(c));
                }
            }
        }
        codes.sort_unstable();
        codes.dedup();
        codes
            .into_iter()
            .filter_map(|c| {
                let gid = self.glyph_index(char::from_u32(c)?)?;
                (gid > 0).then_some((c, gid))
            })
            .collect()
    }

    /// Number of glyphs in the font.
    pub fn number_of_glyphs(&self) -> u16 {
        self.face.number_of_glyphs()
    }

    /// Horizontal advance width for a glyph in font design units.
    pub fn glyph_hor_advance(&self, glyph_id: u32) -> Option<u16> {
        self.face.glyph_hor_advance(GlyphId(glyph_id as u16))
    }

    /// Vertical advance height (vmtx/VVAR) in font design units, when the font has vertical metrics.
    pub fn glyph_ver_advance(&self, glyph_id: u32) -> Option<u16> {
        self.face.glyph_ver_advance(GlyphId(glyph_id as u16))
    }

    /// Units per EM (typically 1000 or 2048).
    pub fn units_per_em(&self) -> u16 {
        self.face.units_per_em()
    }

    /// Ascender in font design units.
    pub fn ascender(&self) -> i16 {
        self.face.ascender()
    }

    /// Descender in font design units (typically negative).
    pub fn descender(&self) -> i16 {
        self.face.descender()
    }

    /// Access the underlying `ttf_parser::Face`.
    pub fn raw_face(&self) -> &Face<'a> {
        &self.face
    }

    /// Retrieve raw OpenType table bytes (e.g. b"GSUB", b"GPOS", b"head").
    pub fn table_data(&self, tag: [u8; 4]) -> Option<&'a [u8]> {
        self.face.raw_face().table(ttf_parser::Tag::from_bytes(&tag))
    }

    /// Retrieve the PostScript name of the font if available.
    pub fn postscript_name(&self) -> Option<String> {
        for name in self.face.names() {
            if name.name_id == ttf_parser::name_id::POST_SCRIPT_NAME {
                if let Some(s) = name.to_string() {
                    return Some(s);
                }
            }
        }
        None
    }

    /// Retrieve a string from the `name` table, preferring English (Windows 0x409 / Mac 0).
    pub fn name_string(&self, name_id: u16) -> Option<String> {
        let mut any = None;
        for name in self.face.names() {
            if name.name_id != name_id {
                continue;
            }
            if let Some(s) = name.to_string() {
                if name.language_id == 1033 || name.language_id == 0 {
                    return Some(s);
                }
                if any.is_none() {
                    any = Some(s);
                }
            }
        }
        any
    }

    /// Font family name with FreeType precedence: typographic family (ID 16), then legacy (ID 1).
    pub fn family_name(&self) -> Option<String> {
        self.name_string(ttf_parser::name_id::TYPOGRAPHIC_FAMILY)
            .or_else(|| self.name_string(ttf_parser::name_id::FAMILY))
    }

    /// Style name with FreeType precedence: typographic subfamily (ID 17), then legacy (ID 2).
    pub fn style_name(&self) -> Option<String> {
        self.name_string(ttf_parser::name_id::TYPOGRAPHIC_SUBFAMILY)
            .or_else(|| self.name_string(ttf_parser::name_id::SUBFAMILY))
    }

    /// Parse the `fvar` variation axes (empty for static fonts).
    pub fn variation_axes(&self) -> Vec<VariationAxis> {
        parse_fvar(self.table_data(*b"fvar")).0
    }

    /// Parse the `fvar` named instances (empty for static fonts).
    pub fn named_instances(&self) -> Vec<NamedInstance> {
        parse_fvar(self.table_data(*b"fvar")).1
    }

    /// Apply a design-space coordinate on a variation axis (gvar/HVAR/CFF2 deltas).
    pub fn set_variation(&mut self, tag: [u8; 4], value: f32) -> bool {
        self.face
            .set_variation(ttf_parser::Tag::from_bytes(&tag), value)
            .is_some()
    }

    /// Check if font face is marked as italic or oblique.
    pub fn is_italic(&self) -> bool {
        self.face.is_italic() || self.face.is_oblique()
    }

    /// Check if font face is marked as bold.
    pub fn is_bold(&self) -> bool {
        self.face.is_bold()
    }

    /// Check if font face is monospaced.
    pub fn is_monospaced(&self) -> bool {
        self.face.is_monospaced()
    }

    /// Check if font face has variable axes.
    pub fn is_variable(&self) -> bool {
        self.face.is_variable()
    }

    /// Get typographic weight (100 to 900).
    pub fn weight(&self) -> u16 {
        self.face.weight().to_number()
    }

    /// Retrieve the glyph name if stored in post table.
    pub fn glyph_name(&self, glyph_id: u32) -> Option<&str> {
        self.face.glyph_name(GlyphId(glyph_id as u16))
    }

    /// Query the glyph design-unit bounding box (x_min, y_min, x_max, y_max).
    pub fn glyph_bounding_box(&self, glyph_id: u32) -> Option<(i16, i16, i16, i16)> {
        let bbox = self.face.glyph_bounding_box(GlyphId(glyph_id as u16))?;
        Some((bbox.x_min, bbox.y_min, bbox.x_max, bbox.y_max))
    }

    /// Calculate exact Quartz metrics for a glyph.
    pub fn glyph_metrics(&self, glyph_id: u32, pixel_size: f32) -> GlyphMetrics {
        let id = GlyphId(glyph_id as u16);
        let upem = self.face.units_per_em().max(1) as f32;
        let scale = pixel_size / upem;
        let advance = self.face.glyph_hor_advance(id).unwrap_or(0) as f32 * scale;

        let mut collector = RawOutlineCollector::new(scale);
        let outline = self.face.outline_glyph(id, &mut collector);

        if outline.is_none() || !collector.has_points {
            return GlyphMetrics {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                advance,
            };
        }

        let left = collector.min_x.floor() as i32;
        let top = collector.max_y.ceil() as i32;
        let right = collector.max_x.ceil() as i32;
        let bottom = collector.min_y.floor() as i32;

        let width = (right - left).max(0) as usize;
        let height = (top - bottom).max(0) as usize;

        GlyphMetrics {
            left,
            top,
            width,
            height,
            advance,
        }
    }

    /// Extract raw outline vectors for custom decomp or vector drawing.
    pub fn outline_glyph<B: OutlineBuilder>(&self, glyph_id: u32, builder: &mut B) -> Option<()> {
        self.face.outline_glyph(GlyphId(glyph_id as u16), builder).map(|_| ())
    }

    /// Render a glyph with complete Quartz parity (anti-hinting, subpixel positioning, stem dilation).
    pub fn render_glyph(
        &self,
        glyph_id: u32,
        pixel_size: f32,
        subpixel_offset_x: f32,
        subpixel_offset_y: f32,
    ) -> Option<(RasterBitmap, i32, i32, f32)> {
        self.render_glyph_with_profile(
            glyph_id,
            pixel_size,
            subpixel_offset_x,
            subpixel_offset_y,
            DesktopProfile::Standard,
        )
    }

    /// Render a glyph with desktop compositor profile compensation (GNOME Mutter / KDE KWin).
    pub fn render_glyph_with_profile(
        &self,
        glyph_id: u32,
        pixel_size: f32,
        subpixel_offset_x: f32,
        subpixel_offset_y: f32,
        profile: DesktopProfile,
    ) -> Option<(RasterBitmap, i32, i32, f32)> {
        let id = GlyphId(glyph_id as u16);
        let upem = self.face.units_per_em().max(1) as f32;
        let scale = pixel_size / upem;
        let advance = self.face.glyph_hor_advance(id).unwrap_or(0) as f32 * scale;

        let mut collector = RawOutlineCollector::new(scale);
        let outline = self.face.outline_glyph(id, &mut collector);

        if outline.is_none() || !collector.has_points {
            let bmp = RasterBitmap {
                width: 0,
                height: 0,
                left: 0,
                top: 0,
                buffer: Vec::new(),
            };
            return Some((bmp, 0, 0, advance));
        }

        let left = collector.min_x.floor() as i32;
        let top = collector.max_y.ceil() as i32;
        let right = collector.max_x.ceil() as i32;
        let bottom = collector.min_y.floor() as i32;

        let width = (right - left).max(0) as usize;
        let height = (top - bottom).max(0) as usize;

        if width == 0 || height == 0 {
            let bmp = RasterBitmap {
                width: 0,
                height: 0,
                left: 0,
                top: 0,
                buffer: Vec::new(),
            };
            return Some((bmp, 0, 0, advance));
        }

        let left_f = left as f32;
        let top_f = top as f32;

        let mut mapped_outline = GlyphOutline::new();
        mapped_outline.segments.reserve(collector.segments.len());

        let ox = subpixel_offset_x;
        let oy = subpixel_offset_y;

        for seg in collector.segments {
            let mapped = match seg {
                PathSegment::MoveTo(p) => PathSegment::MoveTo(Point::new(
                    p.x - left_f + ox,
                    top_f - p.y - oy,
                )),
                PathSegment::LineTo(p) => PathSegment::LineTo(Point::new(
                    p.x - left_f + ox,
                    top_f - p.y - oy,
                )),
                PathSegment::QuadTo(c, to) => PathSegment::QuadTo(
                    Point::new(c.x - left_f + ox, top_f - c.y - oy),
                    Point::new(to.x - left_f + ox, top_f - to.y - oy),
                ),
                PathSegment::CubicTo(c1, c2, to) => PathSegment::CubicTo(
                    Point::new(c1.x - left_f + ox, top_f - c1.y - oy),
                    Point::new(c2.x - left_f + ox, top_f - c2.y - oy),
                    Point::new(to.x - left_f + ox, top_f - to.y - oy),
                ),
                PathSegment::Close => PathSegment::Close,
            };
            mapped_outline.segments.push(mapped);
        }

        let rasterizer = QuartzRasterizer::new(width, height);
        let base_bmp = rasterizer.rasterize(&mapped_outline);

        // Apply optical stem dilation calibrated to font size and desktop profile
        let pt_size = pixel_size * 72.0 / 96.0;
        let factor = compute_dilation_factor_with_profile(pt_size, profile);
        let dilated_buffer = crate::dilation::dilate_mask(&base_bmp.buffer, width, height, factor);

        let final_bmp = RasterBitmap {
            width,
            height,
            left,
            top,
            buffer: dilated_buffer,
        };

        Some((final_bmp, left, top, advance))
    }
}

/// One `fvar` variation axis in design-space units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VariationAxis {
    pub tag: [u8; 4],
    pub min: f32,
    pub default: f32,
    pub max: f32,
    pub flags: u16,
    pub name_id: u16,
}

/// One `fvar` named instance (e.g. "Bold" = wght 700).
#[derive(Debug, Clone, PartialEq)]
pub struct NamedInstance {
    pub subfamily_name_id: u16,
    pub postscript_name_id: Option<u16>,
    pub coords: Vec<f32>,
}

fn read_u16(d: &[u8], off: usize) -> Option<u16> {
    d.get(off..off + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn read_fixed(d: &[u8], off: usize) -> Option<f32> {
    d.get(off..off + 4)
        .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f32 / 65536.0)
}

/// Parse the OpenType `fvar` table (spec 1.0). Malformed tables yield empty results.
fn parse_fvar(data: Option<&[u8]>) -> (Vec<VariationAxis>, Vec<NamedInstance>) {
    let mut axes = Vec::new();
    let mut instances = Vec::new();
    let Some(d) = data else {
        return (axes, instances);
    };
    let (Some(axes_off), Some(axis_count), Some(axis_size), Some(inst_count), Some(inst_size)) = (
        read_u16(d, 4),
        read_u16(d, 8),
        read_u16(d, 10),
        read_u16(d, 12),
        read_u16(d, 14),
    ) else {
        return (axes, instances);
    };
    let (axes_off, axis_count, axis_size) = (axes_off as usize, axis_count as usize, axis_size as usize);
    if axis_size < 20 {
        return (axes, instances);
    }
    for i in 0..axis_count {
        let o = axes_off + i * axis_size;
        let (Some(tag), Some(min), Some(def), Some(max), Some(flags), Some(name_id)) = (
            d.get(o..o + 4),
            read_fixed(d, o + 4),
            read_fixed(d, o + 8),
            read_fixed(d, o + 12),
            read_u16(d, o + 16),
            read_u16(d, o + 18),
        ) else {
            return (Vec::new(), Vec::new());
        };
        axes.push(VariationAxis {
            tag: [tag[0], tag[1], tag[2], tag[3]],
            min,
            default: def,
            max,
            flags,
            name_id,
        });
    }
    let inst_size = inst_size as usize;
    let coords_len = axis_count * 4;
    if inst_size < coords_len + 4 {
        return (axes, instances);
    }
    let inst_base = axes_off + axis_count * axis_size;
    for i in 0..inst_count as usize {
        let o = inst_base + i * inst_size;
        let Some(subfamily_name_id) = read_u16(d, o) else {
            break;
        };
        let mut coords = Vec::with_capacity(axis_count);
        for a in 0..axis_count {
            match read_fixed(d, o + 4 + a * 4) {
                Some(v) => coords.push(v),
                None => return (axes, instances),
            }
        }
        let postscript_name_id = if inst_size >= coords_len + 6 {
            read_u16(d, o + 4 + coords_len).filter(|&id| id != 0xFFFF)
        } else {
            None
        };
        instances.push(NamedInstance {
            subfamily_name_id,
            postscript_name_id,
            coords,
        });
    }
    (axes, instances)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_font_parsing() {
        let res = HoneyFace::from_slice(&[], 0);
        assert!(res.is_err(), "Empty slice must fail parsing");
    }

    #[test]
    fn test_font_style_and_italic_detection() {
        let italic_path = "/usr/share/fonts/google-noto-vf/NotoSans-Italic[wght].ttf";
        if let Ok(bytes) = std::fs::read(italic_path) {
            let face = HoneyFace::from_slice(&bytes, 0).expect("Failed to parse NotoSans-Italic");
            assert_eq!(face.family_name(), Some("Noto Sans".to_string()));
            assert_eq!(face.style_name(), Some("Italic".to_string()));
            assert!(face.is_italic(), "NotoSans-Italic must be recognized as italic");
            assert!(!face.is_bold(), "Default weight must not be bold");
        }
    }

    #[test]
    fn test_fvar_axes_instances_and_variation() {
        let path = "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let mut face = HoneyFace::from_slice(&bytes, 0).expect("parse NotoSans[wght]");
        let axes = face.variation_axes();
        let wght = axes.iter().position(|a| &a.tag == b"wght").expect("wght axis");
        assert_eq!(axes[wght].default, 400.0);
        let instances = face.named_instances();
        assert!(instances.len() >= 2, "Noto Sans VF ships named instances");
        let bold = instances
            .iter()
            .find(|i| face.name_string(i.subfamily_name_id).as_deref() == Some("Bold"))
            .expect("Bold named instance");
        assert_eq!(bold.coords[wght], 700.0);

        let gid = face.glyph_index('H').expect("H");
        let regular = face.render_glyph(gid, 32.0, 0.0, 0.0).expect("regular H");
        assert!(face.set_variation(*b"wght", 900.0));
        let black = face.render_glyph(gid, 32.0, 0.0, 0.0).expect("black H");
        let ink = |b: &RasterBitmap| b.buffer.iter().map(|&v| v as u64).sum::<u64>();
        assert!(ink(&black.0) > ink(&regular.0) * 13 / 10, "wght=900 must add ink");
    }
}

impl<'a> crate::ttglyf::TableSource<'a> for HoneyFace<'a> {
    fn table(&self, tag: [u8; 4]) -> Option<&'a [u8]> {
        self.table_data(tag)
    }
}
