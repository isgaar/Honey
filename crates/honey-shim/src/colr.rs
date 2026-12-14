//! `COLR` / `CPAL` color glyph API (`ftcolor.h`).
//!
//! FreeType does not rasterize `COLR` v1 glyphs itself: it exposes the paint graph through
//! `FT_Get_Color_Glyph_Paint`, `FT_Get_Paint`, `FT_Get_Paint_Layers`, `FT_Get_Colorline_Stops`
//! and `FT_Get_Color_Glyph_ClipBox`, and cairo, Skia and Qt walk that graph with their own
//! renderers. Honey therefore only has to hand out the same paint records, with the same
//! opaque pointers into the `COLR` table and the same bounds checks, for those clients to draw
//! color emoji exactly as they do over FreeType.
//!
//! The validation rules and the shape of every record follow FreeType's `sfnt/ttcolr.c` and
//! `sfnt/ttcpal.c` (FreeType Project License; see `NOTICE`). Variation deltas of the `Var*`
//! paint formats are not applied: the records always describe the default instance.

use std::os::raw::{c_int, c_long, c_uint, c_ushort};

use super::{FT_FaceRec, FT_Matrix, FT_Vector};

const FT_ERR_INVALID_ARGUMENT: c_int = 0x06;
const FT_ERR_INVALID_TABLE: c_int = 0x08;
const FT_ERR_INVALID_FACE_HANDLE: c_int = 0x23;

const BASE_GLYPH_SIZE: usize = 6;
const BASE_GLYPH_PAINT_RECORD_SIZE: usize = 6;
const LAYER_V1_LIST_PAINT_OFFSET_SIZE: usize = 4;
const LAYER_V1_LIST_NUM_LAYERS_SIZE: usize = 4;
const COLOR_STOP_SIZE: usize = 6;
const VAR_IDX_BASE_SIZE: usize = 4;
const LAYER_SIZE: usize = 4;
const COLRV0_HEADER_SIZE: usize = 14;
const COLRV1_HEADER_SIZE: usize = 34;
const CPAL_V0_HEADER_BASE_SIZE: usize = 12;
const COLOR_SIZE: usize = 4;

pub const FT_COLR_PAINTFORMAT_COLR_LAYERS: c_int = 1;
pub const FT_COLR_PAINTFORMAT_SOLID: c_int = 2;
pub const FT_COLR_PAINTFORMAT_LINEAR_GRADIENT: c_int = 4;
pub const FT_COLR_PAINTFORMAT_RADIAL_GRADIENT: c_int = 6;
pub const FT_COLR_PAINTFORMAT_SWEEP_GRADIENT: c_int = 8;
pub const FT_COLR_PAINTFORMAT_GLYPH: c_int = 10;
pub const FT_COLR_PAINTFORMAT_COLR_GLYPH: c_int = 11;
pub const FT_COLR_PAINTFORMAT_TRANSFORM: c_int = 12;
pub const FT_COLR_PAINTFORMAT_TRANSLATE: c_int = 14;
pub const FT_COLR_PAINTFORMAT_SCALE: c_int = 16;
pub const FT_COLR_PAINTFORMAT_ROTATE: c_int = 24;
pub const FT_COLR_PAINTFORMAT_SKEW: c_int = 28;
pub const FT_COLR_PAINTFORMAT_COMPOSITE: c_int = 32;
const FT_COLR_PAINT_FORMAT_MAX: c_int = 33;
const FT_COLR_COMPOSITE_MAX: u8 = 28;
const FT_COLOR_INCLUDE_ROOT_TRANSFORM: c_int = 0;

// Internal (variable / centered) paint formats, folded into the public ones on output.
const VAR_SOLID: c_int = 3;
const VAR_LINEAR_GRADIENT: c_int = 5;
const VAR_RADIAL_GRADIENT: c_int = 7;
const VAR_SWEEP_GRADIENT: c_int = 9;
const VAR_TRANSFORM: c_int = 13;
const VAR_TRANSLATE: c_int = 15;
const VAR_SCALE: c_int = 17;
const SCALE_CENTER: c_int = 18;
const VAR_SCALE_CENTER: c_int = 19;
const VAR_SCALE_UNIFORM: c_int = 21;
const SCALE_UNIFORM_CENTER: c_int = 22;
const VAR_SCALE_UNIFORM_CENTER: c_int = 23;
const VAR_ROTATE: c_int = 25;
const ROTATE_CENTER: c_int = 26;
const VAR_ROTATE_CENTER: c_int = 27;
const VAR_SKEW: c_int = 29;
const SKEW_CENTER: c_int = 30;
const VAR_SKEW_CENTER: c_int = 31;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct FT_Color {
    pub blue: u8,
    pub green: u8,
    pub red: u8,
    pub alpha: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_Palette_Data {
    pub num_palettes: c_ushort,
    pub palette_name_ids: *const c_ushort,
    pub palette_flags: *const c_ushort,
    pub num_palette_entries: c_ushort,
    pub palette_entry_name_ids: *const c_ushort,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_LayerIterator {
    pub num_layers: c_uint,
    pub layer: c_uint,
    pub p: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_ColorStopIterator {
    pub num_color_stops: c_uint,
    pub current_color_stop: c_uint,
    pub p: *mut u8,
    pub read_variable: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_ColorIndex {
    pub palette_index: u16,
    pub alpha: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_ColorStop {
    pub stop_offset: c_long,
    pub color: FT_ColorIndex,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_ColorLine {
    pub extend: c_int,
    pub color_stop_iterator: FT_ColorStopIterator,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_Affine23 {
    pub xx: c_long,
    pub xy: c_long,
    pub dx: c_long,
    pub yx: c_long,
    pub yy: c_long,
    pub dy: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_OpaquePaint {
    pub p: *mut u8,
    pub insert_root_transform: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintColrLayers {
    pub layer_iterator: FT_LayerIterator,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintSolid {
    pub color: FT_ColorIndex,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintLinearGradient {
    pub colorline: FT_ColorLine,
    pub p0: FT_Vector,
    pub p1: FT_Vector,
    pub p2: FT_Vector,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintRadialGradient {
    pub colorline: FT_ColorLine,
    pub c0: FT_Vector,
    pub r0: c_long,
    pub c1: FT_Vector,
    pub r1: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintSweepGradient {
    pub colorline: FT_ColorLine,
    pub center: FT_Vector,
    pub start_angle: c_long,
    pub end_angle: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintGlyph {
    pub paint: FT_OpaquePaint,
    pub glyph_id: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintColrGlyph {
    pub glyph_id: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintTransform {
    pub paint: FT_OpaquePaint,
    pub affine: FT_Affine23,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintTranslate {
    pub paint: FT_OpaquePaint,
    pub dx: c_long,
    pub dy: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintScale {
    pub paint: FT_OpaquePaint,
    pub scale_x: c_long,
    pub scale_y: c_long,
    pub center_x: c_long,
    pub center_y: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintRotate {
    pub paint: FT_OpaquePaint,
    pub angle: c_long,
    pub center_x: c_long,
    pub center_y: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintSkew {
    pub paint: FT_OpaquePaint,
    pub x_skew_angle: c_long,
    pub y_skew_angle: c_long,
    pub center_x: c_long,
    pub center_y: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_PaintComposite {
    pub source_paint: FT_OpaquePaint,
    pub composite_mode: c_int,
    pub backdrop_paint: FT_OpaquePaint,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union FT_COLR_PaintUnion {
    pub colr_layers: FT_PaintColrLayers,
    pub glyph: FT_PaintGlyph,
    pub solid: FT_PaintSolid,
    pub linear_gradient: FT_PaintLinearGradient,
    pub radial_gradient: FT_PaintRadialGradient,
    pub sweep_gradient: FT_PaintSweepGradient,
    pub transform: FT_PaintTransform,
    pub translate: FT_PaintTranslate,
    pub scale: FT_PaintScale,
    pub rotate: FT_PaintRotate,
    pub skew: FT_PaintSkew,
    pub composite: FT_PaintComposite,
    pub colr_glyph: FT_PaintColrGlyph,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_COLR_Paint {
    pub format: c_int,
    pub u: FT_COLR_PaintUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_ClipBox {
    pub bottom_left: FT_Vector,
    pub top_left: FT_Vector,
    pub top_right: FT_Vector,
    pub bottom_right: FT_Vector,
}

/// Parsed `COLR` header. Every location is an absolute address inside the face's font buffer,
/// which lives as long as the face; that is what lets the opaque paint pointers handed to
/// clients stay valid.
struct Colr {
    version: u16,
    num_base_glyphs: u16,
    base_glyphs: usize,
    num_layers: u16,
    layers: usize,
    num_base_glyphs_v1: usize,
    /// 0 when the table is version 0.
    base_glyphs_v1: usize,
    num_layers_v1: usize,
    layers_v1: usize,
    clip_list: usize,
    /// Start of the paint area; `usize::MAX` for version 0 so every v1 bounds check fails.
    paints_start_v1: usize,
    table: usize,
    table_size: usize,
}

impl Colr {
    fn end(&self) -> usize {
        self.table + self.table_size
    }
}

struct Cpal {
    num_colors: usize,
    colors: usize,
    color_indices: usize,
}

/// Per-face color state (FreeType keeps the same fields in `TT_FaceRec`).
pub struct ColorData {
    colr: Option<Colr>,
    cpal: Option<Cpal>,
    num_palettes: u16,
    num_palette_entries: u16,
    palette_name_ids: Vec<u16>,
    palette_flags: Vec<u16>,
    palette_entry_name_ids: Vec<u16>,
    palette: Vec<FT_Color>,
    palette_index: u16,
    foreground_color: Option<FT_Color>,
}

impl Default for ColorData {
    fn default() -> Self {
        ColorData {
            colr: None,
            cpal: None,
            num_palettes: 0,
            num_palette_entries: 0,
            palette_name_ids: Vec::new(),
            palette_flags: Vec::new(),
            palette_entry_name_ids: Vec::new(),
            palette: Vec::new(),
            palette_index: 0,
            foreground_color: None,
        }
    }
}

#[inline]
unsafe fn rd_u8(a: usize) -> u8 {
    *(a as *const u8)
}
#[inline]
unsafe fn rd_u16(a: usize) -> u16 {
    u16::from_be_bytes([rd_u8(a), rd_u8(a + 1)])
}
#[inline]
unsafe fn rd_i16(a: usize) -> i16 {
    rd_u16(a) as i16
}
#[inline]
unsafe fn rd_u24(a: usize) -> u32 {
    u32::from_be_bytes([0, rd_u8(a), rd_u8(a + 1), rd_u8(a + 2)])
}
#[inline]
unsafe fn rd_u32(a: usize) -> u32 {
    u32::from_be_bytes([rd_u8(a), rd_u8(a + 1), rd_u8(a + 2), rd_u8(a + 3)])
}

/// Sequential big-endian reader over an absolute address (FreeType's `FT_NEXT_*`).
struct Cursor(usize);

impl Cursor {
    unsafe fn u8(&mut self) -> u8 {
        let v = rd_u8(self.0);
        self.0 += 1;
        v
    }
    unsafe fn u16(&mut self) -> u16 {
        let v = rd_u16(self.0);
        self.0 += 2;
        v
    }
    unsafe fn i16(&mut self) -> i16 {
        let v = rd_i16(self.0);
        self.0 += 2;
        v
    }
    unsafe fn u24(&mut self) -> u32 {
        let v = rd_u24(self.0);
        self.0 += 3;
        v
    }
    unsafe fn u32(&mut self) -> u32 {
        let v = rd_u32(self.0);
        self.0 += 4;
        v
    }
}

#[inline]
fn int_to_fixed(v: i16) -> c_long {
    (v as c_long) * 65536
}
#[inline]
fn f2dot14_to_fixed(v: i16) -> c_long {
    (v as c_long) * 4
}

impl ColorData {
    /// Loads `CPAL` and then `COLR` (which FreeType ignores without a valid `CPAL`).
    pub fn load(colr: Option<&[u8]>, cpal: Option<&[u8]>, is_variable: bool) -> ColorData {
        let mut data = ColorData::default();
        if let Some(cpal) = cpal {
            // SAFETY: the slice is valid for its whole length; every read is bounds-checked
            // against `cpal.len()` before it happens.
            unsafe { data.load_cpal(cpal) };
        }
        if data.cpal.is_some() {
            if let Some(colr) = colr {
                // SAFETY: as above, all reads are validated against `colr.len()`.
                data.colr = unsafe { load_colr(colr, is_variable) };
            }
        }
        data
    }

    pub fn has_colr(&self) -> bool {
        self.colr.is_some()
    }

    unsafe fn load_cpal(&mut self, t: &[u8]) {
        let table_size = t.len();
        if table_size < CPAL_V0_HEADER_BASE_SIZE {
            return;
        }
        let table = t.as_ptr() as usize;
        let mut p = Cursor(table);
        let version = p.u16();
        if version > 1 {
            return;
        }
        // FreeType stores both counts before validating the rest of the table.
        self.num_palette_entries = p.u16();
        self.num_palettes = p.u16();
        let num_colors = p.u16() as usize;
        let colors_offset = p.u32() as usize;
        let num_palettes = self.num_palettes as usize;
        let num_entries = self.num_palette_entries as usize;

        if CPAL_V0_HEADER_BASE_SIZE + num_palettes * 2 > table_size
            || colors_offset >= table_size
            || num_colors * COLOR_SIZE > table_size - colors_offset
            || num_entries > num_colors
        {
            return;
        }
        let color_indices = p.0;

        let mut flags = Vec::new();
        let mut names = Vec::new();
        let mut entry_names = Vec::new();
        if version == 1 {
            if CPAL_V0_HEADER_BASE_SIZE + num_palettes * 2 + 3 * 4 > table_size {
                return;
            }
            p.0 += num_palettes * 2;
            let type_offset = p.u32() as usize;
            let label_offset = p.u32() as usize;
            let entry_label_offset = p.u32() as usize;
            let read_array = |offset: usize, count: usize, out: &mut Vec<u16>| -> bool {
                if offset >= table_size || count * 2 > table_size - offset {
                    return false;
                }
                out.extend((0..count).map(|i| rd_u16(table + offset + 2 * i)));
                true
            };
            if type_offset != 0 && !read_array(type_offset, num_palettes, &mut flags) {
                return;
            }
            if label_offset != 0 && !read_array(label_offset, num_palettes, &mut names) {
                return;
            }
            if entry_label_offset != 0 && !read_array(entry_label_offset, num_entries, &mut entry_names) {
                return;
            }
        }

        self.cpal = Some(Cpal {
            num_colors,
            colors: table + colors_offset,
            color_indices,
        });
        self.palette_flags = flags;
        self.palette_name_ids = names;
        self.palette_entry_name_ids = entry_names;
        self.palette = vec![FT_Color::default(); num_entries];
        if self.set_palette(0) != 0 {
            self.cpal = None;
            self.palette.clear();
        }
    }

    /// `tt_face_palette_set`.
    unsafe fn set_palette(&mut self, palette_index: u16) -> c_int {
        let Some(cpal) = &self.cpal else {
            return FT_ERR_INVALID_ARGUMENT;
        };
        if palette_index >= self.num_palettes {
            return FT_ERR_INVALID_ARGUMENT;
        }
        let color_index = rd_u16(cpal.color_indices + 2 * palette_index as usize) as usize;
        if color_index + self.num_palette_entries as usize > cpal.num_colors {
            return FT_ERR_INVALID_TABLE;
        }
        let mut p = cpal.colors + COLOR_SIZE * color_index;
        for c in self.palette.iter_mut() {
            *c = FT_Color {
                blue: rd_u8(p),
                green: rd_u8(p + 1),
                red: rd_u8(p + 2),
                alpha: rd_u8(p + 3),
            };
            p += COLOR_SIZE;
        }
        0
    }

    fn palette_data(&self) -> FT_Palette_Data {
        let ptr_or_null = |v: &Vec<u16>| if v.is_empty() { std::ptr::null() } else { v.as_ptr() };
        FT_Palette_Data {
            num_palettes: self.num_palettes,
            palette_name_ids: ptr_or_null(&self.palette_name_ids),
            palette_flags: ptr_or_null(&self.palette_flags),
            num_palette_entries: self.num_palette_entries,
            palette_entry_name_ids: ptr_or_null(&self.palette_entry_name_ids),
        }
    }
}

/// `tt_face_load_colr`.
unsafe fn load_colr(t: &[u8], is_variable: bool) -> Option<Colr> {
    let table_size = t.len();
    if table_size < COLRV0_HEADER_SIZE {
        return None;
    }
    let table = t.as_ptr() as usize;
    let mut p = Cursor(table);
    let version = p.u16();
    if version != 0 && version != 1 {
        return None;
    }
    let num_base_glyphs = p.u16();
    let base_glyph_offset = p.u32() as usize;
    if table_size <= base_glyph_offset
        || (table_size - base_glyph_offset) / BASE_GLYPH_SIZE < num_base_glyphs as usize
    {
        return None;
    }
    let layer_offset = p.u32() as usize;
    let num_layers = p.u16();
    if table_size <= layer_offset || (table_size - layer_offset) / LAYER_SIZE < num_layers as usize {
        return None;
    }

    let mut colr = Colr {
        version,
        num_base_glyphs,
        base_glyphs: table + base_glyph_offset,
        num_layers,
        layers: table + layer_offset,
        num_base_glyphs_v1: 0,
        base_glyphs_v1: 0,
        num_layers_v1: 0,
        layers_v1: 0,
        clip_list: 0,
        paints_start_v1: usize::MAX,
        table,
        table_size,
    };

    if version == 1 {
        if table_size < COLRV1_HEADER_SIZE {
            return None;
        }
        let base_glyphs_offset_v1 = p.u32() as usize;
        if table_size - 4 <= base_glyphs_offset_v1 {
            return None;
        }
        let p1 = table + base_glyphs_offset_v1;
        let num_base_glyphs_v1 = rd_u32(p1) as usize;
        if (table_size - base_glyphs_offset_v1 - 4) / BASE_GLYPH_PAINT_RECORD_SIZE < num_base_glyphs_v1 {
            return None;
        }
        colr.num_base_glyphs_v1 = num_base_glyphs_v1;
        colr.base_glyphs_v1 = p1;

        let layer_offset_v1 = p.u32() as usize;
        if table_size <= layer_offset_v1 {
            return None;
        }
        let base_end = colr.base_glyphs_v1 + colr.num_base_glyphs_v1 * BASE_GLYPH_PAINT_RECORD_SIZE;
        if layer_offset_v1 != 0 {
            if table_size - 4 <= layer_offset_v1 {
                return None;
            }
            let p1 = table + layer_offset_v1;
            let num_layers_v1 = rd_u32(p1) as usize;
            if (table_size - layer_offset_v1) / LAYER_V1_LIST_PAINT_OFFSET_SIZE < num_layers_v1 {
                return None;
            }
            colr.num_layers_v1 = num_layers_v1;
            colr.layers_v1 = p1;
            colr.paints_start_v1 =
                base_end.min(colr.layers_v1 + colr.num_layers_v1 * LAYER_V1_LIST_PAINT_OFFSET_SIZE);
        } else {
            colr.paints_start_v1 = base_end;
        }

        let clip_list_offset = p.u32() as usize;
        if table_size <= clip_list_offset {
            return None;
        }
        if clip_list_offset != 0 {
            colr.clip_list = table + clip_list_offset;
        }

        if is_variable {
            let var_idx_map_offset = p.u32() as usize;
            let var_store_offset = p.u32() as usize;
            if var_idx_map_offset >= table_size || table_size <= var_store_offset {
                return None;
            }
        }
    }
    Some(colr)
}

/// `get_child_table_pointer`: reads an Offset24 at `*p` relative to `paint_base`.
unsafe fn child_table_pointer(colr: &Colr, paint_base: usize, p: &mut Cursor) -> Option<usize> {
    if p.0 < colr.paints_start_v1 || p.0 > colr.end() - 1 - 3 {
        return None;
    }
    let offset = p.u24() as usize;
    if offset == 0 {
        return None;
    }
    let child = paint_base + offset;
    if child < colr.paints_start_v1 || child >= colr.end() {
        return None;
    }
    Some(child)
}

/// `read_color_line`.
unsafe fn read_color_line(colr: &Colr, at: usize, read_variable: bool) -> Option<FT_ColorLine> {
    if at < colr.paints_start_v1 || at > colr.end() - 3 {
        return None;
    }
    let mut p = Cursor(at);
    let extend = p.u8();
    if extend > 2 {
        return None;
    }
    let num_color_stops = p.u16() as c_uint;
    Some(FT_ColorLine {
        extend: extend as c_int,
        color_stop_iterator: FT_ColorStopIterator {
            num_color_stops,
            current_color_stop: 0,
            p: p.0 as *mut u8,
            read_variable: read_variable as u8,
        },
    })
}

fn opaque(p: usize) -> FT_OpaquePaint {
    FT_OpaquePaint { p: p as *mut u8, insert_root_transform: 0 }
}

/// `read_paint`: decodes the paint table at `at` into `apaint`.
unsafe fn read_paint(colr: &Colr, at: usize, apaint: &mut FT_COLR_Paint) -> bool {
    if at == 0 || at < colr.paints_start_v1 || at > colr.end() - 2 {
        return false;
    }
    let paint_base = at;
    let mut p = Cursor(at);
    macro_rules! ensure {
        ($n:expr) => {
            if p.0 < colr.paints_start_v1 || p.0 > colr.end() - $n {
                return false;
            }
        };
    }

    let format = p.u8() as c_int;
    apaint.format = format;
    if format >= FT_COLR_PAINT_FORMAT_MAX {
        return false;
    }

    if format == FT_COLR_PAINTFORMAT_COLR_LAYERS {
        ensure!(5);
        let num_layers = p.u8() as usize;
        if num_layers > colr.num_layers_v1 {
            return false;
        }
        let first_layer_index = p.u32() as usize;
        if first_layer_index + num_layers > colr.num_layers_v1 {
            return false;
        }
        apaint.u.colr_layers = FT_PaintColrLayers {
            layer_iterator: FT_LayerIterator {
                num_layers: num_layers as c_uint,
                layer: 0,
                p: (colr.layers_v1
                    + LAYER_V1_LIST_NUM_LAYERS_SIZE
                    + LAYER_V1_LIST_PAINT_OFFSET_SIZE * first_layer_index) as *mut u8,
            },
        };
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_SOLID || format == VAR_SOLID {
        ensure!(4);
        let palette_index = p.u16();
        let alpha = p.i16();
        if format == VAR_SOLID {
            ensure!(4);
        }
        apaint.u.solid = FT_PaintSolid { color: FT_ColorIndex { palette_index, alpha } };
        apaint.format = FT_COLR_PAINTFORMAT_SOLID;
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_COLR_GLYPH {
        ensure!(2);
        apaint.u.colr_glyph = FT_PaintColrGlyph { glyph_id: p.u16() as c_uint };
        return true;
    }

    // Every remaining format starts with an offset to a child table.
    let Some(child) = child_table_pointer(colr, paint_base, &mut p) else {
        return false;
    };

    if format == FT_COLR_PAINTFORMAT_LINEAR_GRADIENT || format == VAR_LINEAR_GRADIENT {
        let var = format == VAR_LINEAR_GRADIENT;
        let Some(colorline) = read_color_line(colr, child, var) else {
            return false;
        };
        ensure!(12);
        let mut v = [0 as c_long; 6];
        for x in v.iter_mut() {
            *x = int_to_fixed(p.i16());
        }
        if var {
            ensure!(4);
        }
        apaint.u.linear_gradient = FT_PaintLinearGradient {
            colorline,
            p0: FT_Vector { x: v[0], y: v[1] },
            p1: FT_Vector { x: v[2], y: v[3] },
            p2: FT_Vector { x: v[4], y: v[5] },
        };
        apaint.format = FT_COLR_PAINTFORMAT_LINEAR_GRADIENT;
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_RADIAL_GRADIENT || format == VAR_RADIAL_GRADIENT {
        let var = format == VAR_RADIAL_GRADIENT;
        let Some(colorline) = read_color_line(colr, child, var) else {
            return false;
        };
        ensure!(12);
        // r0/r1 are UFWORD; FreeType reads them as FWORD and maps negatives to FT_INT_MAX.
        let radius = |v: c_long| if v < 0 { 0x7FFF_FFFF } else { v };
        let c0 = FT_Vector { x: int_to_fixed(p.i16()), y: int_to_fixed(p.i16()) };
        let r0 = radius(int_to_fixed(p.i16()));
        let c1 = FT_Vector { x: int_to_fixed(p.i16()), y: int_to_fixed(p.i16()) };
        let r1 = radius(int_to_fixed(p.i16()));
        if var {
            ensure!(4);
        }
        apaint.u.radial_gradient = FT_PaintRadialGradient { colorline, c0, r0, c1, r1 };
        apaint.format = FT_COLR_PAINTFORMAT_RADIAL_GRADIENT;
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_SWEEP_GRADIENT || format == VAR_SWEEP_GRADIENT {
        let var = format == VAR_SWEEP_GRADIENT;
        let Some(colorline) = read_color_line(colr, child, var) else {
            return false;
        };
        ensure!(8);
        let center = FT_Vector { x: int_to_fixed(p.i16()), y: int_to_fixed(p.i16()) };
        let start_angle = f2dot14_to_fixed(p.i16());
        let end_angle = f2dot14_to_fixed(p.i16());
        if var {
            ensure!(4);
        }
        apaint.u.sweep_gradient = FT_PaintSweepGradient { colorline, center, start_angle, end_angle };
        apaint.format = FT_COLR_PAINTFORMAT_SWEEP_GRADIENT;
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_GLYPH {
        ensure!(2);
        apaint.u.glyph = FT_PaintGlyph { paint: opaque(child), glyph_id: p.u16() as c_uint };
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_TRANSFORM || format == VAR_TRANSFORM {
        let Some(affine_at) = child_table_pointer(colr, paint_base, &mut p) else {
            return false;
        };
        p = Cursor(affine_at);
        ensure!(24);
        let xx = p.u32() as i32 as c_long;
        let yx = p.u32() as i32 as c_long;
        let xy = p.u32() as i32 as c_long;
        let yy = p.u32() as i32 as c_long;
        let dx = p.u32() as i32 as c_long;
        let dy = p.u32() as i32 as c_long;
        if format == VAR_TRANSFORM {
            ensure!(4);
        }
        apaint.u.transform = FT_PaintTransform {
            paint: opaque(child),
            affine: FT_Affine23 { xx, xy, dx, yx, yy, dy },
        };
        apaint.format = FT_COLR_PAINTFORMAT_TRANSFORM;
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_TRANSLATE || format == VAR_TRANSLATE {
        ensure!(4);
        let dx = int_to_fixed(p.i16());
        let dy = int_to_fixed(p.i16());
        if format == VAR_TRANSLATE {
            ensure!(4);
        }
        apaint.u.translate = FT_PaintTranslate { paint: opaque(child), dx, dy };
        apaint.format = FT_COLR_PAINTFORMAT_TRANSLATE;
        return true;
    }

    if (FT_COLR_PAINTFORMAT_SCALE..=VAR_SCALE_UNIFORM_CENTER).contains(&format) {
        ensure!(2);
        let scale_x = f2dot14_to_fixed(p.i16());
        let scale_y = if matches!(format, FT_COLR_PAINTFORMAT_SCALE | VAR_SCALE | SCALE_CENTER | VAR_SCALE_CENTER) {
            ensure!(2);
            f2dot14_to_fixed(p.i16())
        } else {
            scale_x
        };
        let (center_x, center_y) =
            if matches!(format, SCALE_CENTER | VAR_SCALE_CENTER | SCALE_UNIFORM_CENTER | VAR_SCALE_UNIFORM_CENTER) {
                ensure!(4);
                (int_to_fixed(p.i16()), int_to_fixed(p.i16()))
            } else {
                (0, 0)
            };
        if matches!(format, VAR_SCALE | VAR_SCALE_CENTER | VAR_SCALE_UNIFORM | VAR_SCALE_UNIFORM_CENTER) {
            ensure!(4);
        }
        apaint.u.scale = FT_PaintScale { paint: opaque(child), scale_x, scale_y, center_x, center_y };
        apaint.format = FT_COLR_PAINTFORMAT_SCALE;
        return true;
    }

    if matches!(format, FT_COLR_PAINTFORMAT_ROTATE | ROTATE_CENTER | VAR_ROTATE | VAR_ROTATE_CENTER) {
        ensure!(2);
        let angle = f2dot14_to_fixed(p.i16());
        let (center_x, center_y) = if matches!(format, ROTATE_CENTER | VAR_ROTATE_CENTER) {
            ensure!(4);
            (int_to_fixed(p.i16()), int_to_fixed(p.i16()))
        } else {
            (0, 0)
        };
        if matches!(format, VAR_ROTATE | VAR_ROTATE_CENTER) {
            ensure!(4);
        }
        apaint.u.rotate = FT_PaintRotate { paint: opaque(child), angle, center_x, center_y };
        apaint.format = FT_COLR_PAINTFORMAT_ROTATE;
        return true;
    }

    if matches!(format, FT_COLR_PAINTFORMAT_SKEW | VAR_SKEW | SKEW_CENTER | VAR_SKEW_CENTER) {
        ensure!(4);
        let x_skew_angle = f2dot14_to_fixed(p.i16());
        let y_skew_angle = f2dot14_to_fixed(p.i16());
        let (center_x, center_y) = if matches!(format, SKEW_CENTER | VAR_SKEW_CENTER) {
            ensure!(4);
            (int_to_fixed(p.i16()), int_to_fixed(p.i16()))
        } else {
            (0, 0)
        };
        if matches!(format, VAR_SKEW | VAR_SKEW_CENTER) {
            ensure!(4);
        }
        apaint.u.skew = FT_PaintSkew { paint: opaque(child), x_skew_angle, y_skew_angle, center_x, center_y };
        apaint.format = FT_COLR_PAINTFORMAT_SKEW;
        return true;
    }

    if format == FT_COLR_PAINTFORMAT_COMPOSITE {
        ensure!(1);
        let mode = p.u8();
        if mode >= FT_COLR_COMPOSITE_MAX {
            return false;
        }
        let Some(backdrop) = child_table_pointer(colr, paint_base, &mut p) else {
            return false;
        };
        apaint.u.composite = FT_PaintComposite {
            source_paint: opaque(child),
            composite_mode: mode as c_int,
            backdrop_paint: opaque(backdrop),
        };
        return true;
    }

    false
}

// -------------------------------------------------------------------------
// Exported API
// -------------------------------------------------------------------------

unsafe fn color_data<'a>(face: *mut FT_FaceRec) -> Option<&'a mut ColorData> {
    if face.is_null() || (*face).internal.is_null() {
        return None;
    }
    Some(&mut (*(*face).internal).color)
}

/// FreeType's `transform_flags`: bit 0 for a non-identity matrix, bit 1 for a non-zero delta.
unsafe fn transform_state(face: *mut FT_FaceRec) -> (Option<FT_Matrix>, Option<FT_Vector>) {
    let ctx = &*(*face).internal;
    let m = ctx
        .transform_matrix
        .filter(|m| m.xy != 0 || m.yx != 0 || m.xx != 0x10000 || m.yy != 0x10000);
    let d = ctx.transform_delta.filter(|d| d.x != 0 || d.y != 0);
    (m, d)
}

#[no_mangle]
pub unsafe extern "C" fn FT_Palette_Data_Get(face: *mut FT_FaceRec, apalette: *mut FT_Palette_Data) -> c_int {
    let Some(cd) = color_data(face) else {
        return FT_ERR_INVALID_FACE_HANDLE;
    };
    if apalette.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    *apalette = cd.palette_data();
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Palette_Select(
    face: *mut FT_FaceRec,
    palette_index: c_ushort,
    apalette: *mut *mut FT_Color,
) -> c_int {
    let Some(cd) = color_data(face) else {
        return FT_ERR_INVALID_FACE_HANDLE;
    };
    if palette_index != cd.palette_index {
        let err = cd.set_palette(palette_index);
        if err != 0 {
            return err;
        }
        cd.palette_index = palette_index;
    }
    if !apalette.is_null() {
        *apalette = if cd.palette.is_empty() { std::ptr::null_mut() } else { cd.palette.as_mut_ptr() };
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Palette_Set_Foreground_Color(face: *mut FT_FaceRec, color: FT_Color) -> c_int {
    let Some(cd) = color_data(face) else {
        return FT_ERR_INVALID_FACE_HANDLE;
    };
    cd.foreground_color = Some(color);
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Color_Glyph_Layer(
    face: *mut FT_FaceRec,
    base_glyph: c_uint,
    aglyph_index: *mut c_uint,
    acolor_index: *mut c_uint,
    iterator: *mut FT_LayerIterator,
) -> u8 {
    if aglyph_index.is_null() || acolor_index.is_null() || iterator.is_null() {
        return 0;
    }
    let Some(cd) = color_data(face) else {
        return 0;
    };
    let num_glyphs = (*face).num_glyphs.max(0) as c_uint;
    if base_glyph >= num_glyphs {
        return 0;
    }
    let Some(colr) = &cd.colr else {
        return 0;
    };
    let it = &mut *iterator;
    if it.p.is_null() {
        // Binary search in the v0 BaseGlyphRecord array.
        let (mut lo, mut hi) = (0usize, colr.num_base_glyphs as usize);
        let mut found = None;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let rec = colr.base_glyphs + mid * BASE_GLYPH_SIZE;
            let gid = rd_u16(rec) as c_uint;
            if gid < base_glyph {
                lo = mid + 1;
            } else if gid > base_glyph {
                hi = mid;
            } else {
                found = Some((rd_u16(rec + 2) as usize, rd_u16(rec + 4) as usize));
                break;
            }
        }
        let Some((first, count)) = found else {
            return 0;
        };
        if count == 0 || first + count > colr.num_layers as usize {
            return 0;
        }
        it.num_layers = count as c_uint;
        it.layer = 0;
        it.p = (colr.layers + LAYER_SIZE * first) as *mut u8;
    }
    if it.layer >= it.num_layers {
        return 0;
    }
    let at = it.p as usize;
    *aglyph_index = rd_u16(at) as c_uint;
    *acolor_index = rd_u16(at + 2) as c_uint;
    it.p = (at + 4) as *mut u8;
    if *aglyph_index >= num_glyphs
        || (*acolor_index != 0xFFFF && *acolor_index >= cd.num_palette_entries as c_uint)
    {
        return 0;
    }
    it.layer += 1;
    1
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Color_Glyph_Paint(
    face: *mut FT_FaceRec,
    base_glyph: c_uint,
    root_transform: c_int,
    paint: *mut FT_OpaquePaint,
) -> u8 {
    if paint.is_null() {
        return 0;
    }
    let Some(colr) = color_data(face).and_then(|cd| cd.colr.as_ref()) else {
        return 0;
    };
    if colr.version < 1 || colr.num_base_glyphs_v1 == 0 || colr.base_glyphs_v1 == 0 {
        return 0;
    }
    if !(*paint).p.is_null() {
        return 0;
    }
    let (mut lo, mut hi) = (0usize, colr.num_base_glyphs_v1);
    let mut paint_offset = None;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let rec = colr.base_glyphs_v1 + 4 + mid * BASE_GLYPH_PAINT_RECORD_SIZE;
        let gid = rd_u16(rec) as c_uint;
        if gid < base_glyph {
            lo = mid + 1;
        } else if gid > base_glyph {
            hi = mid;
        } else {
            paint_offset = Some(rd_u32(rec + 2) as usize);
            break;
        }
    }
    let Some(offset) = paint_offset else {
        return 0;
    };
    if offset == 0 || offset > colr.table_size {
        return 0;
    }
    let p = colr.base_glyphs_v1 + offset;
    if p >= colr.end() {
        return 0;
    }
    (*paint).p = p as *mut u8;
    (*paint).insert_root_transform = (root_transform == FT_COLOR_INCLUDE_ROOT_TRANSFORM) as u8;
    1
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Color_Glyph_ClipBox(
    face: *mut FT_FaceRec,
    base_glyph: c_uint,
    clip_box: *mut FT_ClipBox,
) -> u8 {
    if clip_box.is_null() {
        return 0;
    }
    let Some(colr) = color_data(face).and_then(|cd| cd.colr.as_ref()) else {
        return 0;
    };
    if colr.clip_list == 0 {
        return 0;
    }
    let limit = colr.end();
    let clip_base = colr.clip_list;
    if clip_base > limit - 5 {
        return 0;
    }
    let mut p = Cursor(clip_base);
    if p.u8() != 1 {
        return 0;
    }
    let num_clip_boxes = p.u32() as usize;
    if colr.table_size / 7 < num_clip_boxes || p.0 > limit.saturating_sub(7 * num_clip_boxes) {
        return 0;
    }
    for _ in 0..num_clip_boxes {
        let gid_start = p.u16() as c_uint;
        let gid_end = p.u16() as c_uint;
        let offset = p.u24() as usize;
        if base_glyph < gid_start || base_glyph > gid_end {
            continue;
        }
        let mut p1 = Cursor(clip_base + offset);
        if p1.0 > limit - 1 {
            return 0;
        }
        if p1.u8() > 2 {
            return 0;
        }
        if p1.0 > limit - 8 {
            return 0;
        }
        let metrics = &(*super::active_size(face)).metrics;
        let x_min = super::FT_MulFix(p1.i16() as c_long, metrics.x_scale);
        let y_min = super::FT_MulFix(p1.i16() as c_long, metrics.y_scale);
        let x_max = super::FT_MulFix(p1.i16() as c_long, metrics.x_scale);
        let y_max = super::FT_MulFix(p1.i16() as c_long, metrics.y_scale);
        let mut corners = [
            FT_Vector { x: x_min, y: y_min },
            FT_Vector { x: x_min, y: y_max },
            FT_Vector { x: x_max, y: y_max },
            FT_Vector { x: x_max, y: y_min },
        ];
        let (matrix, delta) = transform_state(face);
        for c in corners.iter_mut() {
            if let Some(m) = &matrix {
                super::FT_Vector_Transform(c, m);
            }
            if let Some(d) = &delta {
                c.x += d.x;
                c.y += d.y;
            }
        }
        *clip_box = FT_ClipBox {
            bottom_left: corners[0],
            top_left: corners[1],
            top_right: corners[2],
            bottom_right: corners[3],
        };
        return 1;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Paint_Layers(
    face: *mut FT_FaceRec,
    iterator: *mut FT_LayerIterator,
    paint: *mut FT_OpaquePaint,
) -> u8 {
    if iterator.is_null() || paint.is_null() {
        return 0;
    }
    let it = &mut *iterator;
    if it.layer == it.num_layers {
        return 0;
    }
    let Some(colr) = color_data(face).and_then(|cd| cd.colr.as_ref()) else {
        return 0;
    };
    let p = it.p as usize;
    let back = it.layer as usize * LAYER_V1_LIST_PAINT_OFFSET_SIZE + LAYER_V1_LIST_NUM_LAYERS_SIZE;
    let Some(first) = p.checked_sub(back) else {
        return 0;
    };
    if first < colr.layers_v1
        || first
            >= colr.layers_v1 + LAYER_V1_LIST_NUM_LAYERS_SIZE + colr.num_layers_v1 * LAYER_V1_LIST_PAINT_OFFSET_SIZE
    {
        return 0;
    }
    if p < colr.layers_v1 || p > colr.end() - 4 {
        return 0;
    }
    let offset = rd_u32(p) as usize;
    (*paint).insert_root_transform = 0;
    let target = colr.layers_v1 + offset;
    if target < colr.paints_start_v1 || target >= colr.end() {
        return 0;
    }
    (*paint).p = target as *mut u8;
    it.p = (p + 4) as *mut u8;
    it.layer += 1;
    1
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Colorline_Stops(
    face: *mut FT_FaceRec,
    color_stop: *mut FT_ColorStop,
    iterator: *mut FT_ColorStopIterator,
) -> u8 {
    if color_stop.is_null() || iterator.is_null() {
        return 0;
    }
    let Some(colr) = color_data(face).and_then(|cd| cd.colr.as_ref()) else {
        return 0;
    };
    let it = &mut *iterator;
    if it.current_color_stop >= it.num_color_stops {
        return 0;
    }
    let mut entry_size = COLOR_STOP_SIZE;
    if it.read_variable != 0 {
        entry_size += VAR_IDX_BASE_SIZE;
    }
    let p = it.p as usize;
    let last_entry = p + (it.num_color_stops - 1 - it.current_color_stop) as usize * entry_size;
    if p < colr.paints_start_v1 || last_entry > colr.end() - entry_size {
        return 0;
    }
    let mut c = Cursor(p);
    let stop_offset = f2dot14_to_fixed(c.i16());
    let palette_index = c.u16();
    let alpha = c.i16();
    if it.read_variable != 0 {
        c.0 += VAR_IDX_BASE_SIZE;
    }
    *color_stop = FT_ColorStop { stop_offset, color: FT_ColorIndex { palette_index, alpha } };
    it.p = c.0 as *mut u8;
    it.current_color_stop += 1;
    1
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Paint(
    face: *mut FT_FaceRec,
    opaque_paint: FT_OpaquePaint,
    paint: *mut FT_COLR_Paint,
) -> u8 {
    if paint.is_null() {
        return 0;
    }
    let Some(colr) = color_data(face).and_then(|cd| cd.colr.as_ref()) else {
        return 0;
    };
    if colr.base_glyphs_v1 == 0 {
        return 0;
    }
    if opaque_paint.insert_root_transform != 0 {
        // Root transform: active size scale (26.6 -> 16.16, rounded), times the FT_Set_Transform
        // matrix, plus the FT_Set_Transform delta converted from 26.6 to 16.16.
        let metrics = &(*super::active_size(face)).metrics;
        let mut m = FT_Matrix {
            xx: (metrics.x_scale + 32) >> 6,
            xy: 0,
            yx: 0,
            yy: (metrics.y_scale + 32) >> 6,
        };
        let (matrix, delta) = transform_state(face);
        if let Some(t) = &matrix {
            super::FT_Matrix_Multiply(t, &mut m);
        }
        let (dx, dy) = delta.map(|d| (d.x * 1024, d.y * 1024)).unwrap_or((0, 0));
        (*paint).format = FT_COLR_PAINTFORMAT_TRANSFORM;
        (*paint).u.transform = FT_PaintTransform {
            paint: opaque(opaque_paint.p as usize),
            affine: FT_Affine23 { xx: m.xx, xy: m.xy, dx, yx: m.yx, yy: m.yy, dy },
        };
        return 1;
    }
    read_paint(colr, opaque_paint.p as usize, &mut *paint) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_layouts_match_freetype_on_lp64() {
        use std::mem::size_of;
        assert_eq!(size_of::<FT_Color>(), 4);
        assert_eq!(size_of::<FT_OpaquePaint>(), 16);
        assert_eq!(size_of::<FT_ColorStopIterator>(), 24);
        assert_eq!(size_of::<FT_ColorLine>(), 32);
        assert_eq!(size_of::<FT_ColorStop>(), 16);
        assert_eq!(size_of::<FT_Affine23>(), 48);
        // Largest member: FT_PaintTransform (16 + 48) and FT_PaintRadialGradient (32 + 48).
        assert_eq!(size_of::<FT_COLR_PaintUnion>(), 80);
        assert_eq!(size_of::<FT_COLR_Paint>(), 88);
        assert_eq!(size_of::<FT_ClipBox>(), 64);
        assert_eq!(size_of::<FT_Palette_Data>(), 40);
    }

    #[test]
    fn cpal_without_palettes_is_rejected() {
        // version 0, 1 entry, 0 palettes, 1 color, colors at offset 12.
        let cpal = [0u8, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 12, 1, 2, 3, 4];
        let cd = ColorData::load(None, Some(&cpal), false);
        assert!(cd.cpal.is_none());
        assert_eq!(cd.num_palette_entries, 1);
    }

    #[test]
    fn cpal_palette_is_bgra() {
        // version 0, 2 entries, 1 palette, 2 colors, colors at 14; palette 0 starts at color 0.
        let cpal = [0u8, 0, 0, 2, 0, 1, 0, 2, 0, 0, 0, 14, 0, 0, 10, 20, 30, 40, 50, 60, 70, 80];
        let cd = ColorData::load(None, Some(&cpal), false);
        assert!(cd.cpal.is_some());
        assert_eq!(cd.palette[0], FT_Color { blue: 10, green: 20, red: 30, alpha: 40 });
        assert_eq!(cd.palette[1], FT_Color { blue: 50, green: 60, red: 70, alpha: 80 });
    }
}
