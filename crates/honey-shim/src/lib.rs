//! C ABI drop-in replacement library for low-level OS FreeType substitution.
//!
//! Exposes standard FreeType 2 structs and functions so that GTK, Qt, Cairo,
//! HarfBuzz, and Chromium/Skia can link or preload directly against Honey's Quartz engine.

#![allow(non_snake_case)]
#![allow(non_camel_case_types)]

mod colr;
mod kern;

use honey_core::postscript::{self, PsEncoding, PsFont, PsGlyph, PathOp};
use honey_core::ttglyf::{self, TtFace, VarState};
use honey_core::{
    font_dilation_px, QUARTZ_FONT_DILATION_PER_EM, QUARTZ_LIGHT_CODE_DILATION_PER_EM, QUARTZ_LIGHT_TEXT_DILATION_PER_EM, DesktopProfile, HoneyFace, OutlineBuilder, PathRasterizer, Point,
};
use std::ffi::{c_char, c_int, c_long, c_short, c_uchar, c_uint, c_ulong, c_ushort, c_void, CStr, CString};
use std::fs;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

fn get_active_profile() -> DesktopProfile {
    static PROFILE: OnceLock<DesktopProfile> = OnceLock::new();
    *PROFILE.get_or_init(|| {
        if let Ok(p) = std::env::var("HONEY_PROFILE") {
            match p.to_lowercase().as_str() {
                "gnome" => DesktopProfile::Gnome,
                "kde" => DesktopProfile::Kde,
                _ => DesktopProfile::Standard,
            }
        } else if let Ok(d) = std::env::var("XDG_CURRENT_DESKTOP") {
            let upper = d.to_uppercase();
            if upper.contains("GNOME") {
                DesktopProfile::Gnome
            } else if upper.contains("KDE") {
                DesktopProfile::Kde
            } else {
                DesktopProfile::Standard
            }
        } else {
            DesktopProfile::Standard
        }
    })
}

/// Programs whose text is mostly dark on a light page (browsers, office suites, document viewers).
/// `HONEY_LIGHT_TEXT` is set for the whole session, but they keep the general dilation.
const DOCUMENT_PROGRAMS: &[&str] = &[
    "firefox", "firefox-bin", "librewolf", "zen", "zen-bin", "thunderbird", "thunderbird-bin", "epiphany",
    "WebKitWebProcess", "soffice.bin", "okular", "evince", "papers", "xreader", "atril", "zathura", "gs",
    "gimp", "inkscape", "scribus", "wps", "wpspdf", "et", "wpp", "DesktopEditors",
];

fn uses_light_text(requested: Option<&str>, program: &str) -> bool {
    requested == Some("1") && !DOCUMENT_PROGRAMS.contains(&program)
}

/// Light text on a dark background was announced with `HONEY_LIGHT_TEXT=1`: the FreeType API never
/// receives the colours.
fn light_text_active() -> bool {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    *ACTIVE.get_or_init(|| {
        let exe = fs::read_link("/proc/self/exe").unwrap_or_default();
        let program = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        uses_light_text(std::env::var("HONEY_LIGHT_TEXT").ok().as_deref(), program)
    })
}

/// How many times the general dilation a face gets.
fn dilation_gain(light: bool, monospaced: bool) -> f32 {
    match (light, monospaced) {
        (false, _) => 1.0,
        (true, false) => QUARTZ_LIGHT_TEXT_DILATION_PER_EM / QUARTZ_FONT_DILATION_PER_EM,
        (true, true) => QUARTZ_LIGHT_CODE_DILATION_PER_EM / QUARTZ_FONT_DILATION_PER_EM,
    }
}

extern "C" {
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
    fn malloc(size: usize) -> *mut c_void;
}

/// Parsed face backing `ctx`, with its active variation coordinates applied.
///
/// The parse is cached in the context and only redone when the variation coordinates change:
/// re-parsing the table directory on every call cost ~500 ns, which made cmap lookups, advances
/// and kerning 30-80x slower than FreeType on the shaping hot path.
///
/// # Safety
/// `ctx` must be a live `FaceContext` owned by an open `FT_Face`. The returned face borrows the
/// font bytes owned by the context, whose heap buffer never moves or changes while the face is
/// open; it must not be used after `FT_Done_Face` or across a change of variation coordinates.
unsafe fn ctx_face<'a>(ctx: *const FaceContext) -> Option<&'a HoneyFace<'static>> {
    if ctx.is_null() {
        return None;
    }
    let ctx = ctx as *mut FaceContext;
    let stale = match &(*ctx).parsed {
        Some((_, coords)) => *coords != (*ctx).var_coords,
        None => true,
    };
    if stale {
        let bytes: &[u8] = &(&(*ctx).font_data)[..];
        let data: &'static [u8] = slice::from_raw_parts(bytes.as_ptr(), bytes.len());
        let mut hf = HoneyFace::from_slice(data, (*ctx).actual_face_index).ok()?;
        for &(tag, value) in &(*ctx).var_coords {
            hf.set_variation(tag, value);
        }
        (*ctx).parsed = Some((hf, (*ctx).var_coords.clone()));
    }
    (*ctx).parsed.as_ref().map(|(hf, _)| hf)
}

/// The raw TrueType loader of the face, built on first use (`None` for CFF/bitmap faces or when
/// the variation state cannot be reproduced exactly).
///
/// # Safety
/// Same contract as [`ctx_face`]: `ctx` is a live context and the result borrows its font bytes.
unsafe fn ctx_tt<'a>(ctx: *mut FaceContext) -> Option<&'a TtFace<'static>> {
    if ctx.is_null() || !(*ctx).var_exact {
        return None;
    }
    if (*ctx).tt.is_none() {
        let hf = ctx_face(ctx)?;
        let num_axes = hf.variation_axes().len();
        let tt = TtFace::new(hf, hf.number_of_glyphs() as u32, num_axes, (*ctx).incremental.is_some() && (*ctx).ps.is_none());
        (*ctx).tt = Some(tt);
    }
    (*ctx).tt.as_ref().and_then(|t| t.as_ref())
}

/// Recompute FreeType's normalized coordinates after a variation change.
///
/// `blend`: coordinates given through `FT_Set_Var_Blend_Coordinates`, stored as is (FreeType
/// applies no `avar` mapping to them). Otherwise the current design coordinates are normalized
/// with `ft_var_to_normalized`. `named`: a named instance is selected (`face_index >> 16`).
unsafe fn sync_var_state(ctx: *mut FaceContext, blend: Option<Vec<i64>>, named: bool, is_variation: bool) {
    let Some(hf) = ctx_face(ctx) else { return };
    let axes = hf.variation_axes();
    let coords = match blend {
        Some(b) => Some((0..axes.len()).map(|i| b.get(i).copied().unwrap_or(0).clamp(-0x10000, 0x10000)).collect()),
        None => hf.table_data(*b"fvar").and_then(ttglyf::fvar_axes).and_then(|fixed| {
            let design: Vec<i64> = current_design_coords(ctx, &axes).iter().map(|&v| to_fixed(v) as i64).collect();
            ttglyf::normalize_design(&fixed, hf.table_data(*b"avar"), &design)
        }),
    };
    match coords {
        Some(c) => {
            (*ctx).var_exact = true;
            (*ctx).var_state.coords = c;
        }
        None => (*ctx).var_exact = false,
    }
    (*ctx).var_state.non_default = named || is_variation;
    (*ctx).var_state.is_variation = is_variation;
}

/// Advance width as `tt_face_get_metrics` reads it (CFF/CFF2 glyph loads and the fast
/// `FT_Get_Advance` path): the `hmtx` entry, adjusted by `HVAR` only when `FT_IS_VARIATION`
/// (named instances keep the default advances). Using `HVAR` latches
/// `TT_FACE_FLAG_VAR_HADVANCE` on the face, like FreeType's lazy table load.
unsafe fn hmtx_advance_units(ctx: *mut FaceContext, hf: &HoneyFace<'static>, gid: c_uint) -> c_long {
    let Some((hmtx, num_hmetrics)) = (*ctx).hmtx else {
        return hf.glyph_hor_advance(gid).unwrap_or(0) as c_long;
    };
    let (_, mut aw) = ttglyf::hmtx_metrics(hmtx, num_hmetrics, gid);
    let vs = &(*ctx).var_state;
    if vs.is_variation && vs.coords.iter().any(|&c| c != 0) {
        if (*ctx).hvar.is_none() {
            let axes = hf.variation_axes().len();
            (*ctx).hvar = Some(hf.table_data(*b"HVAR").and_then(|d| ttglyf::Hvar::parse(d, axes)));
        }
        if let Some(Some(h)) = &(*ctx).hvar {
            if let Some(d) = h.advance_delta(gid, &(*ctx).var_state.coords) {
                aw = (aw + d) as u16 as i64;
                (*ctx).var_state.hvar_latched = true;
            }
        }
    }
    aw as c_long
}

/// CFF (version 1) Top DICT declares a CID-keyed font (ROS operator, 12 30).
fn cff_is_cid(cff: &[u8]) -> bool {
    fn index_end(d: &[u8], off: usize) -> Option<(usize, usize, usize)> {
        // Returns (data start, first object offset, end of INDEX).
        let count = u16::from_be_bytes([*d.get(off)?, *d.get(off + 1)?]) as usize;
        if count == 0 {
            return Some((off + 2, 0, off + 2));
        }
        let size = *d.get(off + 2)? as usize;
        let read = |i: usize| -> Option<usize> {
            let mut v = 0usize;
            for k in 0..size {
                v = (v << 8) | *d.get(off + 3 + i * size + k)? as usize;
            }
            Some(v)
        };
        let data = off + 3 + (count + 1) * size - 1;
        Some((data, read(0)?, data + read(count)?))
    }
    let Some(&hdr) = cff.get(2) else { return false };
    let Some((_, _, name_end)) = index_end(cff, hdr as usize) else { return false };
    let Some((data, first, _)) = index_end(cff, name_end) else { return false };
    let count = u16::from_be_bytes([cff.get(name_end).copied().unwrap_or(0), cff.get(name_end + 1).copied().unwrap_or(0)]);
    if count == 0 {
        return false;
    }
    // Scan the first Top DICT for operator 12 30, skipping operands.
    let size = cff.get(name_end + 2).copied().unwrap_or(1) as usize;
    let mut second = 0usize;
    for k in 0..size {
        second = (second << 8) | cff.get(name_end + 3 + size + k).copied().unwrap_or(0) as usize;
    }
    let (start, end) = (data + first, (data + second).min(cff.len()));
    let mut i = start;
    while i < end {
        let b = cff[i];
        match b {
            12 => return cff.get(i + 1) == Some(&30),
            0..=21 => i += 1,
            28 => i += 3,
            29 => i += 5,
            30 => {
                i += 1;
                while i < end && cff[i] & 0x0F != 0x0F && cff[i] >> 4 != 0x0F {
                    i += 1;
                }
                i += 1;
            }
            32..=246 => i += 1,
            247..=254 => i += 2,
            _ => i += 1,
        }
    }
    false
}

/// Copy of `outline` dilated outwards by the Quartz font smoothing distance (device space).
///
/// `px_size` is the font size of the glyph in device pixels per em. Every edge moves out by
/// `font_dilation_px` on each side, the way CoreGraphics applies
/// `CGContextSetFontDilation`; advances and glyph metrics are untouched. Returns the new points
/// in `DILATED_UNITS_PER_PX` units, to be used with the caller's tags/contours.
/// Fixed-point resolution used for dilated outlines: 1/4096 px (26.6 coordinates shifted by 6),
/// so sub-1/64 dilation distances are not re-quantized on axis-aligned edges.
const DILATED_UNITS_PER_PX: c_long = 4096;

/// Run `f` on `outline` dilated for Quartz font smoothing (in `DILATED_UNITS_PER_PX` units,
/// points in a reused per-thread buffer), or on the outline itself in 26.6 when `dilate` is
/// false or the profile has no dilation.
unsafe fn with_dilated_outline<R>(outline: &FT_Outline, px_size: f32, dilate: bool, f: impl FnOnce(&FT_Outline, c_long) -> R) -> R {
    let plain = FT_Outline { ..*outline };
    let n = outline.n_points.max(0) as usize;
    let d = font_dilation_px(get_active_profile(), px_size) as f64 * DILATED_UNITS_PER_PX as f64;
    if !dilate || n == 0 || outline.points.is_null() || d <= 0.0 {
        return f(&plain, 64);
    }
    // Taken out of the thread-local and put back: reentrant calls start from an empty buffer.
    let mut points = DILATE_SCRATCH.try_with(|sc| sc.take()).unwrap_or_default();
    points.clear();
    points.extend(slice::from_raw_parts(outline.points, n).iter().map(|p| FT_Vector { x: p.x << 6, y: p.y << 6 }));
    let mut tmp = FT_Outline { points: points.as_mut_ptr(), ..*outline };
    // Symmetric growth: both sides move out by `d`, no anchoring shift.
    let r = if offset_outline(&mut tmp, d, d, (0.0, 0.0)) == 0 {
        f(&tmp, DILATED_UNITS_PER_PX)
    } else {
        f(&plain, 64)
    };
    let _ = DILATE_SCRATCH.try_with(|sc| sc.set(points));
    r
}

unsafe fn quartz_dilated_points(outline: &FT_Outline, px_size: f32) -> Option<Vec<FT_Vector>> {
    let n = outline.n_points.max(0) as usize;
    if n == 0 || outline.points.is_null() {
        return None;
    }
    let d = font_dilation_px(get_active_profile(), px_size) as f64 * DILATED_UNITS_PER_PX as f64;
    if d <= 0.0 {
        return None;
    }
    let mut points: Vec<FT_Vector> = slice::from_raw_parts(outline.points, n)
        .iter()
        .map(|p| FT_Vector { x: p.x << 6, y: p.y << 6 })
        .collect();
    let mut tmp = FT_Outline { points: points.as_mut_ptr(), ..*outline };
    // Symmetric growth: both sides move out by `d`, no anchoring shift.
    if offset_outline(&mut tmp, d, d, (0.0, 0.0)) != 0 {
        return None;
    }
    Some(points)
}

pub const FT_GLYPH_FORMAT_BITMAP: c_uint = 0x6269_7473; // 'bits'
pub const FT_GLYPH_FORMAT_OUTLINE: c_uint = 0x6f75_746c; // 'outl'
pub const FT_PIXEL_MODE_NONE: c_uchar = 0;
pub const FT_PIXEL_MODE_MONO: c_uchar = 1;
pub const FT_PIXEL_MODE_GRAY: c_uchar = 2;
pub const FT_PIXEL_MODE_GRAY2: c_uchar = 3;
pub const FT_PIXEL_MODE_GRAY4: c_uchar = 4;
pub const FT_PIXEL_MODE_LCD: c_uchar = 5;
pub const FT_PIXEL_MODE_LCD_V: c_uchar = 6;
pub const FT_PIXEL_MODE_BGRA: c_uchar = 7;

pub const FT_LOAD_DEFAULT: c_int = 0;
pub const FT_LOAD_NO_SCALE: c_int = 1 << 0;
pub const FT_LOAD_NO_HINTING: c_int = 1 << 1;
pub const FT_LOAD_RENDER: c_int = 1 << 2;
pub const FT_LOAD_NO_BITMAP: c_int = 1 << 3;
pub const FT_LOAD_VERTICAL_LAYOUT: c_int = 1 << 4;
pub const FT_LOAD_ADVANCE_ONLY: c_int = 1 << 8;
/// linearHoriAdvance and linearVertAdvance in font units.
pub const FT_LOAD_LINEAR_DESIGN: c_int = 1 << 13;

pub const FT_KERNING_DEFAULT: c_uint = 0;
pub const FT_KERNING_UNFITTED: c_uint = 1;
pub const FT_KERNING_UNSCALED: c_uint = 2;

pub const FT_FACE_FLAG_SCALABLE: c_long = 1 << 0;
pub const FT_FACE_FLAG_FIXED_SIZES: c_long = 1 << 1;
pub const FT_FACE_FLAG_FIXED_WIDTH: c_long = 1 << 2;
pub const FT_FACE_FLAG_SFNT: c_long = 1 << 3;
pub const FT_FACE_FLAG_HORIZONTAL: c_long = 1 << 4;
pub const FT_FACE_FLAG_VERTICAL: c_long = 1 << 5;
pub const FT_FACE_FLAG_KERNING: c_long = 1 << 6;
pub const FT_FACE_FLAG_FAST_GLYPHS: c_long = 1 << 7;
pub const FT_FACE_FLAG_MULTIPLE_MASTERS: c_long = 1 << 8;
pub const FT_FACE_FLAG_GLYPH_NAMES: c_long = 1 << 9;
pub const FT_FACE_FLAG_EXTERNAL_STREAM: c_long = 1 << 10;
pub const FT_FACE_FLAG_HINTER: c_long = 1 << 11;
pub const FT_FACE_FLAG_CID_KEYED: c_long = 1 << 12;
pub const FT_FACE_FLAG_TRICKY: c_long = 1 << 13;
pub const FT_FACE_FLAG_COLOR: c_long = 1 << 14;
pub const FT_FACE_FLAG_VARIATION: c_long = 1 << 15;

pub const FT_STYLE_FLAG_ITALIC: c_long = 1 << 0;
pub const FT_STYLE_FLAG_BOLD: c_long = 1 << 1;

pub const FT_SFNT_HEAD: c_uint = 0;
pub const FT_SFNT_MAXP: c_uint = 1;
pub const FT_SFNT_OS2: c_uint = 2;
pub const FT_SFNT_HHEA: c_uint = 3;
pub const FT_SFNT_VHEA: c_uint = 4;
pub const FT_SFNT_POST: c_uint = 5;
pub const FT_SFNT_PCLT: c_uint = 6;

#[repr(C)]
pub struct FT_Bitmap {
    pub rows: c_uint,
    pub width: c_uint,
    pub pitch: c_int,
    pub buffer: *mut c_uchar,
    pub num_grays: c_ushort,
    pub pixel_mode: c_uchar,
    pub palette_mode: c_uchar,
    pub palette: *mut c_void,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct FT_Glyph_Metrics {
    pub width: c_long,
    pub height: c_long,
    pub horiBearingX: c_long,
    pub horiBearingY: c_long,
    pub horiAdvance: c_long,
    pub vertBearingX: c_long,
    pub vertBearingY: c_long,
    pub vertAdvance: c_long,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct FT_Vector {
    pub x: c_long,
    pub y: c_long,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct FT_BBox {
    pub xMin: c_long,
    pub yMin: c_long,
    pub xMax: c_long,
    pub yMax: c_long,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct FT_Matrix {
    pub xx: c_long,
    pub xy: c_long,
    pub yx: c_long,
    pub yy: c_long,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct FT_Outline {
    pub n_contours: c_short,
    pub n_points: c_short,
    pub points: *mut FT_Vector,
    pub tags: *mut c_char,
    pub contours: *mut c_short,
    pub flags: c_int,
}

pub type FT_Outline_MoveToFunc =
    Option<unsafe extern "C" fn(to: *const FT_Vector, user: *mut c_void) -> c_int>;
pub type FT_Outline_LineToFunc =
    Option<unsafe extern "C" fn(to: *const FT_Vector, user: *mut c_void) -> c_int>;
pub type FT_Outline_ConicToFunc = Option<
    unsafe extern "C" fn(control: *const FT_Vector, to: *const FT_Vector, user: *mut c_void) -> c_int,
>;
pub type FT_Outline_CubicToFunc = Option<
    unsafe extern "C" fn(
        control1: *const FT_Vector,
        control2: *const FT_Vector,
        to: *const FT_Vector,
        user: *mut c_void,
    ) -> c_int,
>;

#[repr(C)]
pub struct FT_Outline_Funcs {
    pub move_to: FT_Outline_MoveToFunc,
    pub line_to: FT_Outline_LineToFunc,
    pub conic_to: FT_Outline_ConicToFunc,
    pub cubic_to: FT_Outline_CubicToFunc,
    pub shift: c_int,
    pub delta: c_long,
}

#[repr(C)]
pub struct FT_GlyphSlotRec {
    pub library: *mut c_void,
    pub face: *mut FT_FaceRec,
    pub next: *mut FT_GlyphSlotRec,
    pub glyph_index: c_uint,
    pub generic: [usize; 2],
    pub metrics: FT_Glyph_Metrics,
    pub linearHoriAdvance: c_long,
    pub linearVertAdvance: c_long,
    pub advance: FT_Vector,
    pub format: c_uint,
    pub bitmap: FT_Bitmap,
    pub bitmap_left: c_int,
    pub bitmap_top: c_int,
    pub outline: FT_Outline,
    pub num_subglyphs: c_uint,
    pub subglyphs: *mut c_void,
    pub control_data: *mut c_void,
    pub control_len: c_long,
    pub lsb_delta: c_long,
    pub rsb_delta: c_long,
    pub other: *mut c_void,
    pub internal: *mut c_void,
}

#[repr(C)]
pub struct FT_CharMapRec {
    pub face: *mut FT_FaceRec,
    pub encoding: c_uint,
    pub platform_id: c_ushort,
    pub encoding_id: c_ushort,
}

#[repr(C)]
pub struct FT_Size_Metrics {
    pub x_ppem: c_ushort,
    pub y_ppem: c_ushort,
    pub x_scale: c_long,
    pub y_scale: c_long,
    pub ascender: c_long,
    pub descender: c_long,
    pub height: c_long,
    pub max_advance: c_long,
}

#[repr(C)]
pub struct FT_SizeRec {
    pub face: *mut FT_FaceRec,
    pub generic: [usize; 2],
    pub metrics: FT_Size_Metrics,
    pub internal: *mut c_void,
}

#[repr(C)]
pub struct FT_FaceRec {
    pub num_faces: c_long,
    pub face_index: c_long,
    pub face_flags: c_long,
    pub style_flags: c_long,
    pub num_glyphs: c_long,
    pub family_name: *mut c_char,
    pub style_name: *mut c_char,
    pub num_fixed_sizes: c_int,
    pub available_sizes: *mut c_void,
    pub num_charmaps: c_int,
    pub charmaps: *mut *mut FT_CharMapRec,
    pub generic: [usize; 2],
    pub bbox: FT_BBox,
    pub units_per_EM: c_ushort,
    pub ascender: c_short,
    pub descender: c_short,
    pub height: c_short,
    pub max_advance_width: c_short,
    pub max_advance_height: c_short,
    pub underline_position: c_short,
    pub underline_thickness: c_short,
    pub glyph: *mut FT_GlyphSlotRec,
    pub size: *mut FT_SizeRec,
    pub charmap: *mut FT_CharMapRec,

    pub driver: *mut c_void,
    pub memory: *mut c_void,
    pub stream: *mut c_void,
    pub sizes_list: [usize; 2],
    pub autohint: [usize; 2],
    pub extensions: *mut c_void,
    pub internal: *mut FaceContext,
}

#[repr(C)]
pub struct FT_GlyphRec {
    pub library: *mut c_void,
    pub clazz: *const c_void,
    pub format: c_uint,
    pub advance: FT_Vector,
}

#[repr(C)]
pub struct FT_BitmapGlyphRec {
    pub root: FT_GlyphRec,
    pub left: c_int,
    pub top: c_int,
    pub bitmap: FT_Bitmap,
}

#[repr(C)]
pub struct FT_OutlineGlyphRec {
    pub root: FT_GlyphRec,
    pub outline: FT_Outline,
    /// Honey private, past the end of FreeType's struct (glyph objects are always allocated by the
    /// library): font size the outline was loaded at, which sets its Quartz dilation.
    px_size: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SfntNameRecord {
    pub platform_id: c_ushort,
    pub encoding_id: c_ushort,
    pub language_id: c_ushort,
    pub name_id: c_ushort,
    pub offset: usize,
    pub len: usize,
}

#[repr(C)]
pub struct TT_OS2 {
    pub version: c_ushort,
    pub xAvgCharWidth: c_short,
    pub usWeightClass: c_ushort,
    pub usWidthClass: c_ushort,
    pub fsType: c_ushort,
    pub ySubscriptXSize: c_short,
    pub ySubscriptYSize: c_short,
    pub ySubscriptXOffset: c_short,
    pub ySubscriptYOffset: c_short,
    pub ySuperscriptXSize: c_short,
    pub ySuperscriptYSize: c_short,
    pub ySuperscriptXOffset: c_short,
    pub ySuperscriptYOffset: c_short,
    pub yStrikeoutSize: c_short,
    pub yStrikeoutPosition: c_short,
    pub sFamilyClass: c_short,
    pub panose: [c_uchar; 10],
    pub ulUnicodeRange1: c_ulong,
    pub ulUnicodeRange2: c_ulong,
    pub ulUnicodeRange3: c_ulong,
    pub ulUnicodeRange4: c_ulong,
    pub achVendID: [c_char; 4],
    pub fsSelection: c_ushort,
    pub usFirstCharIndex: c_ushort,
    pub usLastCharIndex: c_ushort,
    pub sTypoAscender: c_short,
    pub sTypoDescender: c_short,
    pub sTypoLineGap: c_short,
    pub usWinAscent: c_ushort,
    pub usWinDescent: c_ushort,
    pub ulCodePageRange1: c_ulong,
    pub ulCodePageRange2: c_ulong,
    pub sxHeight: c_short,
    pub sCapHeight: c_short,
    pub usDefaultChar: c_ushort,
    pub usBreakChar: c_ushort,
    pub usMaxContext: c_ushort,
    pub usLowerOpticalPointSize: c_ushort,
    pub usUpperOpticalPointSize: c_ushort,
}

fn parse_os2_table(data: &[u8]) -> Option<TT_OS2> {
    if data.len() < 78 {
        return None;
    }
    let read_u16 = |off: usize| -> u16 {
        if off + 2 <= data.len() {
            u16::from_be_bytes([data[off], data[off + 1]])
        } else {
            0
        }
    };
    let read_i16 = |off: usize| -> i16 { read_u16(off) as i16 };
    let read_u32 = |off: usize| -> u32 {
        if off + 4 <= data.len() {
            u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        } else {
            0
        }
    };

    let version = read_u16(0);
    let mut panose = [0u8; 10];
    if data.len() >= 42 {
        panose.copy_from_slice(&data[32..42]);
    }
    let mut vend = [0 as c_char; 4];
    if data.len() >= 62 {
        for i in 0..4 {
            vend[i] = data[58 + i] as c_char;
        }
    }

    Some(TT_OS2 {
        version,
        xAvgCharWidth: read_i16(2),
        usWeightClass: read_u16(4),
        usWidthClass: read_u16(6),
        fsType: read_u16(8),
        ySubscriptXSize: read_i16(10),
        ySubscriptYSize: read_i16(12),
        ySubscriptXOffset: read_i16(14),
        ySubscriptYOffset: read_i16(16),
        ySuperscriptXSize: read_i16(18),
        ySuperscriptYSize: read_i16(20),
        ySuperscriptXOffset: read_i16(22),
        ySuperscriptYOffset: read_i16(24),
        yStrikeoutSize: read_i16(26),
        yStrikeoutPosition: read_i16(28),
        sFamilyClass: read_i16(30),
        panose,
        ulUnicodeRange1: read_u32(42) as c_ulong,
        ulUnicodeRange2: read_u32(46) as c_ulong,
        ulUnicodeRange3: read_u32(50) as c_ulong,
        ulUnicodeRange4: read_u32(54) as c_ulong,
        achVendID: vend,
        fsSelection: read_u16(62),
        usFirstCharIndex: read_u16(64),
        usLastCharIndex: read_u16(66),
        sTypoAscender: read_i16(68),
        sTypoDescender: read_i16(70),
        sTypoLineGap: read_i16(72),
        usWinAscent: read_u16(74),
        usWinDescent: read_u16(76),
        ulCodePageRange1: if version >= 1 { read_u32(78) as c_ulong } else { 0 },
        ulCodePageRange2: if version >= 1 { read_u32(82) as c_ulong } else { 0 },
        sxHeight: if version >= 2 { read_i16(86) } else { 0 },
        sCapHeight: if version >= 2 { read_i16(88) } else { 0 },
        usDefaultChar: if version >= 2 { read_u16(90) } else { 0 },
        usBreakChar: if version >= 2 { read_u16(92) } else { 0 },
        usMaxContext: if version >= 2 { read_u16(94) } else { 0 },
        usLowerOpticalPointSize: if version >= 5 { read_u16(96) } else { 0 },
        usUpperOpticalPointSize: if version >= 5 { read_u16(98) } else { 0 },
    })
}

#[repr(C)]
pub struct TT_Header {
    pub Table_Version: c_long,
    pub Font_Revision: c_long,
    pub CheckSum_Adjust: c_long,
    pub Magic_Number: c_long,
    pub Flags: c_ushort,
    pub Units_Per_EM: c_ushort,
    pub Created: [c_ulong; 2],
    pub Modified: [c_ulong; 2],
    pub xMin: c_short,
    pub yMin: c_short,
    pub xMax: c_short,
    pub yMax: c_short,
    pub Mac_Style: c_ushort,
    pub Lowest_Rec_PPEM: c_ushort,
    pub Font_Direction: c_short,
    pub Index_To_Loc_Format: c_short,
    pub Glyph_Data_Format: c_short,
}

#[repr(C)]
pub struct TT_HoriHeader {
    pub Version: c_long,
    pub Ascender: c_short,
    pub Descender: c_short,
    pub Line_Gap: c_short,
    pub advance_Width_Max: c_ushort,
    pub min_Left_Side_Bearing: c_short,
    pub min_Right_Side_Bearing: c_short,
    pub xMax_Extent: c_short,
    pub caret_Slope_Rise: c_short,
    pub caret_Slope_Run: c_short,
    pub caret_Offset: c_short,
    pub Reserved: [c_short; 4],
    pub metric_Data_Format: c_short,
    pub number_Of_HMetrics: c_ushort,
    pub long_metrics: *mut c_void,
    pub short_metrics: *mut c_void,
}

#[repr(C)]
pub struct TT_Postscript {
    pub FormatType: c_long,
    pub italicAngle: c_long,
    pub underlinePosition: c_short,
    pub underlineThickness: c_short,
    pub isFixedPitch: c_ulong,
    pub minMemType42: c_ulong,
    pub maxMemType42: c_ulong,
    pub minMemType1: c_ulong,
    pub maxMemType1: c_ulong,
}

#[repr(C)]
pub struct TT_MaxProfile {
    pub version: c_long,
    pub numGlyphs: c_ushort,
    pub maxPoints: c_ushort,
    pub maxContours: c_ushort,
    pub maxCompositePoints: c_ushort,
    pub maxCompositeContours: c_ushort,
    pub maxZones: c_ushort,
    pub maxTwilightPoints: c_ushort,
    pub maxStorage: c_ushort,
    pub maxFunctionDefs: c_ushort,
    pub maxInstructionDefs: c_ushort,
    pub maxStackElements: c_ushort,
    pub maxSizeOfInstructions: c_ushort,
    pub maxComponentElements: c_ushort,
    pub maxComponentDepth: c_ushort,
}

fn parse_head_table(data: &[u8]) -> Option<TT_Header> {
    if data.len() < 54 {
        return None;
    }
    let read_u16 = |off: usize| -> u16 {
        u16::from_be_bytes([data[off], data[off + 1]])
    };
    let read_i16 = |off: usize| -> i16 { read_u16(off) as i16 };
    let read_u32 = |off: usize| -> u32 {
        u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    };
    let read_i32 = |off: usize| -> i32 { read_u32(off) as i32 };

    Some(TT_Header {
        Table_Version: read_i32(0) as c_long,
        Font_Revision: read_i32(4) as c_long,
        CheckSum_Adjust: read_i32(8) as c_long,
        Magic_Number: read_u32(12) as c_long,
        Flags: read_u16(16),
        Units_Per_EM: read_u16(18),
        Created: [read_u32(20) as c_ulong, read_u32(24) as c_ulong],
        Modified: [read_u32(28) as c_ulong, read_u32(32) as c_ulong],
        xMin: read_i16(36),
        yMin: read_i16(38),
        xMax: read_i16(40),
        yMax: read_i16(42),
        Mac_Style: read_u16(44),
        Lowest_Rec_PPEM: read_u16(46),
        Font_Direction: read_i16(48),
        Index_To_Loc_Format: read_i16(50),
        Glyph_Data_Format: read_i16(52),
    })
}

fn parse_hhea_table(data: &[u8]) -> Option<TT_HoriHeader> {
    if data.len() < 36 {
        return None;
    }
    let read_u16 = |off: usize| -> u16 {
        u16::from_be_bytes([data[off], data[off + 1]])
    };
    let read_i16 = |off: usize| -> i16 { read_u16(off) as i16 };
    let read_i32 = |off: usize| -> i32 {
        i32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    };

    Some(TT_HoriHeader {
        Version: read_i32(0) as c_long,
        Ascender: read_i16(4),
        Descender: read_i16(6),
        Line_Gap: read_i16(8),
        advance_Width_Max: read_u16(10),
        min_Left_Side_Bearing: read_i16(12),
        min_Right_Side_Bearing: read_i16(14),
        xMax_Extent: read_i16(16),
        caret_Slope_Rise: read_i16(18),
        caret_Slope_Run: read_i16(20),
        caret_Offset: read_i16(22),
        Reserved: [read_i16(24), read_i16(26), read_i16(28), read_i16(30)],
        metric_Data_Format: read_i16(32),
        number_Of_HMetrics: read_u16(34),
        long_metrics: ptr::null_mut(),
        short_metrics: ptr::null_mut(),
    })
}

fn parse_post_table(data: &[u8]) -> Option<TT_Postscript> {
    if data.len() < 32 {
        return None;
    }
    let read_u16 = |off: usize| -> u16 {
        u16::from_be_bytes([data[off], data[off + 1]])
    };
    let read_i16 = |off: usize| -> i16 { read_u16(off) as i16 };
    let read_u32 = |off: usize| -> u32 {
        u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    };
    let read_i32 = |off: usize| -> i32 { read_u32(off) as i32 };

    Some(TT_Postscript {
        FormatType: read_i32(0) as c_long,
        italicAngle: read_i32(4) as c_long,
        underlinePosition: read_i16(8),
        underlineThickness: read_i16(10),
        isFixedPitch: read_u32(12) as c_ulong,
        minMemType42: read_u32(16) as c_ulong,
        maxMemType42: read_u32(20) as c_ulong,
        minMemType1: read_u32(24) as c_ulong,
        maxMemType1: read_u32(28) as c_ulong,
    })
}

fn parse_maxp_table(data: &[u8]) -> Option<TT_MaxProfile> {
    if data.len() < 6 {
        return None;
    }
    let read_u16 = |off: usize| -> u16 {
        u16::from_be_bytes([data[off], data[off + 1]])
    };
    let read_u32 = |off: usize| -> u32 {
        u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    };

    let ver = read_u32(0);
    let num_glyphs = read_u16(4);

    let (max_points, max_contours, max_comp_pts, max_comp_contours, max_zones, max_twilight, max_storage, max_func_defs, max_instr_defs, max_stack, max_size_instr, max_comp_elem, max_comp_depth) =
        if data.len() >= 32 {
            (
                read_u16(6),
                read_u16(8),
                read_u16(10),
                read_u16(12),
                read_u16(14),
                read_u16(16),
                read_u16(18),
                read_u16(20),
                read_u16(22),
                read_u16(24),
                read_u16(26),
                read_u16(28),
                read_u16(30),
            )
        } else {
            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
        };

    Some(TT_MaxProfile {
        version: ver as c_long,
        numGlyphs: num_glyphs,
        maxPoints: max_points,
        maxContours: max_contours,
        maxCompositePoints: max_comp_pts,
        maxCompositeContours: max_comp_contours,
        maxZones: max_zones,
        maxTwilightPoints: max_twilight,
        maxStorage: max_storage,
        maxFunctionDefs: max_func_defs,
        maxInstructionDefs: max_instr_defs,
        maxStackElements: max_stack,
        maxSizeOfInstructions: max_size_instr,
        maxComponentElements: max_comp_elem,
        maxComponentDepth: max_comp_depth,
    })
}

extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
}
const PROT_READ: c_int = 1;
const MAP_PRIVATE: c_int = 2;

/// Font bytes backing a face. Opening a file maps it read-only instead of copying it, and
/// `FT_New_Memory_Face` borrows the client buffer, which FreeType requires to stay alive until
/// `FT_Done_Face`: copying a 4 MB color emoji font on every open made `FT_New_Face` 24x slower
/// than FreeType. The bytes never move or change while the face is open.
pub enum FontData {
    Owned(Vec<u8>),
    Mapped { ptr: *mut c_void, len: usize },
    Borrowed { ptr: *const u8, len: usize },
}

impl FontData {
    /// Maps `path` read-only (MAP_PRIVATE), like FreeType's Unix stream implementation.
    fn map_file(path: &str) -> std::io::Result<FontData> {
        use std::os::unix::io::AsRawFd;
        let file = fs::File::open(path)?;
        let len = file.metadata()?.len() as usize;
        if len == 0 {
            return Ok(FontData::Owned(Vec::new()));
        }
        // SAFETY: valid fd and length; the mapping outlives the descriptor by POSIX semantics.
        let ptr = unsafe { mmap(ptr::null_mut(), len, PROT_READ, MAP_PRIVATE, file.as_raw_fd(), 0) };
        if ptr as isize == -1 {
            return fs::read(path).map(FontData::Owned);
        }
        Ok(FontData::Mapped { ptr, len })
    }
}

impl std::ops::Deref for FontData {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            FontData::Owned(v) => v,
            // SAFETY: the mapping / client buffer is valid for `len` bytes while `self` lives.
            FontData::Mapped { ptr, len } => unsafe { slice::from_raw_parts(*ptr as *const u8, *len) },
            FontData::Borrowed { ptr, len } => unsafe { slice::from_raw_parts(*ptr, *len) },
        }
    }
}

impl Drop for FontData {
    fn drop(&mut self) {
        if let FontData::Mapped { ptr, len } = *self {
            // SAFETY: `ptr`/`len` come from a successful mmap that is unmapped exactly once.
            unsafe {
                munmap(ptr, len);
            }
        }
    }
}

/// Slots of the per-face code point cache: ASCII and Latin-1 never collide.
const CMAP_CACHE_SIZE: usize = 256;
/// No code point has these high bits, so an unused slot never matches.
const EMPTY_CMAP_SLOT: u64 = u64::MAX;

/// Internal state holding font bytes, metrics, and rasterization properties.
pub struct FaceContext {
    /// Present for Type 1 and bare CFF faces.
    pub ps: Option<Box<PsFace>>,
    /// Client that supplies the glyphs of an incremental font.
    pub incremental: Option<FT_Incremental_InterfaceRec>,
    /// Glyph name lookup of FT_Get_Name_Index, built on first use.
    pub name_index: Option<std::collections::HashMap<String, c_uint>>,
    /// Owners of the face: 1 when opened, plus one per FT_Reference_Face. FT_Done_Face frees at zero.
    pub ref_count: AtomicUsize,
    /// Cached parse of `font_data` and the variation coordinates it was built with (`ctx_face`).
    /// Declared first so it is dropped before the bytes it borrows.
    pub parsed: Option<(HoneyFace<'static>, Vec<([u8; 4], f32)>)>,
    /// Raw TrueType glyph loader (FreeType-exact points and metrics), built on first use.
    /// `Some(None)` records that the face has no usable `glyf` data. Borrows `font_data`.
    pub tt: Option<Option<TtFace<'static>>>,
    /// FreeType's variation bookkeeping (normalized coordinates, instance flags) for `tt`.
    pub var_state: VarState,
    /// The variation state could not be reproduced exactly (e.g. `avar` version 2).
    pub var_exact: bool,
    /// `HVAR` of a CFF2 face (TrueType faces read it through `tt`), built on first use.
    pub hvar: Option<Option<ttglyf::Hvar<'static>>>,
    /// `COLR` / `CPAL` state (palettes and the v1 paint graph), see `colr.rs`.
    pub color: colr::ColorData,
    /// Sorted (code point, glyph) pairs for FT_Get_First_Char / FT_Get_Next_Char, built on first use.
    pub char_map: Option<Vec<(u32, u32)>>,
    /// Direct-mapped cache of `FT_Get_Char_Index` results, `code << 32 | glyph` indexed by the low
    /// bits of the code point (`EMPTY_CMAP_SLOT` when unused). Relaxed atomics keep lookups from
    /// several threads on a shared face as safe as the uncached search.
    pub cmap_cache: Box<[AtomicU64; CMAP_CACHE_SIZE]>,
    /// `hmtx` bytes and `numberOfHMetrics`, resolved once when the face is opened.
    pub hmtx: Option<(&'static [u8], u32)>,
    /// Usable `kern` subtables and the table's byte range inside `font_data`.
    pub kern: Option<(kern::KernTable, std::ops::Range<usize>)>,
    pub font_data: FontData,
    pub actual_face_index: u32,
    /// Vertical pixel size (ppem as a real number, FreeType 26.6 precision).
    /// Sizes created with FT_New_Size (owned by the face, freed by FT_Done_Face).
    pub extra_sizes: Vec<*mut FT_SizeRec>,
    /// Active design-space variation coordinates (`fvar` axis tag, value).
    pub var_coords: Vec<([u8; 4], f32)>,
    pub outline_points: Vec<FT_Vector>,
    pub outline_tags: Vec<c_char>,
    pub outline_contours: Vec<c_short>,
    pub charmap_obj: FT_CharMapRec,
    pub charmaps_array: Vec<*mut FT_CharMapRec>,
    pub size_obj: FT_SizeRec,
    pub transform_matrix: Option<FT_Matrix>,
    pub transform_delta: Option<FT_Vector>,
    pub sfnt_names: Vec<SfntNameRecord>,
    pub os2_table: Option<Box<TT_OS2>>,
    pub head_table: Option<Box<TT_Header>>,
    pub hhea_table: Option<Box<TT_HoriHeader>>,
    pub post_table: Option<Box<TT_Postscript>>,
    pub maxp_table: Option<Box<TT_MaxProfile>>,
    /// Memory stream over `font_data` exposed as `face->stream`: fontconfig's ftglue reads the
    /// GSUB/GPOS script lists (the `capability` property) straight from it.
    pub stream: FT_StreamRec,
    /// Cached FT_Get_Postscript_Name result (owned by the face, like FreeType).
    pub ps_name: Option<CString>,
}

/// Collects a ttf-parser outline into FreeType `FT_Outline` arrays (26.6, y-up).
struct OutlineAccumulator {
    points: Vec<FT_Vector>,
    tags: Vec<c_char>,
    contours: Vec<c_short>,
    /// Font units -> 26.6 multipliers.
    sx: f32,
    sy: f32,
    /// CFF/CFF2: store whole font units the way FreeType's CF2 engine does (scaled afterwards
    /// with `FT_MulFix`, see `ttglyf::cff_unhinted_units`).
    cff: bool,
    /// Current point in character space (CF2 drops zero-length `lineTo`s).
    cur: (f32, f32),
}

impl OutlineAccumulator {
    /// Accumulator writing into recycled buffers: glyph loads reuse the face's outline storage
    /// instead of allocating three vectors per glyph.
    fn with_buffers(
        mut points: Vec<FT_Vector>,
        mut tags: Vec<c_char>,
        mut contours: Vec<c_short>,
        scale_x: f32,
        scale_y: f32,
    ) -> Self {
        points.clear();
        tags.clear();
        contours.clear();
        Self { points, tags, contours, sx: scale_x * 64.0, sy: scale_y * 64.0, cff: false, cur: (f32::NAN, f32::NAN) }
    }

    #[inline]
    fn push(&mut self, x: f32, y: f32, tag: c_char) {
        let v = if self.cff {
            FT_Vector { x: ttglyf::cff_unhinted_units(x) as c_long, y: ttglyf::cff_unhinted_units(y) as c_long }
        } else {
            FT_Vector {
                x: honey_core::fastmath::round_f32_i64(x * self.sx) as c_long,
                y: honey_core::fastmath::round_f32_i64(y * self.sy) as c_long,
            }
        };
        self.points.push(v);
        self.tags.push(tag);
    }

    fn end_contour(&mut self) {
        let Some(last) = self.points.len().checked_sub(1) else {
            return;
        };
        let first = self.contours.last().map(|&c| c as usize + 1).unwrap_or(0);
        if last < first {
            return;
        }
        // ttf-parser repeats the start point to close a contour; FreeType closes implicitly.
        if last > first && self.tags[last] == 1 && self.points[last].x == self.points[first].x
            && self.points[last].y == self.points[first].y
        {
            self.points.pop();
            self.tags.pop();
        }
        self.contours.push((self.points.len() - 1) as c_short);
    }
}

impl OutlineBuilder for OutlineAccumulator {
    fn move_to(&mut self, x: f32, y: f32) {
        let first = self.contours.last().map(|&c| c as usize + 1).unwrap_or(0);
        if self.points.len() > first {
            self.end_contour();
        }
        self.push(x, y, 1);
        self.cur = (x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        // cf2_glyphpath_lineTo: zero-length lines in character space are ignored.
        if self.cff && self.cur == (x, y) {
            return;
        }
        self.push(x, y, 1);
        self.cur = (x, y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.push(x1, y1, 0);
        self.push(x, y, 1);
        self.cur = (x, y);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.push(x1, y1, 2);
        self.push(x2, y2, 2);
        self.push(x, y, 1);
        self.cur = (x, y);
    }

    fn close(&mut self) {
        let first = self.contours.last().map(|&c| c as usize + 1).unwrap_or(0);
        if self.points.len() > first {
            self.end_contour();
        }
    }
}

// =========================================================================
// Honey Custom Diagnostic & Telemetry API
// =========================================================================

#[no_mangle]
pub extern "C" fn honey_version() -> *const c_char {
    static VERSION: &[u8] = b"Honey Core 0.7.0 (Rust Quartz Parity Engine)\0";
    VERSION.as_ptr() as *const c_char
}

#[no_mangle]
pub extern "C" fn honey_blend_pixel_linear(bg_argb: u32, fg_argb: u32, alpha: u8) -> u32 {
    honey_core::blend_linear(bg_argb, fg_argb, alpha)
}

#[no_mangle]
pub extern "C" fn honey_dilate_mask(
    src: *const u8,
    dst: *mut u8,
    width: usize,
    height: usize,
    factor: f32,
) -> c_int {
    if src.is_null() || dst.is_null() || width == 0 || height == 0 {
        return -1;
    }
    let src_slice = unsafe { slice::from_raw_parts(src, width * height) };
    let dilated = honey_core::dilate_mask(src_slice, width, height, factor);
    unsafe {
        ptr::copy_nonoverlapping(dilated.as_ptr(), dst, width * height);
    }
    0
}

#[no_mangle]
pub extern "C" fn honey_compute_ink_energy(mask: *const u8, len: usize) -> u64 {
    if mask.is_null() || len == 0 {
        return 0;
    }
    let mask_slice = unsafe { slice::from_raw_parts(mask, len) };
    honey_core::compute_ink_energy(mask_slice)
}

// =========================================================================
// FreeType 2 C ABI Implementation
// =========================================================================

#[no_mangle]
pub extern "C" fn FT_Init_FreeType(alibrary: *mut *mut c_void) -> c_int {
    if alibrary.is_null() {
        return 1;
    }
    unsafe {
        *alibrary = DEFAULT_LIBRARY;
    }
    0
}

#[no_mangle]
pub extern "C" fn FT_Done_FreeType(library: *mut c_void) -> c_int {
    if !library.is_null() && library != DEFAULT_LIBRARY {
        drop(unsafe { Box::from_raw(library as *mut CustomLibrary) });
    }
    0
}

/// Library handle returned by FT_Init_FreeType: no state, memory from malloc.
const DEFAULT_LIBRARY: *mut c_void = 0xCAFE_BABE as *mut c_void;

/// `FT_MemoryRec`: allocator supplied by the client.
#[repr(C)]
pub struct FT_MemoryRec {
    pub user: *mut c_void,
    pub alloc: Option<unsafe extern "C" fn(memory: *mut FT_MemoryRec, size: c_long) -> *mut c_void>,
    pub free: Option<unsafe extern "C" fn(memory: *mut FT_MemoryRec, block: *mut c_void)>,
    pub realloc: Option<unsafe extern "C" fn(memory: *mut FT_MemoryRec, cur_size: c_long, new_size: c_long, block: *mut c_void) -> *mut c_void>,
}

/// Library created by FT_New_Library.
struct CustomLibrary {
    memory: *mut FT_MemoryRec,
}

unsafe fn library_memory(library: *mut c_void) -> Option<*mut FT_MemoryRec> {
    if library.is_null() || library == DEFAULT_LIBRARY {
        return None;
    }
    Some((*(library as *const CustomLibrary)).memory).filter(|m| !m.is_null())
}

/// Allocate a glyph object with the allocator of its library. Clients that bring their own
/// allocator release these records with it instead of calling FT_Done_Glyph (Ghostscript).
unsafe fn new_glyph_object<T>(library: *mut c_void, value: T) -> *mut FT_GlyphRec {
    let size = std::mem::size_of::<T>();
    let block = match library_memory(library).and_then(|m| (*m).alloc.map(|alloc| (m, alloc))) {
        Some((memory, alloc)) => alloc(memory, size as c_long),
        None => malloc(size),
    } as *mut T;
    if !block.is_null() {
        block.write(value);
    }
    block as *mut FT_GlyphRec
}

/// Release a record made by `new_glyph_object`. The records have no destructor.
unsafe fn free_glyph_object(glyph: *mut FT_GlyphRec) {
    match library_memory((*glyph).library).and_then(|m| (*m).free.map(|free| (m, free))) {
        Some((memory, release)) => release(memory, glyph as *mut c_void),
        None => free(glyph as *mut c_void),
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_New_Library(memory: *mut FT_MemoryRec, alibrary: *mut *mut c_void) -> c_int {
    if memory.is_null() || alibrary.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    *alibrary = Box::into_raw(Box::new(CustomLibrary { memory })) as *mut c_void;
    0
}

#[no_mangle]
pub extern "C" fn FT_Done_Library(library: *mut c_void) -> c_int {
    FT_Done_FreeType(library)
}

#[no_mangle]
pub extern "C" fn FT_Reference_Library(library: *mut c_void) -> c_int {
    let _ = library;
    0
}

#[no_mangle]
pub extern "C" fn FT_Add_Default_Modules(library: *mut c_void) {
    let _ = library;
}

#[no_mangle]
pub extern "C" fn FT_Set_Default_Properties(library: *mut c_void) {
    let _ = library;
}

#[no_mangle]
pub extern "C" fn FT_New_Memory_Face(
    library: *mut c_void,
    file_base: *const c_uchar,
    file_size: c_long,
    face_index: c_long,
    aface: *mut *mut FT_FaceRec,
) -> c_int {
    if file_base.is_null() || file_size <= 0 || aface.is_null() {
        return 1;
    }

    let font_bytes = FontData::Borrowed { ptr: file_base, len: file_size as usize };
    init_face_from_bytes(library, font_bytes, face_index, None, aface)
}

#[no_mangle]
pub extern "C" fn FT_New_Face(
    library: *mut c_void,
    filepathname: *const c_char,
    face_index: c_long,
    aface: *mut *mut FT_FaceRec,
) -> c_int {
    if filepathname.is_null() || aface.is_null() {
        return 1;
    }

    let c_str = unsafe { CStr::from_ptr(filepathname) };
    let path = match c_str.to_str() {
        Ok(s) => s,
        Err(_) => return 1,
    };

    let font_bytes = match FontData::map_file(path) {
        Ok(b) => b,
        Err(_) => return 2, // Cannot open resource
    };

    init_face_from_bytes(library, font_bytes, face_index, None, aface)
}

pub type FT_Stream_IoFunc = unsafe extern "C" fn(
    stream: *mut FT_StreamRec,
    offset: c_ulong,
    buffer: *mut c_uchar,
    count: c_ulong,
) -> c_ulong;

pub type FT_Stream_CloseFunc = unsafe extern "C" fn(
    stream: *mut FT_StreamRec,
);

#[repr(C)]
pub struct FT_StreamRec {
    pub base: *mut c_uchar,
    pub size: c_ulong,
    pub pos: c_ulong,
    pub descriptor: *mut c_void,
    pub pathname: *mut c_void,
    pub read: Option<FT_Stream_IoFunc>,
    pub close: Option<FT_Stream_CloseFunc>,
    pub memory: *mut c_void,
    pub cursor: *mut c_uchar,
    pub limit: *mut c_uchar,
}

#[repr(C)]
pub struct FT_Open_Args {
    pub flags: c_uint,
    pub memory_base: *const c_uchar,
    pub memory_size: c_long,
    pub pathname: *mut c_char,
    pub stream: *mut FT_StreamRec,
    pub driver: *mut c_void,
    pub num_params: c_int,
    pub params: *mut c_void,
}

pub const FT_OPEN_MEMORY: c_uint = 0x1;
pub const FT_OPEN_STREAM: c_uint = 0x2;
pub const FT_OPEN_PATHNAME: c_uint = 0x4;
pub const FT_OPEN_DRIVER: c_uint = 0x8;
pub const FT_OPEN_PARAMS: c_uint = 0x10;

unsafe fn read_stream_bytes(stream: *mut FT_StreamRec) -> Option<Vec<u8>> {
    if stream.is_null() {
        return None;
    }
    let size = (*stream).size as usize;
    if size == 0 || size > 500 * 1024 * 1024 {
        return None;
    }
    if !(*stream).base.is_null() {
        return Some(std::slice::from_raw_parts((*stream).base, size).to_vec());
    }
    if let Some(read_fn) = (*stream).read {
        let mut buf = vec![0u8; size];
        let read_bytes = read_fn(stream, 0, buf.as_mut_ptr(), (*stream).size);
        if read_bytes == 0 && size > 0 {
            return None;
        }
        buf.truncate(read_bytes as usize);
        return Some(buf);
    }
    None
}

/// `FT_Data`: bytes lent by the client.
#[repr(C)]
pub struct FT_Data {
    pub pointer: *const c_uchar,
    pub length: c_uint,
}

/// `FT_Incremental_MetricsRec`, in font units.
#[repr(C)]
pub struct FT_Incremental_MetricsRec {
    pub bearing_x: c_long,
    pub bearing_y: c_long,
    pub advance: c_long,
    pub advance_v: c_long,
}

#[repr(C)]
pub struct FT_Incremental_FuncsRec {
    pub get_glyph_data: Option<unsafe extern "C" fn(object: *mut c_void, glyph_index: c_uint, adata: *mut FT_Data) -> c_int>,
    pub free_glyph_data: Option<unsafe extern "C" fn(object: *mut c_void, data: *mut FT_Data)>,
    pub get_glyph_metrics: Option<
        unsafe extern "C" fn(object: *mut c_void, glyph_index: c_uint, vertical: c_uchar, ametrics: *mut FT_Incremental_MetricsRec) -> c_int,
    >,
}

/// Client interface of an incremental font: glyphs are supplied one by one (Ghostscript).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FT_Incremental_InterfaceRec {
    pub funcs: *const FT_Incremental_FuncsRec,
    pub object: *mut c_void,
}

#[repr(C)]
pub struct FT_Parameter {
    pub tag: c_ulong,
    pub data: *mut c_void,
}

const FT_PARAM_TAG_INCREMENTAL: c_ulong = 0x696E_6372; // 'incr'

unsafe fn incremental_interface(args: &FT_Open_Args) -> Option<FT_Incremental_InterfaceRec> {
    if args.flags & FT_OPEN_PARAMS == 0 || args.params.is_null() || args.num_params <= 0 {
        return None;
    }
    slice::from_raw_parts(args.params as *const FT_Parameter, args.num_params as usize)
        .iter()
        .find(|p| p.tag == FT_PARAM_TAG_INCREMENTAL && !p.data.is_null())
        .map(|p| *(p.data as *const FT_Incremental_InterfaceRec))
        .filter(|i| !i.funcs.is_null())
}

impl FT_Incremental_InterfaceRec {
    /// Copy of the client's description of a glyph: `glyf` data or a decrypted charstring.
    unsafe fn glyph_data(&self, glyph_index: c_uint) -> Option<Vec<u8>> {
        let mut data = FT_Data { pointer: ptr::null(), length: 0 };
        if ((*self.funcs).get_glyph_data?)(self.object, glyph_index, &mut data) != 0 {
            return None;
        }
        let bytes = if data.pointer.is_null() {
            Vec::new()
        } else {
            slice::from_raw_parts(data.pointer, data.length as usize).to_vec()
        };
        if let Some(release) = (*self.funcs).free_glyph_data {
            release(self.object, &mut data);
        }
        Some(bytes)
    }

    /// Advance width after the client's override, in font units.
    unsafe fn advance(&self, glyph_index: c_uint, advance: c_long) -> c_long {
        let mut metrics = FT_Incremental_MetricsRec { bearing_x: 0, bearing_y: 0, advance, advance_v: 0 };
        match (*self.funcs).get_glyph_metrics {
            Some(get) if get(self.object, glyph_index, 0, &mut metrics) == 0 => metrics.advance,
            _ => advance,
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Open_Face(
    library: *mut c_void,
    args: *const FT_Open_Args,
    face_index: c_long,
    aface: *mut *mut FT_FaceRec,
) -> c_int {
    if args.is_null() || aface.is_null() {
        return 1;
    }
    let incremental = incremental_interface(&*args);
    if ((*args).flags & FT_OPEN_MEMORY) != 0 && !(*args).memory_base.is_null() && (*args).memory_size > 0 {
        let bytes = FontData::Borrowed { ptr: (*args).memory_base, len: (*args).memory_size as usize };
        return init_face_from_bytes(library, bytes, face_index, incremental, aface);
    }
    if ((*args).flags & FT_OPEN_PATHNAME) != 0 && !(*args).pathname.is_null() {
        return FT_New_Face(library, (*args).pathname, face_index, aface);
    }
    if ((*args).flags & FT_OPEN_STREAM) != 0 && !(*args).stream.is_null() {
        if let Some(bytes) = read_stream_bytes((*args).stream) {
            return init_face_from_bytes(library, FontData::Owned(bytes), face_index, incremental, aface);
        }
    }
    1
}

#[no_mangle]
pub unsafe extern "C" fn FT_Attach_File(_face: *mut FT_FaceRec, _filepathname: *const c_char) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Attach_Stream(_face: *mut FT_FaceRec, _parameters: *mut FT_Open_Args) -> c_int {
    0
}

/// State of a face opened from a Type 1 or bare CFF file. `font_data` holds the converted font.
pub struct PsFace {
    font: PsFont,
    /// The file as given by the client, exposed as `face->stream`.
    original: FontData,
    /// Adobe charmap of the built-in encoding.
    charmap: FT_CharMapRec,
    /// version, Notice, FullName, FamilyName, Weight.
    strings: [CString; 5],
}

fn init_face_from_bytes(
    library: *mut c_void,
    font_bytes: FontData,
    face_index: c_long,
    incremental: Option<FT_Incremental_InterfaceRec>,
    aface: *mut *mut FT_FaceRec,
) -> c_int {
    // Type 1 and bare CFF files are converted to OpenType; everything below sees an sfnt font.
    let (font_bytes, ps) = match postscript::convert(&font_bytes, incremental.is_some()) {
        Some(mut font) => (FontData::Owned(std::mem::take(&mut font.sfnt)), Some((font, font_bytes))),
        None => (font_bytes, None),
    };
    let ps = ps.map(|(font, original)| {
        let i = &font.info;
        let strings = [&i.version, &i.notice, &i.full_name, &i.family_name, &i.weight]
            .map(|s| CString::new(s.as_str()).unwrap_or_default());
        // T1_Open_Face: platform 7 (Adobe), encoding 0 standard, 2 custom, 3 Latin 1.
        let (encoding, encoding_id) = match font.encoding {
            Some(PsEncoding::Standard(_)) => (0x4144_4F42, 0), // 'ADOB'
            Some(PsEncoding::Custom(_)) => (0x4144_4243, 2),   // 'ADBC'
            _ => (0x6C61_7431, 3),                             // 'lat1'
        };
        let charmap = FT_CharMapRec { face: ptr::null_mut(), encoding, platform_id: 7, encoding_id };
        Box::new(PsFace { font, original, charmap, strings })
    });
    let total_faces = honey_core::count_faces(&font_bytes) as c_long;

    if face_index < 0 {
        // FreeType specification: if face_index < 0, only return the number of faces
        let face = Box::new(FT_FaceRec {
            num_faces: total_faces,
            face_index: -1,
            face_flags: FT_FACE_FLAG_SCALABLE | FT_FACE_FLAG_HORIZONTAL,
            style_flags: 0,
            num_glyphs: 0,
            family_name: ptr::null_mut(),
            style_name: ptr::null_mut(),
            num_fixed_sizes: 0,
            available_sizes: ptr::null_mut(),
            num_charmaps: 0,
            charmaps: ptr::null_mut(),
            generic: [0; 2],
            bbox: FT_BBox::default(),
            units_per_EM: 1000,
            ascender: 800,
            descender: -200,
            height: 1000,
            max_advance_width: 1000,
            max_advance_height: 1000,
            underline_position: -100,
            underline_thickness: 50,
            glyph: ptr::null_mut(),
            size: ptr::null_mut(),
            charmap: ptr::null_mut(),
            driver: ptr::null_mut(),
            memory: ptr::null_mut(),
            stream: ptr::null_mut(),
            sizes_list: [0; 2],
            autohint: [0; 2],
            extensions: ptr::null_mut(),
            internal: ptr::null_mut(),
        });

        unsafe {
            *aface = Box::into_raw(face);
        }
        return 0; // FT_Err_Ok
    }

    let actual_index = (face_index.max(0) & 0xFFFF) as u32;
    let instance_index = ((face_index.max(0) >> 16) & 0x7FFF) as usize;
    let mut instance_coords: Vec<([u8; 4], f32)> = Vec::new();
    let named_instance_count: c_long;
    // SAFETY: the bytes live in a mapping, a heap buffer or client memory that neither moves nor
    // changes while `font_bytes` exists. The context owns both and drops the parsed face first.
    let data: &'static [u8] = unsafe { slice::from_raw_parts(font_bytes.as_ptr(), font_bytes.len()) };
    // Parsed once: the same face fills the public record below and then serves every query.
    let Ok(mut parsed) = HoneyFace::from_slice(data, actual_index) else {
        return 3; // Unknown file format
    };
    let (num_glyphs, units_per_em, ascender, descender, family_name, style_name, is_mono, is_var, sfnt_names, os2_table, head_table, hhea_table, post_table, maxp_table) = {
        let f = &parsed;
        let instances = f.named_instances();
        named_instance_count = instances.len() as c_long;
        let mut instance_style = None;
        if instance_index > 0 {
            // FreeType semantics: face_index bits 16-30 select named instance N-1.
            let Some(inst) = instances.get(instance_index - 1) else {
                return 6; // FT_Err_Invalid_Argument
            };
            let axes = f.variation_axes();
            instance_coords = axes.iter().zip(inst.coords.iter()).map(|(a, &v)| (a.tag, v)).collect();
            instance_style = f.name_string(inst.subfamily_name_id);
        }
        let base_ptr = font_bytes.as_ptr() as usize;
        let mut names = Vec::new();
        for name in f.raw_face().names() {
            let n_ptr = name.name.as_ptr() as usize;
            if n_ptr >= base_ptr && n_ptr + name.name.len() <= base_ptr + font_bytes.len() {
                names.push(SfntNameRecord {
                    platform_id: name.platform_id as c_ushort,
                    encoding_id: name.encoding_id,
                    language_id: name.language_id,
                    name_id: name.name_id,
                    offset: n_ptr - base_ptr,
                    len: name.name.len(),
                });
            }
        }
        let fam = f.family_name().unwrap_or_else(|| "Honey Font".to_string());
        let is_it = f.is_italic();
        let is_bld = f.is_bold();
        let sty = instance_style.or_else(|| f.style_name()).unwrap_or_else(|| {
            if is_it && is_bld {
                "Bold Italic".to_string()
            } else if is_it {
                "Italic".to_string()
            } else if is_bld {
                "Bold".to_string()
            } else {
                "Regular".to_string()
            }
        });
        let os2 = f.table_data(*b"OS/2").and_then(parse_os2_table).map(Box::new);
        let head = f.table_data(*b"head").and_then(parse_head_table).map(Box::new);
        let hhea = f.table_data(*b"hhea").and_then(parse_hhea_table).map(Box::new);
        let post = f.table_data(*b"post").and_then(parse_post_table).map(Box::new);
        let maxp = f.table_data(*b"maxp").and_then(parse_maxp_table).map(Box::new);
        (
            f.number_of_glyphs() as c_long,
            f.units_per_em(),
            f.ascender(),
            f.descender(),
            fam,
            sty,
            f.is_monospaced(),
            f.is_variable(),
            names,
            os2,
            head,
            hhea,
            post,
            maxp,
        )
    };

    let units_per_em = ps.as_ref().map_or(units_per_em, |ps| ps.font.upem);
    let upem = units_per_em.max(1) as f32;
    let initial_scale_16 = ((16.0 / upem) * 65536.0) as c_long;

    let max_adv_w = hhea_table
        .as_ref()
        .map(|h| h.advance_Width_Max as c_short)
        .unwrap_or(units_per_em as c_short);

    let typo_asc = hhea_table
        .as_ref()
        .map(|h| h.Ascender)
        .unwrap_or(ascender);

    let typo_desc = hhea_table
        .as_ref()
        .map(|h| h.Descender)
        .unwrap_or(descender);

    let typo_gap = hhea_table.as_ref().map(|h| h.Line_Gap).unwrap_or(0);
    let face_h = typo_asc - typo_desc + typo_gap;

    let mut context = Box::new(FaceContext {
        ps,
        incremental,
        name_index: None,
        ref_count: AtomicUsize::new(1),
        parsed: None,
        tt: None,
        var_state: VarState::default(),
        var_exact: true,
        hvar: None,
        color: colr::ColorData::default(),
        kern: None,
        char_map: None,
        cmap_cache: Box::new([const { AtomicU64::new(EMPTY_CMAP_SLOT) }; CMAP_CACHE_SIZE]),
        hmtx: parsed
            .table_data(*b"hhea")
            .zip(parsed.table_data(*b"hmtx"))
            .map(|(hhea, hmtx)| (hmtx, ttglyf::hhea_num_hmetrics(hhea))),
        stream: FT_StreamRec {
            base: ptr::null_mut(),
            size: 0,
            pos: 0,
            descriptor: ptr::null_mut(),
            pathname: ptr::null_mut(),
            read: None,
            close: None,
            memory: ptr::null_mut(),
            cursor: ptr::null_mut(),
            limit: ptr::null_mut(),
        },
        ps_name: None,
        font_data: font_bytes,
        actual_face_index: actual_index,
        extra_sizes: Vec::new(),
        var_coords: instance_coords,
        outline_points: Vec::new(),
        outline_tags: Vec::new(),
        outline_contours: Vec::new(),
        charmap_obj: FT_CharMapRec {
            face: ptr::null_mut(),
            encoding: 0x756e_6963, // FT_ENCODING_UNICODE ('unic')
            platform_id: 3,        // Windows / Unicode
            encoding_id: 1,
        },
        charmaps_array: Vec::new(),
        size_obj: FT_SizeRec {
            face: ptr::null_mut(),
            generic: [0; 2],
            metrics: FT_Size_Metrics {
                x_ppem: 16,
                y_ppem: 16,
                x_scale: initial_scale_16,
                y_scale: initial_scale_16,
                ascender: (((typo_asc as f32 / upem) * 16.0 * 64.0) as c_long),
                descender: (((typo_desc as f32 / upem) * 16.0 * 64.0) as c_long),
                height: (((face_h as f32 / upem) * 16.0 * 64.0) as c_long),
                max_advance: (((max_adv_w as f32 / upem) * 16.0 * 64.0) as c_long),
            },
            internal: Box::into_raw(Box::new(SizeInternal { pixel_size: 16.0, pixel_size_x: 16.0 })) as *mut c_void,
        },
        transform_matrix: None,
        transform_delta: None,
        sfnt_names,
        os2_table,
        head_table,
        hhea_table,
        post_table,
        maxp_table,
    });

    let slot = Box::new(FT_GlyphSlotRec {
        library,
        face: ptr::null_mut(),
        next: ptr::null_mut(),
        glyph_index: 0,
        generic: [0; 2],
        metrics: FT_Glyph_Metrics::default(),
        linearHoriAdvance: 0,
        linearVertAdvance: 0,
        advance: FT_Vector::default(),
        format: FT_GLYPH_FORMAT_BITMAP,
        bitmap: FT_Bitmap {
            rows: 0,
            width: 0,
            pitch: 0,
            buffer: ptr::null_mut(),
            num_grays: 256,
            pixel_mode: FT_PIXEL_MODE_GRAY,
            palette_mode: 0,
            palette: ptr::null_mut(),
        },
        bitmap_left: 0,
        bitmap_top: 0,
        outline: FT_Outline {
            n_contours: 0,
            n_points: 0,
            points: ptr::null_mut(),
            tags: ptr::null_mut(),
            contours: ptr::null_mut(),
            flags: 0x01,
        },
        num_subglyphs: 0,
        subglyphs: ptr::null_mut(),
        control_data: ptr::null_mut(),
        control_len: 0,
        lsb_delta: 0,
        rsb_delta: 0,
        other: ptr::null_mut(),
        internal: ptr::null_mut(),
    });

    // The font bytes keep their address for the whole life of the face, so the color tables can
    // be referenced by address (FreeType's opaque paint pointers).
    {
        let f = &parsed;
        let color = colr::ColorData::load(f.table_data(*b"COLR"), f.table_data(*b"CPAL"), is_var);
        let base = context.font_data.as_ptr() as usize;
        let kern = f.table_data(*b"kern").and_then(|t| {
            let start = t.as_ptr() as usize - base;
            kern::KernTable::load(t).map(|k| (k, start..start + t.len()))
        });
        context.color = color;
        context.kern = kern;
    }

    let mut computed_face_flags: c_long = FT_FACE_FLAG_SCALABLE | FT_FACE_FLAG_HORIZONTAL | FT_FACE_FLAG_SFNT;
    if context.kern.is_some() {
        computed_face_flags |= FT_FACE_FLAG_KERNING;
    }
    if context.color.has_colr() {
        computed_face_flags |= FT_FACE_FLAG_COLOR;
    }
    // sfobjs.c / cffobjs.c: glyph names come from a `post` table other than version 3.0, or
    // from the charset of a non-CID CFF (version 1) font. Only TrueType faces have the
    // bytecode hinter flag.
    {
        let post_v3 = parsed.table_data(*b"post").and_then(|t| t.get(0..4)) == Some(&[0, 3, 0, 0][..]);
        let cff1_names = parsed.table_data(*b"CFF ").is_some_and(|c| !cff_is_cid(c));
        if num_glyphs > 0 && (!post_v3 || cff1_names) {
            computed_face_flags |= FT_FACE_FLAG_GLYPH_NAMES;
        }
        if parsed.table_data(*b"glyf").is_some() {
            computed_face_flags |= FT_FACE_FLAG_HINTER;
        }
    }
    let mut num_glyphs = num_glyphs;
    if let Some(ps) = &context.ps {
        computed_face_flags &= !(FT_FACE_FLAG_SFNT | FT_FACE_FLAG_GLYPH_NAMES);
        computed_face_flags |= FT_FACE_FLAG_HINTER;
        match &ps.font.cid_to_gid {
            // Glyphs of a bare CID-keyed CFF are addressed by CID.
            Some(map) => {
                computed_face_flags |= FT_FACE_FLAG_CID_KEYED;
                num_glyphs = map.len() as c_long;
            }
            None => computed_face_flags |= FT_FACE_FLAG_GLYPH_NAMES,
        }
    }
    if is_mono {
        computed_face_flags |= FT_FACE_FLAG_FIXED_WIDTH;
    }
    if is_var {
        computed_face_flags |= FT_FACE_FLAG_MULTIPLE_MASTERS;
    }

    // FreeType stores the number of named instances in bits 16-30 of style_flags.
    let mut computed_style_flags: c_long = (named_instance_count & 0x7FFF) << 16;
    // sfobjs.c: OS/2 fsSelection (bits 9 and 0 italic, bit 5 bold), or the head macStyle of old
    // Mac fonts without OS/2. Style names are not consulted (an "ExtraBold" face or a "Bold"
    // named instance keeps the flags of the default instance).
    {
        let sel = parsed.table_data(*b"OS/2").and_then(|t| t.get(62..64)).map(|b| u16::from_be_bytes([b[0], b[1]]));
        let (italic, bold) = match sel {
            Some(sel) => (sel & (512 | 1) != 0, sel & 32 != 0),
            None => {
                let mac = parsed.table_data(*b"head").and_then(|t| t.get(44..46)).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
                (mac & 2 != 0, mac & 1 != 0)
            }
        };
        if italic {
            computed_style_flags |= FT_STYLE_FLAG_ITALIC;
        }
        if bold {
            computed_style_flags |= FT_STYLE_FLAG_BOLD;
        }
        if parsed.table_data(*b"vhea").is_some() && parsed.table_data(*b"vmtx").is_some() {
            computed_face_flags |= FT_FACE_FLAG_VERTICAL;
        }
    }

    // Hand the parsed face to the context, with the coordinates of the named instance applied.
    for &(tag, value) in &context.var_coords {
        parsed.set_variation(tag, value);
    }
    context.parsed = Some((parsed, context.var_coords.clone()));

    let family = CString::new(family_name).unwrap_or_else(|_| CString::new("Font").unwrap()).into_raw();
    let style = CString::new(style_name).unwrap_or_else(|_| CString::new("Regular").unwrap()).into_raw();
    let slot_raw = Box::into_raw(slot);

    // A CID-keyed CFF has no charmap at all; other PostScript faces add their Adobe encoding.
    let unicode_charmap = &mut context.charmap_obj as *mut FT_CharMapRec;
    let is_cid = context.ps.as_ref().is_some_and(|ps| ps.font.cid_to_gid.is_some());
    if !is_cid {
        context.charmaps_array.push(unicode_charmap);
        if let Some(ps) = &mut context.ps {
            context.charmaps_array.push(&mut ps.charmap);
        }
    }

    let face = Box::new(FT_FaceRec {
        num_faces: total_faces,
        face_index,
        face_flags: computed_face_flags,
        style_flags: computed_style_flags,
        num_glyphs,
        family_name: family,
        style_name: style,
        num_fixed_sizes: 0,
        available_sizes: ptr::null_mut(),
        num_charmaps: context.charmaps_array.len() as c_int,
        charmaps: context.charmaps_array.as_mut_ptr(),
        generic: [0; 2],
        bbox: FT_BBox {
            xMin: context.head_table.as_ref().map(|h| h.xMin as c_long).unwrap_or(0),
            yMin: context.head_table.as_ref().map(|h| h.yMin as c_long).unwrap_or(typo_desc as c_long),
            xMax: context.head_table.as_ref().map(|h| h.xMax as c_long).unwrap_or(units_per_em as c_long),
            yMax: context.head_table.as_ref().map(|h| h.yMax as c_long).unwrap_or(typo_asc as c_long),
        },
        units_per_EM: units_per_em,
        ascender: typo_asc,
        descender: typo_desc,
        height: face_h,
        max_advance_width: max_adv_w,
        max_advance_height: face_h,
        underline_position: context.post_table.as_ref().map(|p| p.underlinePosition).unwrap_or(-100),
        underline_thickness: context.post_table.as_ref().map(|p| p.underlineThickness).unwrap_or(50),
        glyph: slot_raw,
        size: &mut context.size_obj as *mut FT_SizeRec,
        charmap: if is_cid { ptr::null_mut() } else { unicode_charmap },
        driver: ptr::null_mut(),
        memory: ptr::null_mut(),
        stream: ptr::null_mut(),
        sizes_list: [0; 2],
        autohint: [0; 2],
        extensions: ptr::null_mut(),
        internal: Box::into_raw(context),
    });

    let face_raw = Box::into_raw(face);
    unsafe {
        (*slot_raw).face = face_raw;
        let ctx = (*face_raw).internal;
        (*ctx).charmap_obj.face = face_raw;
        (*ctx).size_obj.face = face_raw;
        // font_data is never resized after this point, so the stream base stays valid.
        let file: &[u8] = match (*ctx).ps.as_mut() {
            Some(ps) => {
                ps.charmap.face = face_raw;
                &ps.original
            }
            None => &(*ctx).font_data,
        };
        (*ctx).stream.base = file.as_ptr() as *mut c_uchar;
        (*ctx).stream.size = file.len() as c_ulong;
        (*face_raw).stream = &mut (*ctx).stream as *mut FT_StreamRec as *mut c_void;
        if (*face_raw).face_flags & FT_FACE_FLAG_MULTIPLE_MASTERS != 0 {
            sync_var_state(ctx, None, ((*face_raw).face_index >> 16) > 0, false);
        }
        *aface = face_raw;
    }
    0
}

#[no_mangle]
pub extern "C" fn FT_Reference_Face(face: *mut FT_FaceRec) -> c_int {
    if face.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    if let Some(ctx) = unsafe { ((*face).internal as *const FaceContext).as_ref() } {
        ctx.ref_count.fetch_add(1, Ordering::Relaxed);
    }
    0
}

#[no_mangle]
pub extern "C" fn FT_Done_Face(face: *mut FT_FaceRec) -> c_int {
    if face.is_null() {
        return 1;
    }
    unsafe {
        if let Some(ctx) = ((*face).internal as *const FaceContext).as_ref() {
            if ctx.ref_count.fetch_sub(1, Ordering::AcqRel) > 1 {
                return 0;
            }
        }
        let face_box = Box::from_raw(face);
        if !face_box.glyph.is_null() {
            slot_release_bitmap(&mut *face_box.glyph);
            let _ = Box::from_raw(face_box.glyph);
        }
        if !face_box.internal.is_null() {
            let ctx = Box::from_raw(face_box.internal as *mut FaceContext);
            for &size in &ctx.extra_sizes {
                free_size(size);
            }
            if !ctx.size_obj.internal.is_null() {
                let _ = Box::from_raw(ctx.size_obj.internal as *mut SizeInternal);
            }
        }
        if !face_box.family_name.is_null() {
            let _ = CString::from_raw(face_box.family_name);
        }
        if !face_box.style_name.is_null() {
            let _ = CString::from_raw(face_box.style_name);
        }
    }
    0
}

/// FreeType `FT_DivFix`: (a << 16) / b with rounding to nearest.
fn ft_div_fix(a: c_long, b: c_long) -> c_long {
    if b == 0 {
        return 0x7FFF_FFFF;
    }
    let (a, b) = (a as i64, b as i64);
    let q = ((a.abs() << 16) + b.abs() / 2) / b.abs();
    (if (a < 0) != (b < 0) { -q } else { q }) as c_long
}

/// FreeType `FT_MulFix`: (a * b) >> 16 with rounding to nearest.
fn ft_mul_fix(a: c_long, b: c_long) -> c_long {
    let p = a as i64 * b as i64;
    let r = (p.abs() + 0x8000) >> 16;
    (if p < 0 { -r } else { r }) as c_long
}

/// Apply a nominal size given in 26.6 pixels, mirroring `FT_Request_Size` +
/// `ft_recompute_scaled_metrics` (scales in 16.16, grid-fitted global metrics).
/// Honey state carried by every `FT_SizeRec` (through its `internal` pointer): the exact
/// fractional pixel sizes behind the 16.16 scales.
pub struct SizeInternal {
    pub pixel_size: f32,
    pub pixel_size_x: f32,
}

/// The face's active size (`face->size`, switched by FT_Activate_Size). Skia shares one FT_Face
/// between every text size of a typeface and activates its own FT_Size before each glyph.
unsafe fn active_size(face: *mut FT_FaceRec) -> *mut FT_SizeRec {
    let s = (*face).size;
    if s.is_null() {
        &mut (*(*face).internal).size_obj
    } else {
        s
    }
}

/// Font size assumed when none is known: the one the Quartz dilation is calibrated at.
const DEFAULT_PX_SIZE: f32 = 16.0;

/// Size that sets the dilation of `face`: its active font size in device pixels per em, enlarged
/// by `dilation_gain`. The dilation is proportional to it, up to the same maximum.
unsafe fn face_dilation_size(face: *mut FT_FaceRec) -> f32 {
    if (*face).internal.is_null() {
        return DEFAULT_PX_SIZE;
    }
    let y_scale = (*active_size(face)).metrics.y_scale;
    let px = ((*face).units_per_EM as f64 * y_scale as f64 / 65536.0 / 64.0) as f32;
    px * dilation_gain(light_text_active(), (*face).face_flags & FT_FACE_FLAG_FIXED_WIDTH != 0)
}

unsafe fn apply_size_26_6(face: *mut FT_FaceRec, width_26_6: c_long, height_26_6: c_long) -> c_int {
    if (*face).internal.is_null() || width_26_6 <= 0 || height_26_6 <= 0 {
        return 0x17; // FT_Err_Invalid_Pixel_Size
    }
    let upem = (*face).units_per_EM.max(1) as c_long;
    apply_scales(face, ft_div_fix(width_26_6, upem), ft_div_fix(height_26_6, upem), width_26_6, height_26_6)
}

/// Install 16.16 scales and the scaled size (26.6) they came from: ppem rounding and
/// GRID_FIT_METRICS exactly as FreeType's `ft_request_metrics` / `ft_recompute_scaled_metrics`.
unsafe fn apply_scales(
    face: *mut FT_FaceRec,
    x_scale: c_long,
    y_scale: c_long,
    scaled_w: c_long,
    scaled_h: c_long,
) -> c_int {
    let ctx = (*face).internal;
    if ctx.is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    let upem = (*face).units_per_EM.max(1) as f64;
    let size = active_size(face);
    // Rasterizer sizes follow the exact scales, not the rounded ppem.
    let internal = (*size).internal as *mut SizeInternal;
    if !internal.is_null() {
        (*internal).pixel_size_x = (upem * x_scale as f64 / 65536.0 / 64.0) as f32;
        (*internal).pixel_size = (upem * y_scale as f64 / 65536.0 / 64.0) as f32;
    }

    let m = &mut (*size).metrics;
    m.x_ppem = ((scaled_w + 32) >> 6) as c_ushort;
    m.y_ppem = ((scaled_h + 32) >> 6) as c_ushort;
    m.x_scale = x_scale;
    m.y_scale = y_scale;
    // GRID_FIT_METRICS (FreeType default): ceil ascender, floor descender, round the rest.
    m.ascender = (ft_mul_fix((*face).ascender as c_long, y_scale) + 63) & !63;
    m.descender = ft_mul_fix((*face).descender as c_long, y_scale) & !63;
    m.height = (ft_mul_fix((*face).height as c_long, y_scale) + 32) & !63;
    m.max_advance = (ft_mul_fix((*face).max_advance_width as c_long, x_scale) + 32) & !63;
    0
}

#[no_mangle]
pub extern "C" fn FT_Set_Pixel_Sizes(
    face: *mut FT_FaceRec,
    pixel_width: c_uint,
    pixel_height: c_uint,
) -> c_int {
    if face.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    let (w, h) = match (pixel_width, pixel_height) {
        (0, 0) => (1, 1),
        (0, h) => (h, h),
        (w, 0) => (w, w),
        (w, h) => (w, h),
    };
    unsafe { apply_size_26_6(face, (w as c_long) << 6, (h as c_long) << 6) }
}

#[no_mangle]
pub extern "C" fn FT_Set_Char_Size(
    face: *mut FT_FaceRec,
    char_width: c_long,
    char_height: c_long,
    horz_res: c_uint,
    vert_res: c_uint,
) -> c_int {
    if face.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    let (cw, ch) = match (char_width, char_height) {
        (0, 0) => (64, 64),
        (0, h) => (h, h),
        (w, 0) => (w, w),
        (w, h) => (w, h),
    };
    let (hr, vr) = match (horz_res, vert_res) {
        (0, 0) => (72, 72),
        (0, v) => (v, v),
        (h, 0) => (h, h),
        (h, v) => (h, v),
    };
    // FT_REQUEST_WIDTH / FT_REQUEST_HEIGHT: points -> 26.6 pixels with rounding.
    let w = (cw * hr as c_long + 36) / 72;
    let h = (ch * vr as c_long + 36) / 72;
    unsafe { apply_size_26_6(face, w.max(1), h.max(1)) }
}

/// Glyphs by character code when the active charmap is the built-in encoding of a PostScript face.
unsafe fn adobe_codes<'a>(face: *const FT_FaceRec) -> Option<&'a [u16; 256]> {
    let ps = (*(*face).internal).ps.as_ref()?;
    if !ptr::eq((*face).charmap, &ps.charmap) {
        return None;
    }
    match ps.font.encoding.as_ref()? {
        PsEncoding::Standard(codes) | PsEncoding::Custom(codes) => Some(&*(&**codes as *const [u16; 256])),
        PsEncoding::Latin1 => None,
    }
}

#[no_mangle]
pub extern "C" fn FT_Get_Char_Index(face: *mut FT_FaceRec, charcode: c_ulong) -> c_uint {
    if face.is_null() {
        return 0;
    }
    unsafe {
        let ctx = (*face).internal;
        if ctx.is_null() {
            return 0;
        }
        if let Some(codes) = adobe_codes(face) {
            return codes.get(charcode as usize).copied().unwrap_or(0) as c_uint;
        }
        let code = charcode as u32;
        let cached = &(&(*ctx).cmap_cache)[code as usize % CMAP_CACHE_SIZE];
        let entry = cached.load(Ordering::Relaxed);
        if (entry >> 32) as u32 == code && entry != EMPTY_CMAP_SLOT {
            return entry as u32;
        }
        if let Some(hf) = ctx_face(ctx) {
            if let Some(ch) = char::from_u32(code) {
                let gid = hf.glyph_index(ch).unwrap_or(0);
                cached.store((code as u64) << 32 | gid as u64, Ordering::Relaxed);
                return gid;
            }
        }
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_First_Char(face: *mut FT_FaceRec, agindex: *mut c_uint) -> c_ulong {
    if face.is_null() {
        if !agindex.is_null() {
            *agindex = 0;
        }
        return 0;
    }
    // FreeType checks U+0000 itself first; FT_Get_Next_Char only looks above its argument.
    let gid = FT_Get_Char_Index(face, 0);
    if gid != 0 && (gid as c_long) < (*face).num_glyphs {
        if !agindex.is_null() {
            *agindex = gid;
        }
        return 0;
    }
    FT_Get_Next_Char(face, 0, agindex)
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Next_Char(
    face: *mut FT_FaceRec,
    char_code: c_ulong,
    agindex: *mut c_uint,
) -> c_ulong {
    if face.is_null() {
        if !agindex.is_null() {
            *agindex = 0;
        }
        return 0;
    }
    let ctx = (*face).internal;
    if ctx.is_null() {
        if !agindex.is_null() {
            *agindex = 0;
        }
        return 0;
    }
    if let Some(codes) = adobe_codes(face) {
        let next = (char_code as usize).saturating_add(1);
        let found = codes.iter().enumerate().skip(next).find(|(_, &gid)| gid != 0);
        if !agindex.is_null() {
            *agindex = found.map_or(0, |(_, &gid)| gid as c_uint);
        }
        return found.map_or(0, |(code, _)| code as c_ulong);
    }
    if (*ctx).char_map.is_none() {
        // One pass over the cmap instead of probing every code point up to U+10FFFF on each call
        // (that made a full `fc-cache -f` 7x slower than with FreeType).
        // FreeType skips mappings to glyphs past `num_glyphs`.
        let num_glyphs = (*face).num_glyphs.max(0) as u32;
        let mut map = ctx_face(ctx).map(|hf| hf.char_map()).unwrap_or_default();
        map.retain(|&(_, gid)| gid < num_glyphs);
        (*ctx).char_map = Some(map);
    }
    if let Some(map) = &(*ctx).char_map {
        let start = (char_code as u32).saturating_add(1);
        let i = map.partition_point(|&(c, _)| c < start);
        if let Some(&(code, gid)) = map.get(i) {
            if !agindex.is_null() {
                *agindex = gid;
            }
            return code as c_ulong;
        }
    }
    if !agindex.is_null() {
        *agindex = 0;
    }
    0
}

pub const FT_LOAD_MONOCHROME: c_int = 1 << 12;
pub const FT_RENDER_MODE_NORMAL: c_uint = 0;
pub const FT_RENDER_MODE_LIGHT: c_uint = 1;
pub const FT_RENDER_MODE_MONO: c_uint = 2;
pub const FT_RENDER_MODE_LCD: c_uint = 3;
pub const FT_RENDER_MODE_LCD_V: c_uint = 4;
const FT_OUTLINE_EVEN_ODD_FILL: c_int = 0x2;
const FT_OUTLINE_REVERSE_FILL: c_int = 0x4;
const FT_OUTLINE_HIGH_PRECISION: c_int = 0x100;
/// FT_Outline.flags: a simple glyph declared overlapping contours (`OVERLAP_SIMPLE`).
const FT_OUTLINE_OVERLAP: c_int = 0x40;
const FT_ERR_INVALID_GLYPH_INDEX: c_int = 0x10;
const FT_ERR_INVALID_GLYPH_FORMAT: c_int = 0x0D;
const FT_ERR_INVALID_OUTLINE: c_int = 0x14;
const FT_ERR_INVALID_HANDLE: c_int = 0x23;
const FT_ERR_RASTER_OVERFLOW: c_int = 0x62;
const FT_ERR_OUT_OF_MEMORY: c_int = 0x40;
/// FT_Outline.flags: the outline owns (and FT_Outline_Done frees) its arrays.
const FT_OUTLINE_OWNER: c_int = 0x1;
const FT_ERR_ARRAY_TOO_LARGE: c_int = 0x0A;
const FT_ERR_UNIMPLEMENTED_FEATURE: c_int = 0x07;

/// Free the slot's bitmap buffer (always malloc'd by Honey or replaced by FT_Bitmap_Embolden).
unsafe fn slot_release_bitmap(s: &mut FT_GlyphSlotRec) {
    if !s.bitmap.buffer.is_null() {
        free(s.bitmap.buffer as *mut c_void);
    }
    s.bitmap.buffer = ptr::null_mut();
    s.bitmap.width = 0;
    s.bitmap.rows = 0;
    s.bitmap.pitch = 0;
}
/// Largest bitmap edge Honey will rasterize (matches FreeType's 32767 coordinate limit headroom).
const MAX_BITMAP_EDGE: c_long = 16384;

/// Internal glyph of a client glyph index, which is a CID for bare CID-keyed CFF fonts.
unsafe fn ps_glyph_index(ctx: *const FaceContext, index: c_uint) -> Option<c_uint> {
    match (*ctx).ps.as_ref().and_then(|ps| ps.font.cid_to_gid.as_ref()) {
        Some(map) => map.get(index as usize).filter(|&&gid| gid != 0xFFFF).map(|&gid| gid as c_uint),
        None => Some(index),
    }
}

/// Glyph of an incremental PostScript font. Accent components are requested by character code.
unsafe fn incremental_ps_glyph(client: &FT_Incremental_InterfaceRec, ps: &PsFace, index: c_uint) -> Option<PsGlyph> {
    let code = client.glyph_data(index)?;
    ps.font.program.glyph(&code, &mut |c| client.glyph_data(c as c_uint))
}

fn draw_ps_glyph(glyph: &PsGlyph, out: &mut impl OutlineBuilder) {
    let mut open = false;
    for op in &glyph.ops {
        match *op {
            PathOp::Move(x, y) => {
                if open {
                    out.close();
                }
                open = true;
                out.move_to(x as f32, y as f32);
            }
            PathOp::Line(x, y) => out.line_to(x as f32, y as f32),
            PathOp::Curve(x1, y1, x2, y2, x, y) => {
                out.curve_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32)
            }
        }
    }
    if open {
        out.close();
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Load_Glyph(
    face: *mut FT_FaceRec,
    glyph_index: c_uint,
    load_flags: c_int,
) -> c_int {
    if face.is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    let slot = (*face).glyph;
    let ctx = (*face).internal;
    if slot.is_null() || ctx.is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    let Some(hf) = ctx_face(ctx) else {
        return FT_ERR_INVALID_HANDLE;
    };
    let incremental = (*ctx).incremental;
    if glyph_index as c_long >= (*face).num_glyphs && incremental.is_none() {
        return FT_ERR_INVALID_GLYPH_INDEX;
    }
    let requested_index = glyph_index;
    let Some(glyph_index) = ps_glyph_index(ctx, glyph_index) else {
        return FT_ERR_INVALID_GLYPH_INDEX;
    };
    let supplied = match (&incremental, &(*ctx).ps) {
        (Some(client), Some(ps)) => match incremental_ps_glyph(client, ps, glyph_index) {
            Some(glyph) => Some(glyph),
            None => return FT_ERR_INVALID_GLYPH_INDEX,
        },
        _ => None,
    };

    let no_scale = (load_flags & FT_LOAD_NO_SCALE) != 0;
    let x_scale = (*active_size(face)).metrics.x_scale;
    let y_scale = (*active_size(face)).metrics.y_scale;
    // Font units -> pixels. x_scale/y_scale are 16.16 multipliers producing 26.6 values.
    let (px_per_unit_x, px_per_unit_y) = if no_scale {
        (1.0 / 64.0, 1.0 / 64.0)
    } else {
        (x_scale as f32 / 65536.0 / 64.0, y_scale as f32 / 65536.0 / 64.0)
    };

    // TrueType outlines come from the raw `glyf` loader so points, tags and the metrics derived
    // from them match FreeType exactly; CFF/CFF2 outlines go through ttf-parser.
    let scale = if no_scale { None } else { Some((x_scale as i64, y_scale as i64)) };
    let tt_glyph = match ctx_tt(ctx) {
        Some(tt) => match &incremental {
            Some(client) => {
                let source = |gid| client.glyph_data(gid);
                match tt.load_from(glyph_index, scale, &mut (*ctx).var_state, Some(&source)) {
                    Some(glyph) => Some(glyph),
                    None => return FT_ERR_INVALID_GLYPH_INDEX,
                }
            }
            None => tt.load(glyph_index, scale, &mut (*ctx).var_state),
        },
        None => None,
    };
    let has_cubics;
    let mut overlap = false;
    let is_cff = tt_glyph.is_none() && (hf.table_data(*b"CFF ").is_some() || hf.table_data(*b"CFF2").is_some());
    if let Some(g) = &tt_glyph {
        let pts = &mut (*ctx).outline_points;
        pts.clear();
        pts.extend(g.points.iter().map(|&(x, y)| FT_Vector { x: x as c_long, y: y as c_long }));
        let tags = &mut (*ctx).outline_tags;
        tags.clear();
        tags.extend(g.tags.iter().map(|&t| t as c_char));
        let cont = &mut (*ctx).outline_contours;
        cont.clear();
        cont.extend(g.contours.iter().map(|&c| c as c_short));
        has_cubics = false;
        overlap = g.overlap;
    } else {
        let mut accum = OutlineAccumulator::with_buffers(
            std::mem::take(&mut (*ctx).outline_points),
            std::mem::take(&mut (*ctx).outline_tags),
            std::mem::take(&mut (*ctx).outline_contours),
            px_per_unit_x,
            px_per_unit_y,
        );
        accum.cff = is_cff;
        let drawn = match &supplied {
            Some(glyph) => {
                draw_ps_glyph(glyph, &mut accum);
                true
            }
            None => hf.outline_glyph(glyph_index, &mut accum).is_some(),
        };
        has_cubics = drawn && accum.tags.contains(&2);
        accum.close();
        if is_cff && !no_scale {
            for p in &mut accum.points {
                p.x = ft_mul_fix(p.x, x_scale);
                p.y = ft_mul_fix(p.y, y_scale);
            }
        }
        (*ctx).outline_points = accum.points;
        (*ctx).outline_tags = accum.tags;
        (*ctx).outline_contours = accum.contours;
    }

    if !no_scale {
        let _ = LAST_LOADED_PX.try_with(|px| px.set(face_dilation_size(face)));
    }

    let s = &mut *slot;
    s.glyph_index = requested_index;
    s.format = FT_GLYPH_FORMAT_OUTLINE;
    s.outline.n_points = (*ctx).outline_points.len() as c_short;
    s.outline.n_contours = (*ctx).outline_contours.len() as c_short;
    s.outline.points = (*ctx).outline_points.as_mut_ptr();
    s.outline.tags = (*ctx).outline_tags.as_mut_ptr();
    s.outline.contours = (*ctx).outline_contours.as_mut_ptr();
    s.outline.flags = if has_cubics || is_cff { FT_OUTLINE_REVERSE_FILL } else { 0 }
        | if overlap { FT_OUTLINE_OVERLAP } else { 0 }
        | if tt_glyph.is_some() || is_cff {
            // ttgload.c: high precision below 24 ppem for scaled loads.
            if !no_scale && (*active_size(face)).metrics.y_ppem < 24 { FT_OUTLINE_HIGH_PRECISION } else { 0 }
        } else if (*active_size(face)).metrics.y_ppem < 36 {
            FT_OUTLINE_HIGH_PRECISION
        } else {
            0
        };
    slot_release_bitmap(s);
    s.bitmap_left = 0;
    s.bitmap_top = 0;
    s.lsb_delta = 0;
    s.rsb_delta = 0;

    // Advances: unhinted, fractional (Quartz rule 2), FreeType fixed-point arithmetic.
    // TrueType: `loader->linear` and pp2.x - pp1.x (gvar/HVAR adjusted) as in ttgload.c.
    let adv_units = match &tt_glyph {
        Some(g) => g.linear as c_long,
        None if supplied.is_some() => supplied.as_ref().map_or(0, |g| g.width.round() as c_long),
        None if is_cff => hmtx_advance_units(ctx, hf, glyph_index),
        None => hf.glyph_hor_advance(glyph_index).unwrap_or(0) as c_long,
    };
    // The client may replace the advance; the glyph's own phantom points then no longer apply.
    let (adv_units, tt_glyph) = match &incremental {
        Some(client) => {
            let advance = client.advance(glyph_index, adv_units);
            (advance, tt_glyph.filter(|_| advance == adv_units))
        }
        None => (adv_units, tt_glyph),
    };
    if no_scale {
        s.linearHoriAdvance = adv_units;
        s.advance = FT_Vector { x: tt_glyph.as_ref().map_or(adv_units, |g| g.hori_advance as c_long), y: 0 };
    } else {
        s.linearHoriAdvance = if load_flags & FT_LOAD_LINEAR_DESIGN != 0 {
            adv_units
        } else {
            ttglyf::mul_div(adv_units as i64, x_scale as i64, 64) as c_long
        };
        s.advance = FT_Vector {
            x: tt_glyph.as_ref().map_or_else(|| ft_mul_fix(adv_units, x_scale), |g| g.hori_advance as c_long),
            y: 0,
        };
    }
    let face_height = if no_scale {
        (*face).height as c_long
    } else {
        ft_mul_fix((*face).height as c_long, y_scale)
    };
    let type1 = (*ctx).ps.as_ref().is_some_and(|ps| ps.font.type1);
    s.linearVertAdvance = if type1 && load_flags & FT_LOAD_VERTICAL_LAYOUT == 0 {
        0 // t1gload.c: Type 1 fonts have no vertical metrics.
    } else if load_flags & FT_LOAD_LINEAR_DESIGN != 0 {
        (*face).height as c_long
    } else {
        face_height << 10
    };

    // FT_Set_Transform applies to every subsequently loaded outline and its advance.
    if let Some(m) = (*ctx).transform_matrix {
        let mut matrix = m;
        FT_Outline_Transform(&mut s.outline, &mut matrix);
        let adv = s.advance;
        s.advance.x = ft_mul_fix(adv.x, m.xx) + ft_mul_fix(adv.y, m.xy);
        s.advance.y = ft_mul_fix(adv.x, m.yx) + ft_mul_fix(adv.y, m.yy);
    }
    if let Some(d) = (*ctx).transform_delta {
        FT_Outline_Translate(&mut s.outline, d.x, d.y);
    }

    // Glyph metrics from the (transformed) control box. FreeType grid-fits them
    // (`ft_glyphslot_grid_fit_metrics`) unless FT_LOAD_NO_HINTING (implied by NO_SCALE).
    let unhinted = load_flags & (FT_LOAD_NO_HINTING | FT_LOAD_NO_SCALE) != 0;
    let mut cbox = FT_BBox::default();
    FT_Outline_Get_CBox(&mut s.outline, &mut cbox);
    let (x0, y0, x1, y1) = if s.outline.n_points == 0 {
        (0, 0, 0, 0)
    } else if unhinted {
        (cbox.xMin, cbox.yMin, cbox.xMax, cbox.yMax)
    } else {
        (cbox.xMin & !63, cbox.yMin & !63, (cbox.xMax + 63) & !63, (cbox.yMax + 63) & !63)
    };
    s.metrics.width = x1 - x0;
    s.metrics.height = y1 - y0;
    s.metrics.horiBearingX = x0;
    s.metrics.horiBearingY = y1;
    s.metrics.horiAdvance = s.advance.x;
    s.metrics.vertBearingX = x0 - s.advance.x / 2;
    s.metrics.vertBearingY = (face_height - s.metrics.height) / 2;
    s.metrics.vertAdvance = face_height;

    if (load_flags & FT_LOAD_RENDER) != 0 {
        let target = ((load_flags >> 16) & 15) as c_uint;
        let mode = if (load_flags & FT_LOAD_MONOCHROME) != 0 { FT_RENDER_MODE_MONO } else { target };
        return FT_Render_Glyph(slot, mode);
    }
    0
}

#[no_mangle]
pub extern "C" fn FT_Load_Char(face: *mut FT_FaceRec, char_code: c_ulong, load_flags: c_int) -> c_int {
    let gid = FT_Get_Char_Index(face, char_code);
    unsafe { FT_Load_Glyph(face, gid, load_flags) }
}

// -------------------------------------------------------------------------
// Outline geometry core shared by every raster entry point
// -------------------------------------------------------------------------

/// One drawing operation produced by FreeType outline decomposition (26.6, y-up).
#[derive(Clone, Copy)]
enum OutlineOp {
    Move(FT_Vector),
    Line(FT_Vector),
    Conic(FT_Vector, FT_Vector),
    Cubic(FT_Vector, FT_Vector, FT_Vector),
}

/// Walk an `FT_Outline` with exact `FT_Outline_Decompose` semantics: implied on-curve midpoints
/// between consecutive conic controls, contours starting on an off-curve point, and an explicit
/// closing segment for every contour. `emit` may abort the walk by returning non-zero.
unsafe fn walk_outline<F: FnMut(OutlineOp) -> c_int>(outline: &FT_Outline, mut emit: F) -> c_int {
    let n_points = outline.n_points.max(0) as usize;
    let n_contours = outline.n_contours.max(0) as usize;
    if n_points == 0 || n_contours == 0 {
        return 0;
    }
    if outline.points.is_null() || outline.tags.is_null() || outline.contours.is_null() {
        return FT_ERR_INVALID_OUTLINE;
    }
    let pts = slice::from_raw_parts(outline.points, n_points);
    let tags = slice::from_raw_parts(outline.tags, n_points);
    let ends = slice::from_raw_parts(outline.contours, n_contours);
    let tag = |i: usize| match (tags[i] as u8) & 3 {
        1 => 1u8, // on
        0 => 0u8, // conic
        _ => 2u8, // cubic
    };
    let mid = |a: FT_Vector, b: FT_Vector| FT_Vector { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };

    macro_rules! emit {
        ($op:expr) => {{
            let e = emit($op);
            if e != 0 {
                return e;
            }
        }};
    }

    let mut first = 0usize;
    for &end in ends {
        let last = end as isize;
        if last < first as isize || last as usize >= n_points {
            return FT_ERR_INVALID_OUTLINE;
        }
        let mut limit = last as usize;
        let mut v_start = pts[first];
        let mut i = first + 1;
        match tag(first) {
            1 => {}
            0 => {
                // Contour starts on a conic control point.
                if tag(limit) == 1 {
                    v_start = pts[limit];
                    limit -= 1;
                } else {
                    v_start = mid(v_start, pts[limit]);
                }
                i = first;
            }
            _ => return FT_ERR_INVALID_OUTLINE,
        }
        emit!(OutlineOp::Move(v_start));

        let mut closed = false;
        while i <= limit && !closed {
            match tag(i) {
                1 => {
                    emit!(OutlineOp::Line(pts[i]));
                    i += 1;
                }
                0 => {
                    let mut ctrl = pts[i];
                    i += 1;
                    loop {
                        if i > limit {
                            emit!(OutlineOp::Conic(ctrl, v_start));
                            closed = true;
                            break;
                        }
                        let v = pts[i];
                        match tag(i) {
                            1 => {
                                emit!(OutlineOp::Conic(ctrl, v));
                                i += 1;
                                break;
                            }
                            0 => {
                                emit!(OutlineOp::Conic(ctrl, mid(ctrl, v)));
                                ctrl = v;
                                i += 1;
                            }
                            _ => return FT_ERR_INVALID_OUTLINE,
                        }
                    }
                }
                _ => {
                    if i + 1 > limit || tag(i + 1) != 2 {
                        return FT_ERR_INVALID_OUTLINE;
                    }
                    let (c1, c2) = (pts[i], pts[i + 1]);
                    i += 2;
                    if i <= limit {
                        emit!(OutlineOp::Cubic(c1, c2, pts[i]));
                        i += 1;
                    } else {
                        emit!(OutlineOp::Cubic(c1, c2, v_start));
                        closed = true;
                    }
                }
            }
        }
        if !closed {
            emit!(OutlineOp::Line(v_start));
        }
        first = last as usize + 1;
    }
    0
}

/// Integer pixel box (left, top, width, height) enclosing an outline's control box.
unsafe fn outline_pixel_box(outline: &FT_Outline, units: c_long) -> Result<(c_long, c_long, usize, usize), c_int> {
    if outline.n_points <= 0 {
        return Ok((0, 0, 0, 0));
    }
    let mut cbox = FT_BBox::default();
    FT_Outline_Get_CBox(outline as *const FT_Outline as *mut FT_Outline, &mut cbox);
    // `units` is a power of two (64 or DILATED_UNITS_PER_PX): the shift is a floor division.
    let shift = units.trailing_zeros();
    let left = cbox.xMin >> shift;
    let bottom = cbox.yMin >> shift;
    let right = (cbox.xMax + units - 1) >> shift;
    let top = (cbox.yMax + units - 1) >> shift;
    let (w, h) = (right - left, top - bottom);
    if w > MAX_BITMAP_EDGE || h > MAX_BITMAP_EDGE {
        return Err(FT_ERR_RASTER_OVERFLOW);
    }
    Ok((left, top, w.max(0) as usize, h.max(0) as usize))
}

/// Rasterize an outline into a top-down `width x height` coverage mask whose top-left pixel
/// corner sits at integer pixel coordinates (`left`, `top`) in outline space (y-up).
unsafe fn rasterize_outline(
    outline: &FT_Outline,
    left: c_long,
    top: c_long,
    width: usize,
    height: usize,
    units: c_long,
) -> Result<Vec<u8>, c_int> {
    let mut mask = vec![0u8; width * height];
    rasterize_outline_into(outline, left, top, width, height, units, &mut mask, width)?;
    Ok(mask)
}

/// Bi-level coverage (0 or 255) of an outline in 26.6 units, with the rules of FreeType's
/// monochrome rasterizer: a pixel is set when its center is inside, and a stroke that passes
/// between two centers still sets one pixel (drop-out control), so thin accents never vanish.
unsafe fn mono_mask(outline: &FT_Outline, left: c_long, top: c_long, width: usize, height: usize) -> Result<Vec<u8>, c_int> {
    type Pt = (f64, f64);
    let px = |v: FT_Vector| -> Pt { (v.x as f64 / 64.0 - left as f64, top as f64 - v.y as f64 / 64.0) };
    let mut segments: Vec<(Pt, Pt)> = Vec::new();
    let mut last = (0.0, 0.0);
    let error = walk_outline(outline, |op| {
        let start = last;
        // Curves become chords about a quarter pixel long.
        let mut curve = |end: Pt, control_length: f64, at: &dyn Fn(f64) -> Pt| {
            let steps = (control_length * 4.0).ceil().clamp(4.0, 256.0) as usize;
            let mut from = last;
            for i in 1..=steps {
                let to = if i == steps { end } else { at(i as f64 / steps as f64) };
                segments.push((from, to));
                from = to;
            }
            last = end;
        };
        let dist = |a: Pt, b: Pt| (a.0 - b.0).abs() + (a.1 - b.1).abs();
        match op {
            OutlineOp::Move(v) => last = px(v),
            OutlineOp::Line(v) => {
                segments.push((last, px(v)));
                last = px(v);
            }
            OutlineOp::Conic(c, v) => {
                let (c, v) = (px(c), px(v));
                curve(v, dist(start, c) + dist(c, v), &|t| {
                    let u = 1.0 - t;
                    let f = |a: f64, b: f64, c: f64| u * u * a + 2.0 * u * t * b + t * t * c;
                    (f(start.0, c.0, v.0), f(start.1, c.1, v.1))
                });
            }
            OutlineOp::Cubic(c1, c2, v) => {
                let (c1, c2, v) = (px(c1), px(c2), px(v));
                curve(v, dist(start, c1) + dist(c1, c2) + dist(c2, v), &|t| {
                    let u = 1.0 - t;
                    let f = |a: f64, b: f64, c: f64, d: f64| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                    (f(start.0, c1.0, c2.0, v.0), f(start.1, c1.1, c2.1, v.1))
                });
            }
        }
        0
    });
    if error != 0 {
        return Err(error);
    }

    let even_odd = outline.flags & FT_OUTLINE_EVEN_ODD_FILL != 0;
    let mut mask = vec![0u8; width * height];
    // Rows first; columns then only recover strokes thinner than a pixel vertically.
    for columns in [false, true] {
        let (lines, length) = if columns { (width, height) } else { (height, width) };
        let mut crossings: Vec<Vec<(f64, i32)>> = vec![Vec::new(); lines];
        for &(a, b) in &segments {
            let ((a0, a1), (b0, b1)) = if columns { (a, b) } else { ((a.1, a.0), (b.1, b.0)) };
            let (low, high) = (a0.min(b0), a0.max(b0));
            let first = (low - 0.5).ceil().max(0.0) as usize;
            for (line, list) in crossings.iter_mut().enumerate().skip(first) {
                let center = line as f64 + 0.5;
                if center >= high {
                    break;
                }
                list.push((a1 + (center - a0) * (b1 - a1) / (b0 - a0), if b0 > a0 { 1 } else { -1 }));
            }
        }
        for (line, list) in crossings.iter_mut().enumerate() {
            list.sort_by(|a, b| a.0.total_cmp(&b.0));
            let index = |i: usize| if columns { i * width + line } else { line * width + i };
            let (mut winding, mut start) = (0, 0.0);
            for &(x, direction) in list.iter() {
                let before = winding;
                winding += if even_odd { 1 - 2 * winding } else { direction };
                if before == 0 {
                    start = x;
                }
                if winding != 0 || before == 0 {
                    continue;
                }
                // Pixels whose centers lie in [start, x].
                let (first, end) = ((start - 0.5).ceil() as i64, (x - 0.5).floor() as i64);
                if first <= end {
                    if !columns {
                        for i in first.max(0)..=end.min(length as i64 - 1) {
                            mask[index(i as usize)] = 255;
                        }
                    }
                } else {
                    // Drop-out: the span lies between the centers of pixels `end` and `first`.
                    let inside = |i: i64| (0..length as i64).contains(&i);
                    if !(inside(end) && mask[index(end as usize)] != 0 || inside(first) && mask[index(first as usize)] != 0) {
                        let nearest = (((start + x) / 2.0).floor() as i64).clamp(0, length as i64 - 1);
                        mask[index(nearest as usize)] = 255;
                    }
                }
            }
        }
    }
    Ok(mask)
}

thread_local! {
    /// Per-thread accumulation buffer reused by every render, so the glyph cache hot path does
    /// not allocate beyond the client-owned bitmap.
    static RENDER_SCRATCH: std::cell::Cell<Vec<f32>> = const { std::cell::Cell::new(Vec::new()) };
    /// Per-thread buffer for the Quartz-dilated copy of the outline points.
    static DILATE_SCRATCH: std::cell::Cell<Vec<FT_Vector>> = const { std::cell::Cell::new(Vec::new()) };
    /// Font size of the last scaled glyph loaded by this thread. FT_Outline_Get_Bitmap receives no
    /// face; its clients (Skia, Gecko) call it on the slot outline right after FT_Load_Glyph.
    static LAST_LOADED_PX: std::cell::Cell<f32> = const { std::cell::Cell::new(DEFAULT_PX_SIZE) };
}

/// `rasterize_outline` writing straight into `dst` (rows `pitch` bytes apart, pre-zeroed).
#[allow(clippy::too_many_arguments)]
unsafe fn rasterize_outline_into(
    outline: &FT_Outline,
    left: c_long,
    top: c_long,
    width: usize,
    height: usize,
    units: c_long,
    dst: &mut [u8],
    pitch: usize,
) -> Result<(), c_int> {
    // The buffer is taken out of the thread-local and put back afterwards: a reentrant call
    // (or one during thread teardown) simply starts from an empty buffer.
    let cells = RENDER_SCRATCH.try_with(|sc| sc.take()).unwrap_or_default();
    let mut raster = PathRasterizer::new(width, height, cells);
    let (lf, tf) = (left as f32, top as f32);
    // Exact: `units` is a power of two.
    let inv = 1.0 / units as f64;
    let map = |v: FT_Vector| Point::new((v.x as f64 * inv) as f32 - lf, tf - (v.y as f64 * inv) as f32);
    let err = walk_outline(outline, |op| {
        match op {
            OutlineOp::Move(p) => raster.move_to(map(p)),
            OutlineOp::Line(p) => raster.line_to(map(p)),
            OutlineOp::Conic(c, p) => raster.quad_to(map(c), map(p)),
            OutlineOp::Cubic(c1, c2, p) => raster.cubic_to(map(c1), map(c2), map(p)),
        }
        0
    });
    if err == 0 {
        raster.write_mask(dst, pitch);
    }
    let _ = RENDER_SCRATCH.try_with(|sc| sc.set(raster.into_cells()));
    if err != 0 {
        return Err(err);
    }
    Ok(())
}

/// Output layout requested by the client for a rendered glyph.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BitmapLayout {
    Gray,
    Mono,
    /// FT_RENDER_MODE_LCD: three horizontal samples per pixel.
    Lcd,
    /// FT_RENDER_MODE_LCD_V: three vertical samples per pixel.
    LcdV,
}

impl BitmapLayout {
    fn from_render_mode(mode: c_uint) -> Self {
        match mode {
            FT_RENDER_MODE_MONO => Self::Mono,
            FT_RENDER_MODE_LCD => Self::Lcd,
            FT_RENDER_MODE_LCD_V => Self::LcdV,
            _ => Self::Gray,
        }
    }

    /// (bitmap.width, bitmap.rows, bitmap.pitch, pixel_mode, num_grays) for a w x h glyph box.
    fn geometry(self, w: usize, h: usize) -> (usize, usize, usize, c_uchar, c_ushort) {
        match self {
            Self::Gray => (w, h, (w + 3) & !3, FT_PIXEL_MODE_GRAY, 256),
            Self::Mono => (w, h, ((w + 15) >> 4) << 1, FT_PIXEL_MODE_MONO, 2),
            Self::Lcd => (w * 3, h, (w * 3 + 3) & !3, FT_PIXEL_MODE_LCD, 256),
            Self::LcdV => (w, h * 3, (w + 3) & !3, FT_PIXEL_MODE_LCD_V, 256),
        }
    }
}

/// Encode a w x h coverage mask into `dst` (pre-zeroed, `pitch * rows` bytes) for `layout`.
///
/// LCD layouts honour the ABI contract (Qt/Cairo/Skia read 3 samples per pixel) but carry
/// identical R=G=B coverage: universal grayscale, no chromatic fringes (Quartz rule 4).
fn encode_mask(layout: BitmapLayout, mask: &[u8], w: usize, h: usize, pitch: usize, dst: &mut [u8]) {
    if layout == BitmapLayout::Mono {
        pack_mono(mask, w, h, pitch, dst);
        return;
    }
    for (y, src) in mask.chunks_exact(w).enumerate() {
        match layout {
            BitmapLayout::Gray => dst[y * pitch..y * pitch + w].copy_from_slice(src),
            BitmapLayout::Lcd => {
                let row = &mut dst[y * pitch..y * pitch + w * 3];
                for (px, &v) in row.chunks_exact_mut(3).zip(src) {
                    px.fill(v);
                }
            }
            BitmapLayout::LcdV => {
                for k in 0..3 {
                    let r = (y * 3 + k) * pitch;
                    dst[r..r + w].copy_from_slice(src);
                }
            }
            BitmapLayout::Mono => unreachable!(),
        }
    }
}

/// Pack an 8-bit coverage mask into FreeType's 1-bit MSB-first layout (threshold at 50%).
fn pack_mono(mask: &[u8], width: usize, height: usize, pitch: usize, dst: &mut [u8]) {
    for y in 0..height {
        for x in 0..width {
            if mask[y * width + x] >= 128 {
                dst[y * pitch + (x >> 3)] |= 0x80 >> (x & 7);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn FT_Render_Glyph(slot: *mut FT_GlyphSlotRec, render_mode: c_uint) -> c_int {
    if slot.is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    unsafe {
        let s = &mut *slot;
        if s.format == FT_GLYPH_FORMAT_BITMAP {
            return 0;
        }
        if s.format != FT_GLYPH_FORMAT_OUTLINE {
            return FT_ERR_INVALID_GLYPH_FORMAT;
        }
        let face = s.face;
        if face.is_null() || (*face).internal.is_null() {
            return FT_ERR_INVALID_HANDLE;
        }

        // Rasterize the slot outline itself so client-side FT_Outline_Translate (subpixel
        // positioning), FT_Outline_Transform, FT_Set_Transform and emboldening are honoured.
        let layout = BitmapLayout::from_render_mode(render_mode);
        // Quartz font smoothing (geometric dilation) for anti-aliased output; MONO stays exact.
        let dilate = layout != BitmapLayout::Mono;
        let rendered = with_dilated_outline(&s.outline, face_dilation_size(face), dilate, |outline, units| {
            let (left, top, width, height) = outline_pixel_box(outline, units)?;
            let (bw, rows, pitch, pixel_mode, num_grays) = layout.geometry(width, height);
            // The slot owns a malloc'd buffer, like FreeType's FT_GLYPH_OWN_BITMAP: clients may
            // hand it to FT_Bitmap_Embolden, which frees and replaces it.
            let mut buffer: *mut u8 = ptr::null_mut();
            if width > 0 && height > 0 {
                buffer = calloc(pitch * rows, 1) as *mut u8;
                if buffer.is_null() {
                    return Err(FT_ERR_OUT_OF_MEMORY);
                }
                let dst = slice::from_raw_parts_mut(buffer, pitch * rows);
                let res = if layout == BitmapLayout::Gray {
                    // Gray coverage is the final layout: rasterize straight into the slot bitmap.
                    rasterize_outline_into(outline, left, top, width, height, units, dst, pitch)
                } else {
                    let mask = if layout == BitmapLayout::Mono {
                        mono_mask(outline, left, top, width, height)
                    } else {
                        rasterize_outline(outline, left, top, width, height, units)
                    };
                    mask.map(|mask| encode_mask(layout, &mask, width, height, pitch, dst))
                };
                if let Err(e) = res {
                    free(buffer as *mut c_void);
                    return Err(e);
                }
            }
            Ok((left, top, bw, rows, pitch, pixel_mode, num_grays, buffer))
        });
        let (left, top, bw, rows, pitch, pixel_mode, num_grays, buffer) = match rendered {
            Ok(r) => r,
            Err(e) => return e,
        };

        slot_release_bitmap(s);
        s.bitmap.width = bw as c_uint;
        s.bitmap.rows = rows as c_uint;
        s.bitmap.pitch = if rows > 0 { pitch as c_int } else { 0 };
        s.bitmap.buffer = buffer;
        s.bitmap.num_grays = num_grays;
        s.bitmap.pixel_mode = pixel_mode;
        s.bitmap_left = left as c_int;
        s.bitmap_top = top as c_int;
        s.format = FT_GLYPH_FORMAT_BITMAP;
        0
    }
}

// =========================================================================
// OpenType Tables & Metadata Queries (HarfBuzz, Fontconfig, Cairo)
// =========================================================================

#[no_mangle]
pub unsafe extern "C" fn FT_Load_Sfnt_Table(
    face: *mut FT_FaceRec,
    tag: c_ulong,
    offset: c_long,
    buffer: *mut c_uchar,
    length: *mut c_ulong,
) -> c_int {
    if face.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    let ctx = (*face).internal;
    if ctx.is_null() {
        return 1;
    }
    if (*ctx).ps.is_some() {
        return 0x23; // The converted sfnt is internal: these faces have no tables.
    }
    // A NULL `length` asks for the whole table (ttload.c, tt_face_load_any).
    let mut whole = c_ulong::MAX;
    let length = if length.is_null() {
        if buffer.is_null() {
            return FT_ERR_INVALID_ARGUMENT;
        }
        &mut whole as *mut c_ulong
    } else {
        length
    };
    let tag_u32 = tag as u32;
    let tag_bytes = tag_u32.to_be_bytes();

    if let Some(hf) = ctx_face(ctx) {
        // Tag 0 is the whole font file: Gecko sends web fonts to its renderer this way.
        let table = if tag_u32 == 0 {
            Some(&(&(*(ctx as *const FaceContext)).font_data)[..])
        } else {
            hf.table_data(tag_bytes)
        };
        if let Some(table) = table {
            let table_len = table.len();
            if buffer.is_null() || *length == 0 {
                *length = table_len as c_ulong;
                return 0;
            }

            let off = if offset > 0 { offset as usize } else { 0 };
            if off >= table_len {
                *length = 0;
                return 0;
            }

            let available = table_len - off;
            let to_copy = (*length as usize).min(available);
            ptr::copy_nonoverlapping(table[off..].as_ptr(), buffer, to_copy);
            *length = to_copy as c_ulong;
            return 0;
        }
    }
    0x85 // FT_Err_Table_Missing
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Sfnt_Table(face: *mut FT_FaceRec, tag: c_uint) -> *mut c_void {
    if face.is_null() {
        return ptr::null_mut();
    }
    let ctx = match unsafe { (*face).internal.as_mut() } {
        Some(c) => c,
        None => return ptr::null_mut(),
    };
    if ctx.ps.is_some() {
        return ptr::null_mut();
    }
    match tag {
        FT_SFNT_HEAD => {
            if let Some(ref mut head) = ctx.head_table {
                return head.as_mut() as *mut TT_Header as *mut c_void;
            }
        }
        FT_SFNT_MAXP => {
            if let Some(ref mut maxp) = ctx.maxp_table {
                return maxp.as_mut() as *mut TT_MaxProfile as *mut c_void;
            }
        }
        FT_SFNT_OS2 => {
            if let Some(ref mut os2) = ctx.os2_table {
                return os2.as_mut() as *mut TT_OS2 as *mut c_void;
            }
        }
        FT_SFNT_HHEA => {
            if let Some(ref mut hhea) = ctx.hhea_table {
                return hhea.as_mut() as *mut TT_HoriHeader as *mut c_void;
            }
        }
        FT_SFNT_POST => {
            if let Some(ref mut post) = ctx.post_table {
                return post.as_mut() as *mut TT_Postscript as *mut c_void;
            }
        }
        _ => {}
    }
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn FT_Sfnt_Table_Info(
    face: *mut FT_FaceRec,
    table_index: c_uint,
    tag: *mut c_ulong,
    length: *mut c_ulong,
) -> c_int {
    if face.is_null() {
        return 1;
    }
    let ctx = (*face).internal;
    if ctx.is_null() {
        return 1;
    }
    let data = &(*ctx).font_data;
    if data.len() < 12 {
        return 1;
    }
    let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
    let idx = table_index as usize;
    if idx >= num_tables {
        return 1;
    }
    let rec_off = 12 + idx * 16;
    if rec_off + 16 > data.len() {
        return 1;
    }
    let tag_val = u32::from_be_bytes([data[rec_off], data[rec_off + 1], data[rec_off + 2], data[rec_off + 3]]);
    let len_val = u32::from_be_bytes([data[rec_off + 12], data[rec_off + 13], data[rec_off + 14], data[rec_off + 15]]);

    if !tag.is_null() {
        *tag = tag_val as c_ulong;
    }
    if !length.is_null() {
        *length = len_val as c_ulong;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Select_Charmap(face: *mut FT_FaceRec, encoding: c_uint) -> c_int {
    if face.is_null() {
        return 1;
    }
    let ctx = (*face).internal;
    if ctx.is_null() {
        return 1;
    }
    if (*ctx).ps.is_some() {
        let maps = &(*ctx).charmaps_array;
        return match maps.iter().find(|&&m| (*m).encoding == encoding) {
            Some(&map) => {
                (*face).charmap = map;
                0
            }
            None => FT_ERR_INVALID_ARGUMENT,
        };
    }
    (*ctx).charmap_obj.encoding = encoding;
    (*face).charmap = &mut (*ctx).charmap_obj;
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Set_Charmap(face: *mut FT_FaceRec, charmap: *mut FT_CharMapRec) -> c_int {
    if face.is_null() || charmap.is_null() {
        return 1;
    }
    (*face).charmap = charmap;
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Charmap_Index(charmap: *mut FT_CharMapRec) -> c_int {
    if charmap.is_null() || (*charmap).face.is_null() || (*(*charmap).face).internal.is_null() {
        return -1;
    }
    let maps = &(*(*(*charmap).face).internal).charmaps_array;
    maps.iter().position(|&m| m == charmap).map_or(-1, |i| i as c_int)
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Kerning(
    face: *mut FT_FaceRec,
    left_glyph: c_uint,
    right_glyph: c_uint,
    kern_mode: c_uint,
    akerning: *mut FT_Vector,
) -> c_int {
    const FT_KERNING_UNFITTED: c_uint = 1;
    const FT_KERNING_UNSCALED: c_uint = 2;
    if face.is_null() || (*face).internal.is_null() {
        return 0x23; // Invalid_Face_Handle
    }
    if akerning.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let ctx = &*(*face).internal;
    let mut x: c_long = match &ctx.kern {
        Some((table, range)) => table.get(&ctx.font_data[range.clone()], left_glyph, right_glyph) as c_long,
        None => 0,
    };
    let mut y: c_long = 0;
    if kern_mode != FT_KERNING_UNSCALED {
        let m = &(*active_size(face)).metrics;
        x = FT_MulFix(x, m.x_scale);
        y = FT_MulFix(y, m.y_scale);
        if kern_mode != FT_KERNING_UNFITTED {
            // FreeType scales kerning down below 25 ppem so rounding does not exaggerate it.
            if m.x_ppem < 25 {
                x = ft_mul_div(x, m.x_ppem as c_long, 25);
            }
            if m.y_ppem < 25 {
                y = ft_mul_div(y, m.y_ppem as c_long, 25);
            }
            x = (x + 32) & !63;
            y = (y + 32) & !63;
        }
    }
    (*akerning).x = x;
    (*akerning).y = y;
    0
}

/// FreeType `FT_MulDiv`: a * b / c rounded to nearest, sign-aware.
fn ft_mul_div(a: c_long, b: c_long, c: c_long) -> c_long {
    if c == 0 {
        return 0x7FFF_FFFF;
    }
    let (a, b, c) = (a as i64, b as i64, c as i64);
    let q = (a.abs() * b.abs() + c.abs() / 2) / c.abs();
    (if (a < 0) ^ (b < 0) ^ (c < 0) { -q } else { q }) as c_long
}

/// Unscaled advance of `gindex` in font units (variations applied), horizontal or vertical.
unsafe fn unscaled_advance(face: *mut FT_FaceRec, gindex: c_uint, vertical: bool) -> Option<c_long> {
    let hf = ctx_face((*face).internal)?;
    if gindex >= hf.number_of_glyphs() as c_uint {
        return None;
    }
    Some(if vertical {
        hf.glyph_ver_advance(gindex)
            .map(|v| v as c_long)
            .unwrap_or((*face).ascender as c_long - (*face).descender as c_long)
    } else {
        hf.glyph_hor_advance(gindex).unwrap_or(0) as c_long
    })
}

/// FreeType `ft_advance` fast path condition: unhinted or light loads never need the hinter.
fn advance_fast_only(flags: c_int) -> bool {
    flags & (FT_LOAD_NO_SCALE | FT_LOAD_NO_HINTING) != 0 || ((flags >> 16) & 15) == 1
}

/// FreeType `FT_Get_Advance`: font units with FT_LOAD_NO_SCALE, otherwise **16.16** pixels
/// (units * scale / 64, the linearHoriAdvance scaling; hinted loads use the glyph advance << 10).
/// HarfBuzz's hb-ft and fontconfig depend on these units.
#[no_mangle]
pub unsafe extern "C" fn FT_Get_Advance(
    face: *mut FT_FaceRec,
    gindex: c_uint,
    flags: c_int,
    padvance: *mut c_long,
) -> c_int {
    if face.is_null() || (*face).internal.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    if padvance.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let vertical = flags & FT_LOAD_VERTICAL_LAYOUT != 0;
    let ctx = (*face).internal;
    // tt_get_advances / cff_get_advances: no fast retrieval for a named instance or a variation
    // until the face has used its HVAR table; FreeType then loads the glyph instead.
    let blended = (*ctx).var_state.non_default && !(*ctx).var_state.hvar_latched;
    if advance_fast_only(flags) && !(blended && !vertical) && (*ctx).incremental.is_none() {
        let Some(gindex) = ps_glyph_index(ctx, gindex) else {
            return FT_ERR_INVALID_GLYPH_INDEX;
        };
        let units = if vertical {
            unscaled_advance(face, gindex, vertical)
        } else if (gindex as c_long) < (*face).num_glyphs {
            ctx_face(ctx).map(|hf| hmtx_advance_units(ctx, hf, gindex))
        } else {
            None
        };
        let Some(units) = units else {
            return FT_ERR_INVALID_GLYPH_INDEX;
        };
        *padvance = if flags & FT_LOAD_NO_SCALE != 0 {
            units
        } else {
            let m = &(*active_size(face)).metrics;
            ft_mul_div(units, if vertical { m.y_scale } else { m.x_scale }, 64)
        };
        return 0;
    }
    let error = FT_Load_Glyph(face, gindex, flags | FT_LOAD_ADVANCE_ONLY);
    if error != 0 {
        return error;
    }
    let slot = &*(*face).glyph;
    // 26.6 -> 16.16, unless FT_LOAD_NO_SCALE (ftadvanc.c).
    let shift = if flags & FT_LOAD_NO_SCALE != 0 { 0 } else { 10 };
    *padvance = if vertical { slot.advance.y } else { slot.advance.x } << shift;
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Advances(
    face: *mut FT_FaceRec,
    start: c_uint,
    count: c_uint,
    flags: c_int,
    padvances: *mut c_long,
) -> c_int {
    if face.is_null() || (*face).internal.is_null() {
        return 0x23;
    }
    if padvances.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let num_glyphs = (*face).num_glyphs.max(0) as u64;
    if start as u64 >= num_glyphs || start as u64 + count as u64 > num_glyphs {
        return FT_ERR_INVALID_GLYPH_INDEX;
    }
    for i in 0..count {
        let error = FT_Get_Advance(face, start + i, flags, padvances.add(i as usize));
        if error != 0 {
            return error;
        }
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Font_Format(face: *mut FT_FaceRec) -> *const c_char {
    static TRUETYPE: &[u8] = b"TrueType\0";
    static CFF: &[u8] = b"CFF\0";
    static TYPE1: &[u8] = b"Type 1\0";
    if face.is_null() || (*face).internal.is_null() {
        return ptr::null();
    }
    if (*(*face).internal).ps.as_ref().is_some_and(|ps| ps.font.type1) {
        return TYPE1.as_ptr() as *const c_char;
    }
    let is_cff = ctx_face((*face).internal)
        .is_some_and(|hf| hf.table_data(*b"CFF ").is_some() || hf.table_data(*b"CFF2").is_some());
    (if is_cff { CFF } else { TRUETYPE }).as_ptr() as *const c_char
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_X11_Font_Format(face: *mut FT_FaceRec) -> *const c_char {
    FT_Get_Font_Format(face)
}

/// FreeType `fixed2float`: integer part, then at most 5 decimals without trailing zeros.
fn ps_fixed_string(value: c_long) -> String {
    let mut out = String::new();
    let mut v = value;
    if v < 0 {
        out.push('-');
        v = -v;
    }
    out.push_str(&((v >> 16) & 0xFFFF).to_string());
    let frac = v & 0xFFFF;
    if frac != 0 {
        // Round to 5 decimals, then drop trailing zeros.
        let scaled = (((frac as i64 * 100_000) + 0x8000) >> 16).min(99_999);
        out.push('.');
        out.push_str(format!("{scaled:05}").trim_end_matches('0'));
    }
    out
}

/// FreeType's PostScript name: name ID 6, or for variable faces (`sfnt_get_var_ps_name`) the
/// named instance's own name / prefix-subfamily, or prefix_valueTag for arbitrary coordinates.
unsafe fn postscript_name(face: *mut FT_FaceRec, ctx: *mut FaceContext) -> Option<String> {
    let hf = ctx_face(ctx)?;
    let axes = hf.variation_axes();
    let instance = ((*face).face_index.max(0) >> 16) as usize;
    let coords: Vec<c_long> = axes
        .iter()
        .map(|a| {
            let v = (*ctx).var_coords.iter().find(|(t, _)| *t == a.tag).map(|c| c.1).unwrap_or(a.default);
            (v as f64 * 65536.0).round() as c_long
        })
        .collect();
    let is_variation = axes
        .iter()
        .zip(&coords)
        .any(|(a, &c)| c != (a.default as f64 * 65536.0).round() as c_long);
    if axes.is_empty() || (instance == 0 && !is_variation) {
        return hf.postscript_name();
    }
    let alnum = |s: String| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
    let prefix = [25u16, 16, 1].iter().find_map(|&id| hf.name_string(id)).map(alnum).unwrap_or_default();
    if instance > 0 {
        let instances = hf.named_instances();
        let inst = instances.get(instance - 1)?;
        if let Some(psid) = inst.postscript_name_id {
            if psid == 6 || (psid > 255 && psid < 32768) {
                let allowed = |c: &char| (33..=126).contains(&(*c as u32)) && !"[](){}<>/%".contains(*c);
                if let Some(name) = hf.name_string(psid).map(|n| n.chars().filter(allowed).collect::<String>()) {
                    if !name.is_empty() {
                        return Some(name);
                    }
                }
            }
        }
        let sub = hf.name_string(inst.subfamily_name_id).map(alnum).unwrap_or_default();
        return Some(format!("{prefix}-{sub}"));
    }
    let mut name = prefix;
    for (a, &c) in axes.iter().zip(&coords) {
        if c == (a.default as f64 * 65536.0).round() as c_long {
            continue;
        }
        name.push('_');
        name.push_str(&ps_fixed_string(c));
        name.extend(a.tag.iter().map(|&b| b as char).filter(|c| *c != ' ' && c.is_ascii_alphanumeric()));
    }
    Some(name)
}

/// The returned string is owned by the face and stays valid until the face's variation changes.
#[no_mangle]
pub unsafe extern "C" fn FT_Get_Postscript_Name(face: *mut FT_FaceRec) -> *const c_char {
    if face.is_null() || (*face).internal.is_null() {
        return ptr::null();
    }
    let ctx = (*face).internal;
    let Some(name) = postscript_name(face, ctx).and_then(|n| CString::new(n).ok()) else {
        return ptr::null();
    };
    if (*ctx).ps_name.as_ref() != Some(&name) {
        (*ctx).ps_name = Some(name);
    }
    (*ctx).ps_name.as_ref().map_or(ptr::null(), |n| n.as_ptr())
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Glyph_Name(
    face: *mut FT_FaceRec,
    glyph_index: c_uint,
    buffer: *mut c_char,
    buffer_max: c_uint,
) -> c_int {
    if face.is_null() || buffer.is_null() || buffer_max == 0 {
        return 1;
    }
    let ctx = (*face).internal;
    if ctx.is_null() {
        return 1;
    }
    if let Some(hf) = ctx_face(ctx) {
        if let Some(name) = hf.glyph_name(glyph_index) {
            let bytes = name.as_bytes();
            let len = bytes.len().min(buffer_max as usize - 1);
            ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, len);
            *buffer.add(len) = 0;
            return 0;
        }
    }
    let fallback = format!("g{}\0", glyph_index);
    let bytes = fallback.as_bytes();
    let len = bytes.len().min(buffer_max as usize);
    ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, len);
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Name_Index(
    face: *mut FT_FaceRec,
    glyph_name: *const c_char,
) -> c_uint {
    if glyph_name.is_null() || face.is_null() || (*face).internal.is_null() {
        return 0;
    }
    if (*face).face_flags & FT_FACE_FLAG_GLYPH_NAMES != 0 {
        let ctx = (*face).internal;
        if (*ctx).name_index.is_none() {
            let mut names = std::collections::HashMap::new();
            if let Some(hf) = ctx_face(ctx) {
                for gid in 0..hf.number_of_glyphs() as c_uint {
                    if let Some(name) = hf.glyph_name(gid) {
                        names.entry(name.to_string()).or_insert(gid);
                    }
                }
            }
            (*ctx).name_index = Some(names);
        }
        let name = CStr::from_ptr(glyph_name).to_string_lossy();
        return (*ctx).name_index.as_ref().and_then(|n| n.get(name.as_ref())).copied().unwrap_or(0);
    }
    let c_str = CStr::from_ptr(glyph_name);
    if let Ok(s) = c_str.to_str() {
        if let Some(rest) = s.strip_prefix('g') {
            if let Ok(id) = rest.parse::<c_uint>() {
                return id;
            }
        }
    }
    0
}

#[repr(C)]
pub struct FT_SfntName {
    pub platform_id: c_ushort,
    pub encoding_id: c_ushort,
    pub language_id: c_ushort,
    pub name_id: c_ushort,
    pub string: *mut c_uchar,
    pub string_len: c_uint,
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Sfnt_Name_Count(face: *mut FT_FaceRec) -> c_uint {
    if face.is_null() {
        return 0;
    }
    let ctx = match unsafe { (*face).internal.as_ref() } {
        Some(c) => c,
        None => return 0,
    };
    ctx.sfnt_names.len() as c_uint
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Sfnt_Name(
    face: *mut FT_FaceRec,
    idx: c_uint,
    aname: *mut FT_SfntName,
) -> c_int {
    if face.is_null() || aname.is_null() {
        return 1;
    }
    let ctx = match unsafe { (*face).internal.as_ref() } {
        Some(c) => c,
        None => return 1,
    };
    let idx_usize = idx as usize;
    if idx_usize >= ctx.sfnt_names.len() {
        return 6; // FT_Err_Invalid_Argument
    }
    let rec = &ctx.sfnt_names[idx_usize];
    (*aname).platform_id = rec.platform_id;
    (*aname).encoding_id = rec.encoding_id;
    (*aname).language_id = rec.language_id;
    (*aname).name_id = rec.name_id;
    (*aname).string = ctx.font_data[rec.offset..].as_ptr() as *mut c_uchar;
    (*aname).string_len = rec.len as c_uint;
    0
}

// =========================================================================
// Outlines Decomposition & Vector Geometries (Cairo, Skia)
// =========================================================================

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Decompose(
    outline: *mut FT_Outline,
    func_interface: *const FT_Outline_Funcs,
    user_data: *mut c_void,
) -> c_int {
    if outline.is_null() || func_interface.is_null() {
        return FT_ERR_INVALID_OUTLINE;
    }
    let f = &*func_interface;
    let shift = f.shift.clamp(0, 31);
    let delta = f.delta;
    let tr = |v: FT_Vector| FT_Vector { x: (v.x << shift) - delta, y: (v.y << shift) - delta };
    walk_outline(&*outline, |op| match op {
        OutlineOp::Move(p) => f.move_to.map_or(0, |cb| cb(&tr(p), user_data)),
        OutlineOp::Line(p) => f.line_to.map_or(0, |cb| cb(&tr(p), user_data)),
        OutlineOp::Conic(c, p) => f.conic_to.map_or(0, |cb| cb(&tr(c), &tr(p), user_data)),
        OutlineOp::Cubic(a, b, p) => f.cubic_to.map_or(0, |cb| cb(&tr(a), &tr(b), &tr(p), user_data)),
    })
}

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Get_BBox(
    outline: *mut FT_Outline,
    abbox: *mut FT_BBox,
) -> c_int {
    if outline.is_null() || abbox.is_null() {
        return 1;
    }
    let n_points = (*outline).n_points as usize;
    if n_points == 0 {
        (*abbox).xMin = 0;
        (*abbox).yMin = 0;
        (*abbox).xMax = 0;
        (*abbox).yMax = 0;
        return 0;
    }
    let pts = (*outline).points;
    if pts.is_null() {
        return 1;
    }
    let mut min_x = (*pts).x;
    let mut max_x = (*pts).x;
    let mut min_y = (*pts).y;
    let mut max_y = (*pts).y;
    for i in 1..n_points {
        let p = pts.add(i);
        if (*p).x < min_x { min_x = (*p).x; }
        if (*p).x > max_x { max_x = (*p).x; }
        if (*p).y < min_y { min_y = (*p).y; }
        if (*p).y > max_y { max_y = (*p).y; }
    }
    (*abbox).xMin = min_x;
    (*abbox).yMin = min_y;
    (*abbox).xMax = max_x;
    (*abbox).yMax = max_y;
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Get_CBox(
    outline: *mut FT_Outline,
    acbox: *mut FT_BBox,
) -> c_int {
    FT_Outline_Get_BBox(outline, acbox)
}

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Transform(
    outline: *mut FT_Outline,
    matrix: *const FT_Matrix,
) {
    if outline.is_null() || matrix.is_null() {
        return;
    }
    let n_points = (*outline).n_points as usize;
    let pts = (*outline).points;
    if pts.is_null() {
        return;
    }
    let xx = (*matrix).xx;
    let xy = (*matrix).xy;
    let yx = (*matrix).yx;
    let yy = (*matrix).yy;

    for i in 0..n_points {
        let p = pts.add(i);
        let x = (*p).x;
        let y = (*p).y;
        (*p).x = ((x * xx + y * xy) >> 16) as c_long;
        (*p).y = ((x * yx + y * yy) >> 16) as c_long;
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Translate(
    outline: *mut FT_Outline,
    xOffset: c_long,
    yOffset: c_long,
) {
    if outline.is_null() {
        return;
    }
    let n_points = (*outline).n_points as usize;
    let pts = (*outline).points;
    if pts.is_null() {
        return;
    }
    for i in 0..n_points {
        let p = pts.add(i);
        (*p).x += xOffset;
        (*p).y += yOffset;
    }
}

/// Signed area of all contours (y-up): positive for counter-clockwise (PostScript) fill.
unsafe fn outline_signed_area(outline: &FT_Outline) -> i128 {
    let n_points = outline.n_points.max(0) as usize;
    let n_contours = outline.n_contours.max(0) as usize;
    if n_points == 0 || n_contours == 0 || outline.points.is_null() || outline.contours.is_null() {
        return 0;
    }
    let pts = slice::from_raw_parts(outline.points, n_points);
    let ends = slice::from_raw_parts(outline.contours, n_contours);
    // Glyph-sized coordinates (|v| < 2^23) cannot overflow i64 over 32767 points: every cross
    // product difference is below 2^47.
    let spread = pts.iter().fold(0, |m, p| m | (p.x ^ (p.x >> 63)) | (p.y ^ (p.y >> 63)));
    if spread < 1 << 23 {
        contour_area(pts, ends, |a, b| a as i64 * b as i64) as i128
    } else {
        contour_area(pts, ends, |a, b| a as i128 * b as i128)
    }
}

/// Twice the signed area of the contours, with `mul` choosing the integer width.
fn contour_area<T>(pts: &[FT_Vector], ends: &[c_short], mul: impl Fn(c_long, c_long) -> T) -> T
where
    T: Default + std::ops::AddAssign + std::ops::Sub<Output = T>,
{
    let mut area = T::default();
    let mut first = 0usize;
    for &end in ends {
        let last = (end.max(0) as usize).min(pts.len() - 1);
        if last < first {
            break;
        }
        let mut prev = pts[last];
        for p in &pts[first..=last] {
            area += mul(prev.x, p.y) - mul(p.x, prev.y);
            prev = *p;
        }
        first = last + 1;
    }
    area
}

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Get_Orientation(outline: *mut FT_Outline) -> c_int {
    if outline.is_null() {
        return 0; // FT_ORIENTATION_TRUETYPE
    }
    match outline_signed_area(&*outline) {
        a if a > 0 => 1, // FT_ORIENTATION_POSTSCRIPT
        a if a < 0 => 0, // FT_ORIENTATION_TRUETYPE
        _ => 2,          // FT_ORIENTATION_NONE
    }
}

/// Clean-room equivalent of `FT_Outline_EmboldenXY`: every edge is pushed outwards along its
/// normal by half the strength (mitred at the vertices) and the result is shifted by half the
/// strength so the left/bottom extremes stay anchored, growing width/height by `strength`.
#[no_mangle]
pub unsafe extern "C" fn FT_Outline_EmboldenXY(
    outline: *mut FT_Outline,
    xstrength: c_long,
    ystrength: c_long,
) -> c_int {
    if outline.is_null() {
        return FT_ERR_INVALID_OUTLINE;
    }
    let (hx, hy) = (xstrength as f64 / 2.0, ystrength as f64 / 2.0);
    offset_outline(&mut *outline, hx, hy, (hx, hy))
}

/// Push every edge of `o` outwards along its normal by (`hx`, `hy`) 26.6 units (mitred at the
/// vertices, sub-unit precision) and translate by `shift`; each point is rounded exactly once.
unsafe fn offset_outline(o: &mut FT_Outline, hx: f64, hy: f64, shift: (f64, f64)) -> c_int {
    let n_points = o.n_points.max(0) as usize;
    let n_contours = o.n_contours.max(0) as usize;
    if n_points == 0 || n_contours == 0 {
        return 0;
    }
    if o.points.is_null() || o.contours.is_null() {
        return FT_ERR_INVALID_OUTLINE;
    }
    let area = outline_signed_area(o);
    if area == 0 {
        return 0;
    }
    // TrueType (clockwise) outlines keep ink on the right of each edge: outward normal = left.
    let sign: f64 = if area < 0 { 1.0 } else { -1.0 };
    let pts = slice::from_raw_parts_mut(o.points, n_points);
    let ends = slice::from_raw_parts(o.contours, n_contours);

    // Taken out of the thread-local and put back, like the other scratch buffers.
    let mut scratch = OFFSET_SCRATCH.try_with(|sc| sc.take()).unwrap_or_default();
    let mut first = 0usize;
    let mut error = 0;
    for &end in ends {
        let last = end.max(0) as usize;
        if last < first || last >= n_points {
            error = FT_ERR_INVALID_OUTLINE;
            break;
        }
        offset_contour(&mut pts[first..=last], &mut scratch, sign, (hx, hy), shift);
        first = last + 1;
    }
    let _ = OFFSET_SCRATCH.try_with(|sc| sc.set(scratch));
    error
}

/// Unit direction of every edge of a contour, one array per component so the square roots and
/// divisions run two at a time in SSE2 registers.
#[derive(Default)]
struct OffsetScratch {
    x: Vec<f64>,
    y: Vec<f64>,
    /// Direction leaving each point; entry 0 repeats the last one, so `[k]` arrives at point `k`
    /// and `[k + 1]` leaves it.
    ux: Vec<f64>,
    uy: Vec<f64>,
}

/// Offset one contour, see `offset_outline`.
fn offset_contour(pts: &mut [FT_Vector], sc: &mut OffsetScratch, sign: f64, h: (f64, f64), shift: (f64, f64)) {
    let n = pts.len();
    // One extra closing point: edge `k` goes from point `k` to point `k + 1`.
    let closing = pts[0];
    sc.x.clear();
    sc.y.clear();
    sc.x.extend(pts.iter().chain([&closing]).map(|p| p.x as f64));
    sc.y.extend(pts.iter().chain([&closing]).map(|p| p.y as f64));
    if sc.x.windows(2).zip(sc.y.windows(2)).any(|(x, y)| x[0] == x[1] && y[0] == y[1]) {
        offset_contour_with_duplicates(pts, sc, sign, h, shift);
        return;
    }

    sc.ux.clear();
    sc.uy.clear();
    sc.ux.resize(n + 1, 0.0);
    sc.uy.resize(n + 1, 0.0);
    {
        let (x0, x1) = (&sc.x[..n], &sc.x[1..n + 1]);
        let (y0, y1) = (&sc.y[..n], &sc.y[1..n + 1]);
        let (ux, uy) = (&mut sc.ux[1..n + 1], &mut sc.uy[1..n + 1]);
        for k in 0..n {
            let (ax, ay) = (x1[k] - x0[k], y1[k] - y0[k]);
            let len = (ax * ax + ay * ay).sqrt();
            ux[k] = ax / len;
            uy[k] = ay / len;
        }
    }
    sc.ux[0] = sc.ux[n];
    sc.uy[0] = sc.uy[n];
    let (ix, ox) = (&sc.ux[..n], &sc.ux[1..n + 1]);
    let (iy, oy) = (&sc.uy[..n], &sc.uy[1..n + 1]);
    let (x, y) = (&mut sc.x[..n], &mut sc.y[..n]);
    for k in 0..n {
        let (dx, dy) = mitre((ix[k], iy[k]), (ox[k], oy[k]), sign, h);
        x[k] = x[k] + shift.0 + dx;
        y[k] = y[k] + shift.1 + dy;
    }
    for (p, (&x, &y)) in pts.iter_mut().zip(x.iter().zip(y.iter())) {
        p.x = honey_core::fastmath::round_f64_i64(x) as c_long;
        p.y = honey_core::fastmath::round_f64_i64(y) as c_long;
    }
}

/// Displacement of a vertex between the edges with unit directions `i` (arriving) and `o`
/// (leaving). Near-reversals (> ~160 degrees) skip the mitre, like FreeType.
#[inline(always)]
fn mitre(i: (f64, f64), o: (f64, f64), sign: f64, h: (f64, f64)) -> (f64, f64) {
    let d = i.0 * o.0 + i.1 * o.1;
    let q = 1.0 + d;
    let dx = sign * -(i.1 + o.1) * h.0 / q;
    let dy = sign * (i.0 + o.0) * h.1 / q;
    if d > -0.9375 { (dx, dy) } else { (0.0, 0.0) }
}

/// Contours that repeat a point: the edges at each vertex go to its nearest distinct neighbours.
#[cold]
fn offset_contour_with_duplicates(pts: &mut [FT_Vector], sc: &OffsetScratch, sign: f64, h: (f64, f64), shift: (f64, f64)) {
    let n = pts.len();
    let unit = |from: usize, to: usize| {
        let (ax, ay) = (sc.x[to] - sc.x[from], sc.y[to] - sc.y[from]);
        let len = (ax * ax + ay * ay).sqrt();
        (len > 1e-9).then(|| (ax / len, ay / len))
    };
    for (k, p) in pts.iter_mut().enumerate() {
        let next = (1..n).find_map(|step| unit(k, (k + step) % n));
        let prev = (1..n).find_map(|step| unit((k + n - step) % n, k));
        let (dx, dy) = match (prev, next) {
            (Some(i), Some(o)) => mitre(i, o, sign, h),
            _ => (0.0, 0.0),
        };
        p.x = honey_core::fastmath::round_f64_i64(sc.x[k] + shift.0 + dx) as c_long;
        p.y = honey_core::fastmath::round_f64_i64(sc.y[k] + shift.1 + dy) as c_long;
    }
}

thread_local! {
    /// Per-thread scratch for `offset_contour`, so dilating a glyph does not allocate.
    static OFFSET_SCRATCH: std::cell::Cell<OffsetScratch> = const {
        std::cell::Cell::new(OffsetScratch { x: Vec::new(), y: Vec::new(), ux: Vec::new(), uy: Vec::new() })
    };
}

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Embolden(
    outline: *mut FT_Outline,
    strength: c_long,
) -> c_int {
    FT_Outline_EmboldenXY(outline, strength, strength)
}

/// Render an outline into caller-owned bitmap memory (Skia / Gecko glyph path).
///
/// Outline coordinates are relative to the bitmap's bottom-left corner. Coverage is merged with
/// the existing content (max), matching FreeType's span-writer behaviour on cleared targets.
#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Get_Bitmap(
    _library: *mut c_void,
    outline: *mut FT_Outline,
    abitmap: *const FT_Bitmap,
) -> c_int {
    if outline.is_null() || abitmap.is_null() {
        return FT_ERR_INVALID_OUTLINE;
    }
    let bmp = &*abitmap;
    let (width, rows) = (bmp.width as usize, bmp.rows as usize);
    if width == 0 || rows == 0 || bmp.buffer.is_null() {
        return 0;
    }
    let mono = bmp.pixel_mode == FT_PIXEL_MODE_MONO;
    if !mono && bmp.pixel_mode != FT_PIXEL_MODE_GRAY {
        return FT_ERR_INVALID_GLYPH_FORMAT;
    }
    if width as c_long > MAX_BITMAP_EDGE || rows as c_long > MAX_BITMAP_EDGE {
        return FT_ERR_RASTER_OVERFLOW;
    }
    let mut dilated = if mono { None } else { quartz_dilated_points(&*outline, LAST_LOADED_PX.try_with(|px| px.get()).unwrap_or(DEFAULT_PX_SIZE)) };
    let (source, units) = match dilated.as_mut() {
        Some(p) => (FT_Outline { points: p.as_mut_ptr(), ..*outline }, DILATED_UNITS_PER_PX),
        None => (FT_Outline { ..*outline }, 64),
    };
    let mask = if mono {
        mono_mask(&source, 0, rows as c_long, width, rows)
    } else {
        rasterize_outline(&source, 0, rows as c_long, width, rows, units)
    };
    let mask = match mask {
        Ok(m) => m,
        Err(e) => return e,
    };
    let pitch = bmp.pitch.unsigned_abs() as usize;
    let row_ptr = |r: usize| -> *mut u8 {
        // Negative pitch: the buffer starts with the bottom row.
        let physical = if bmp.pitch < 0 { rows - 1 - r } else { r };
        bmp.buffer.add(physical * pitch)
    };
    if mono {
        let needed = (width + 7) >> 3;
        if pitch < needed {
            return FT_ERR_INVALID_OUTLINE;
        }
        for r in 0..rows {
            let dst = slice::from_raw_parts_mut(row_ptr(r), needed);
            for x in 0..width {
                if mask[r * width + x] >= 128 {
                    dst[x >> 3] |= 0x80 >> (x & 7);
                }
            }
        }
    } else {
        if pitch < width {
            return FT_ERR_INVALID_OUTLINE;
        }
        for r in 0..rows {
            let dst = slice::from_raw_parts_mut(row_ptr(r), width);
            for (d, &v) in dst.iter_mut().zip(&mask[r * width..(r + 1) * width]) {
                *d = (*d).max(v);
            }
        }
    }
    0
}

/// Outline arrays are malloc'd (released with free() whatever `n_points` is later set to: the
/// stroker idiom fills a fresh outline progressively from n_points = 0).
#[no_mangle]
pub unsafe extern "C" fn FT_Outline_New(
    _library: *mut c_void,
    numPoints: c_uint,
    numContours: c_uint,
    anoutline: *mut FT_Outline,
) -> c_int {
    if anoutline.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    *anoutline = FT_Outline { n_contours: 0, n_points: 0, points: ptr::null_mut(), tags: ptr::null_mut(), contours: ptr::null_mut(), flags: 0 };
    let (Ok(n_points), Ok(n_contours)) = (c_short::try_from(numPoints), c_short::try_from(numContours)) else {
        return FT_ERR_ARRAY_TOO_LARGE;
    };
    let points = calloc(numPoints.max(1) as usize, std::mem::size_of::<FT_Vector>()) as *mut FT_Vector;
    let tags = calloc(numPoints.max(1) as usize, 1) as *mut c_char;
    let contours = calloc(numContours.max(1) as usize, std::mem::size_of::<c_short>()) as *mut c_short;
    if points.is_null() || tags.is_null() || contours.is_null() {
        free(points as *mut c_void);
        free(tags as *mut c_void);
        free(contours as *mut c_void);
        return FT_ERR_OUT_OF_MEMORY;
    }
    *anoutline = FT_Outline { n_contours, n_points, points, tags, contours, flags: FT_OUTLINE_OWNER };
    0
}

/// Releases the arrays only when the outline owns them (FT_OUTLINE_OWNER), like FreeType.
#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Done(_library: *mut c_void, outline: *mut FT_Outline) -> c_int {
    if outline.is_null() {
        return FT_ERR_INVALID_OUTLINE;
    }
    let o = &mut *outline;
    if o.flags & FT_OUTLINE_OWNER != 0 {
        free(o.points as *mut c_void);
        free(o.tags as *mut c_void);
        free(o.contours as *mut c_void);
    }
    *o = FT_Outline { n_contours: 0, n_points: 0, points: ptr::null_mut(), tags: ptr::null_mut(), contours: ptr::null_mut(), flags: 0 };
    0
}

// =========================================================================
// Independent Glyph Objects (FT_Glyph)
// =========================================================================

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Glyph(
    slot: *mut FT_GlyphSlotRec,
    aglyph: *mut *mut FT_GlyphRec,
) -> c_int {
    if slot.is_null() || aglyph.is_null() {
        return 1;
    }
    if (*slot).format == FT_GLYPH_FORMAT_BITMAP {
        let bmp_len = ((*slot).bitmap.rows * (*slot).bitmap.pitch.unsigned_abs() as u32) as usize;
        let buf_copy = if bmp_len > 0 && !(*slot).bitmap.buffer.is_null() {
            let ptr = calloc(bmp_len, 1) as *mut u8;
            if !ptr.is_null() {
                ptr::copy_nonoverlapping((*slot).bitmap.buffer, ptr, bmp_len);
            }
            ptr
        } else {
            ptr::null_mut()
        };

        let bg = FT_BitmapGlyphRec {
            root: FT_GlyphRec {
                library: (*slot).library,
                clazz: ptr::null(),
                format: FT_GLYPH_FORMAT_BITMAP,
                advance: (*slot).advance,
            },
            left: (*slot).bitmap_left,
            top: (*slot).bitmap_top,
            bitmap: FT_Bitmap {
                rows: (*slot).bitmap.rows,
                width: (*slot).bitmap.width,
                pitch: (*slot).bitmap.pitch,
                buffer: buf_copy,
                num_grays: (*slot).bitmap.num_grays,
                pixel_mode: (*slot).bitmap.pixel_mode,
                palette_mode: 0,
                palette: ptr::null_mut(),
            },
        };
        *aglyph = new_glyph_object((*slot).library, bg);
        return if (*aglyph).is_null() { FT_ERR_OUT_OF_MEMORY } else { 0 };
    }

    let n_pts = (*slot).outline.n_points as usize;
    let n_cont = (*slot).outline.n_contours as usize;
    let (pts_copy, tags_copy, cont_copy) = if n_pts > 0 && !(*slot).outline.points.is_null() {
        let p_buf = calloc(n_pts, std::mem::size_of::<FT_Vector>()) as *mut FT_Vector;
        let t_buf = calloc(n_pts, std::mem::size_of::<c_char>()) as *mut c_char;
        let c_buf = calloc(n_cont, std::mem::size_of::<c_short>()) as *mut c_short;
        if !p_buf.is_null() {
            ptr::copy_nonoverlapping((*slot).outline.points, p_buf, n_pts);
        }
        if !t_buf.is_null() {
            ptr::copy_nonoverlapping((*slot).outline.tags, t_buf, n_pts);
        }
        if !c_buf.is_null() && n_cont > 0 && !(*slot).outline.contours.is_null() {
            ptr::copy_nonoverlapping((*slot).outline.contours, c_buf, n_cont);
        }
        (p_buf, t_buf, c_buf)
    } else {
        (ptr::null_mut(), ptr::null_mut(), ptr::null_mut())
    };

    let og = FT_OutlineGlyphRec {
        root: FT_GlyphRec {
            library: (*slot).library,
            clazz: ptr::null(),
            format: FT_GLYPH_FORMAT_OUTLINE,
            advance: (*slot).advance,
        },
        outline: FT_Outline {
            n_contours: (*slot).outline.n_contours,
            n_points: (*slot).outline.n_points,
            points: pts_copy,
            tags: tags_copy,
            contours: cont_copy,
            flags: (*slot).outline.flags,
        },
        px_size: if (*slot).face.is_null() { DEFAULT_PX_SIZE } else { face_dilation_size((*slot).face) },
    };
    *aglyph = new_glyph_object((*slot).library, og);
    if (*aglyph).is_null() { FT_ERR_OUT_OF_MEMORY } else { 0 }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Glyph_To_Bitmap(
    the_glyph: *mut *mut FT_GlyphRec,
    render_mode: c_uint,
    origin: *mut FT_Vector,
    destroy: c_int,
) -> c_int {
    if the_glyph.is_null() || (*the_glyph).is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    let glyph = *the_glyph;
    if (*glyph).format == FT_GLYPH_FORMAT_BITMAP {
        return 0;
    }
    if (*glyph).format != FT_GLYPH_FORMAT_OUTLINE {
        return FT_ERR_INVALID_GLYPH_FORMAT;
    }
    let og = &*(glyph as *mut FT_OutlineGlyphRec);

    // Work on a private copy of the points: the origin shift must not mutate the source glyph
    // (FreeType translates back after rendering; callers often keep `destroy == 0`).
    let n_points = og.outline.n_points.max(0) as usize;
    let mut points: Vec<FT_Vector> = if n_points > 0 && !og.outline.points.is_null() {
        slice::from_raw_parts(og.outline.points, n_points).to_vec()
    } else {
        Vec::new()
    };
    if !origin.is_null() {
        for p in points.iter_mut() {
            p.x += (*origin).x;
            p.y += (*origin).y;
        }
    }
    let layout = BitmapLayout::from_render_mode(render_mode);
    let base = FT_Outline { points: points.as_mut_ptr(), ..og.outline };
    let mut dilated = if layout == BitmapLayout::Mono { None } else { quartz_dilated_points(&base, og.px_size) };
    let (outline, units) = match dilated.as_mut() {
        Some(p) => (FT_Outline { points: p.as_mut_ptr(), ..base }, DILATED_UNITS_PER_PX),
        None => (base, 64),
    };

    let (left, top, width, height) = match outline_pixel_box(&outline, units) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let (bw, rows, pitch, pixel_mode, num_grays) = layout.geometry(width, height);
    let total = if width > 0 && height > 0 { pitch * rows } else { 0 };
    let buf_ptr = if total > 0 { calloc(total, 1) as *mut u8 } else { ptr::null_mut() };
    if total > 0 && buf_ptr.is_null() {
        return 0x40; // FT_Err_Out_Of_Memory
    }
    if total > 0 {
        let mask = if layout == BitmapLayout::Mono {
            mono_mask(&outline, left, top, width, height)
        } else {
            rasterize_outline(&outline, left, top, width, height, units)
        };
        let mask = match mask {
            Ok(m) => m,
            Err(e) => {
                free(buf_ptr as *mut c_void);
                return e;
            }
        };
        let dst = slice::from_raw_parts_mut(buf_ptr, total);
        encode_mask(layout, &mask, width, height, pitch, dst);
    }

    let library = (*glyph).library;
    let bg = FT_BitmapGlyphRec {
        root: FT_GlyphRec {
            library: (*glyph).library,
            clazz: ptr::null(),
            format: FT_GLYPH_FORMAT_BITMAP,
            advance: (*glyph).advance,
        },
        left: left as c_int,
        top: top as c_int,
        bitmap: FT_Bitmap {
            rows: rows as c_uint,
            width: bw as c_uint,
            pitch: if total > 0 { pitch as c_int } else { 0 },
            buffer: buf_ptr,
            num_grays,
            pixel_mode,
            palette_mode: 0,
            palette: ptr::null_mut(),
        },
    };

    if destroy != 0 {
        FT_Done_Glyph(glyph);
    }
    *the_glyph = new_glyph_object(library, bg);
    if (*the_glyph).is_null() { FT_ERR_OUT_OF_MEMORY } else { 0 }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Done_Glyph(glyph: *mut FT_GlyphRec) {
    if glyph.is_null() {
        return;
    }
    if (*glyph).format == FT_GLYPH_FORMAT_BITMAP {
        let bg = glyph as *mut FT_BitmapGlyphRec;
        if !(*bg).bitmap.buffer.is_null() {
            free((*bg).bitmap.buffer as *mut c_void);
            (*bg).bitmap.buffer = ptr::null_mut();
        }
        free_glyph_object(glyph);
    } else {
        let og = glyph as *mut FT_OutlineGlyphRec;
        if !(*og).outline.points.is_null() {
            free((*og).outline.points as *mut c_void);
            (*og).outline.points = ptr::null_mut();
        }
        if !(*og).outline.tags.is_null() {
            free((*og).outline.tags as *mut c_void);
            (*og).outline.tags = ptr::null_mut();
        }
        if !(*og).outline.contours.is_null() {
            free((*og).outline.contours as *mut c_void);
            (*og).outline.contours = ptr::null_mut();
        }
        free_glyph_object(glyph);
    }
}

/// Duplicate a malloc-backed buffer of `n` elements (FT_Done_Glyph releases them with free()).
unsafe fn dup_c<T: Copy>(src: *const T, n: usize) -> *mut T {
    if src.is_null() || n == 0 {
        return ptr::null_mut();
    }
    let dst = calloc(n, std::mem::size_of::<T>()) as *mut T;
    if !dst.is_null() {
        ptr::copy_nonoverlapping(src, dst, n);
    }
    dst
}

#[no_mangle]
pub unsafe extern "C" fn FT_Glyph_Copy(
    source: *mut FT_GlyphRec,
    target: *mut *mut FT_GlyphRec,
) -> c_int {
    if target.is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    *target = ptr::null_mut();
    if source.is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    if (*source).format == FT_GLYPH_FORMAT_BITMAP {
        let src = &*(source as *mut FT_BitmapGlyphRec);
        let len = src.bitmap.rows as usize * src.bitmap.pitch.unsigned_abs() as usize;
        let mut copy: FT_BitmapGlyphRec = ptr::read(src);
        copy.bitmap.buffer = dup_c(src.bitmap.buffer as *const u8, len);
        *target = new_glyph_object((*source).library, copy);
        return if (*target).is_null() { FT_ERR_OUT_OF_MEMORY } else { 0 };
    }
    if (*source).format != FT_GLYPH_FORMAT_OUTLINE {
        return FT_ERR_INVALID_GLYPH_FORMAT;
    }
    let src = &*(source as *mut FT_OutlineGlyphRec);
    let n_points = src.outline.n_points.max(0) as usize;
    let n_contours = src.outline.n_contours.max(0) as usize;
    let copy = FT_OutlineGlyphRec {
        root: ptr::read(&src.root),
        outline: FT_Outline {
            points: dup_c(src.outline.points as *const FT_Vector, n_points),
            tags: dup_c(src.outline.tags as *const c_char, n_points),
            contours: dup_c(src.outline.contours as *const c_short, n_contours),
            ..src.outline
        },
        px_size: src.px_size,
    };
    *target = new_glyph_object((*source).library, copy);
    if (*target).is_null() { FT_ERR_OUT_OF_MEMORY } else { 0 }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Glyph_Transform(
    glyph: *mut FT_GlyphRec,
    matrix: *mut FT_Matrix,
    delta: *mut FT_Vector,
) -> c_int {
    if glyph.is_null() {
        return 1;
    }
    if (*glyph).format != FT_GLYPH_FORMAT_BITMAP {
        let og = glyph as *mut FT_OutlineGlyphRec;
        if !matrix.is_null() {
            FT_Outline_Transform(&mut (*og).outline, matrix);
        }
        if !delta.is_null() {
            FT_Outline_Translate(&mut (*og).outline, (*delta).x, (*delta).y);
        }
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Glyph_Get_CBox(
    glyph: *mut FT_GlyphRec,
    bbox_mode: c_uint,
    acbox: *mut FT_BBox,
) {
    if acbox.is_null() {
        return;
    }
    *acbox = FT_BBox::default();
    if glyph.is_null() {
        return;
    }
    let b = &mut *acbox;
    if (*glyph).format == FT_GLYPH_FORMAT_BITMAP {
        let bg = &*(glyph as *mut FT_BitmapGlyphRec);
        b.xMin = (bg.left as c_long) << 6;
        b.yMax = (bg.top as c_long) << 6;
        b.xMax = b.xMin + ((bg.bitmap.width as c_long) << 6);
        b.yMin = b.yMax - ((bg.bitmap.rows as c_long) << 6);
    } else {
        let og = glyph as *mut FT_OutlineGlyphRec;
        FT_Outline_Get_CBox(&mut (*og).outline, acbox);
    }
    // FT_GLYPH_BBOX_GRIDFIT = 1, TRUNCATE = 2, PIXELS = 3 (UNSCALED/SUBPIXELS = 0: 26.6 as is).
    if bbox_mode == 1 || bbox_mode == 3 {
        b.xMin &= !63;
        b.yMin &= !63;
        b.xMax = (b.xMax + 63) & !63;
        b.yMax = (b.yMax + 63) & !63;
    }
    if bbox_mode == 2 || bbox_mode == 3 {
        b.xMin >>= 6;
        b.yMin >>= 6;
        b.xMax >>= 6;
        b.yMax >>= 6;
    }
}

// =========================================================================
// Transforms, Geometry & Math
// =========================================================================

#[no_mangle]
pub unsafe extern "C" fn FT_Set_Transform(
    face: *mut FT_FaceRec,
    matrix: *mut FT_Matrix,
    delta: *mut FT_Vector,
) {
    if face.is_null() {
        return;
    }
    let ctx = (*face).internal;
    if !ctx.is_null() {
        (*ctx).transform_matrix = if !matrix.is_null() { Some(*matrix) } else { None };
        (*ctx).transform_delta = if !delta.is_null() { Some(*delta) } else { None };
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Transform(
    face: *mut FT_FaceRec,
    matrix: *mut FT_Matrix,
    delta: *mut FT_Vector,
) {
    if face.is_null() {
        return;
    }
    let ctx = (*face).internal;
    if !ctx.is_null() {
        if !matrix.is_null() {
            *matrix = (*ctx).transform_matrix.unwrap_or(FT_Matrix { xx: 0x10000, xy: 0, yx: 0, yy: 0x10000 });
        }
        if !delta.is_null() {
            *delta = (*ctx).transform_delta.unwrap_or(FT_Vector { x: 0, y: 0 });
        }
    }
}

#[no_mangle]
pub extern "C" fn FT_MulFix(a: c_long, b: c_long) -> c_long {
    // FreeType's 64-bit `FT_MulFix`: (ab + 0x8000 - (ab < 0)) >> 16, i.e. round half away from
    // zero. Rounding half up instead was off by one on negative products (kerning, clip boxes).
    let p = (a as i64).wrapping_mul(b as i64);
    (p.wrapping_add(0x8000 - (p < 0) as i64) >> 16) as c_long
}

#[no_mangle]
pub unsafe extern "C" fn FT_Vector_Transform(vec: *mut FT_Vector, matrix: *const FT_Matrix) {
    if vec.is_null() || matrix.is_null() {
        return;
    }
    let x = (*vec).x;
    let y = (*vec).y;
    let xx = (*matrix).xx;
    let xy = (*matrix).xy;
    let yx = (*matrix).yx;
    let yy = (*matrix).yy;
    (*vec).x = ((x * xx + y * xy + 0x8000) >> 16) as c_long;
    (*vec).y = ((x * yx + y * yy + 0x8000) >> 16) as c_long;
}

// =========================================================================
// Library Version, Modules & Properties
// =========================================================================

#[no_mangle]
pub unsafe extern "C" fn FT_Library_Version(
    _library: *mut c_void,
    amajor: *mut c_int,
    aminor: *mut c_int,
    apatch: *mut c_int,
) {
    if !amajor.is_null() { *amajor = 2; }
    if !aminor.is_null() { *aminor = 13; }
    if !apatch.is_null() { *apatch = 2; }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Property_Set(
    _library: *mut c_void,
    _module_name: *const c_char,
    _property_name: *const c_char,
    _value: *const c_void,
) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Property_Get(
    _library: *mut c_void,
    _module_name: *const c_char,
    _property_name: *const c_char,
    _value: *mut c_void,
) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Library_SetLcdFilter(_library: *mut c_void, _filter: c_uint) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Library_SetLcdFilterWeights(
    _library: *mut c_void,
    _weights: *mut c_uchar,
) -> c_int {
    0
}

// =========================================================================
// Sizes & Strikes
// =========================================================================

/// A new, independent size object for `face` (FreeType: zero metrics until a size is set on it
/// while active). The face owns it until FT_Done_Size or FT_Done_Face.
#[no_mangle]
pub unsafe extern "C" fn FT_New_Size(face: *mut FT_FaceRec, asize: *mut *mut FT_SizeRec) -> c_int {
    if face.is_null() || (*face).internal.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    if asize.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let sz = Box::into_raw(Box::new(FT_SizeRec {
        face,
        generic: [0; 2],
        metrics: std::mem::zeroed(),
        internal: Box::into_raw(Box::new(SizeInternal { pixel_size: 0.0, pixel_size_x: 0.0 })) as *mut c_void,
    }));
    (*(*face).internal).extra_sizes.push(sz);
    *asize = sz;
    0
}

/// Release a size created by FT_New_Size; if it was active, the face falls back to its default
/// size (the one created with the face, which lives as long as the face).
#[no_mangle]
pub unsafe extern "C" fn FT_Done_Size(size: *mut FT_SizeRec) -> c_int {
    if size.is_null() {
        return 0x24; // FT_Err_Invalid_Size_Handle
    }
    let face = (*size).face;
    if face.is_null() || (*face).internal.is_null() {
        return 0x23;
    }
    let ctx = &mut *(*face).internal;
    if ptr::eq(size, &ctx.size_obj) {
        return 0;
    }
    let Some(pos) = ctx.extra_sizes.iter().position(|&p| ptr::eq(p, size)) else {
        return 0x24;
    };
    ctx.extra_sizes.swap_remove(pos);
    if ptr::eq((*face).size, size) {
        (*face).size = &mut ctx.size_obj;
    }
    free_size(size);
    0
}

unsafe fn free_size(size: *mut FT_SizeRec) {
    if !(*size).internal.is_null() {
        let _ = Box::from_raw((*size).internal as *mut SizeInternal);
    }
    let _ = Box::from_raw(size);
}

#[no_mangle]
pub unsafe extern "C" fn FT_Activate_Size(size: *mut FT_SizeRec) -> c_int {
    if size.is_null() {
        return 0x24; // FT_Err_Invalid_Size_Handle
    }
    let face = (*size).face;
    if face.is_null() {
        return 0x23;
    }
    (*face).size = size;
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Select_Size(_face: *mut FT_FaceRec, _strike_index: c_int) -> c_int {
    0
}

// =========================================================================
// Bitmap Operations & Emboldening (Cairo)
// =========================================================================

#[no_mangle]
pub unsafe extern "C" fn FT_Bitmap_New(abitmap: *mut FT_Bitmap) {
    if abitmap.is_null() {
        return;
    }
    *abitmap = FT_Bitmap {
        rows: 0,
        width: 0,
        pitch: 0,
        buffer: ptr::null_mut(),
        num_grays: 256,
        pixel_mode: FT_PIXEL_MODE_GRAY,
        palette_mode: 0,
        palette: ptr::null_mut(),
    };
}

#[no_mangle]
pub unsafe extern "C" fn FT_Bitmap_Done(
    _library: *mut c_void,
    bitmap: *mut FT_Bitmap,
) -> c_int {
    if !bitmap.is_null() && !(*bitmap).buffer.is_null() {
        free((*bitmap).buffer as *mut c_void);
        (*bitmap).buffer = ptr::null_mut();
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Bitmap_Convert(
    _library: *mut c_void,
    source: *const FT_Bitmap,
    target: *mut FT_Bitmap,
    alignment: c_int,
) -> c_int {
    if source.is_null() || target.is_null() {
        return 1;
    }
    let align = if alignment > 0 { alignment as usize } else { 1 };
    let src_w = (*source).width as usize;
    let src_h = (*source).rows as usize;

    if src_w == 0 || src_h == 0 {
        *target = FT_Bitmap {
            rows: 0,
            width: 0,
            pitch: 0,
            buffer: ptr::null_mut(),
            num_grays: 256,
            pixel_mode: FT_PIXEL_MODE_GRAY,
            palette_mode: 0,
            palette: ptr::null_mut(),
        };
        return 0;
    }

    let src_pitch = (*source).pitch.unsigned_abs() as usize;

    match (*source).pixel_mode {
        FT_PIXEL_MODE_MONO => {
            // Unpack 1-bit monochrome (1 bit/pixel) into 8-bit grayscale (0x00 or 0xFF)
            let target_pitch = ((src_w + align - 1) / align) * align;
            let target_len = target_pitch * src_h;
            let ptr = calloc(target_len, 1) as *mut u8;
            if ptr.is_null() {
                return 1;
            }
            if !(*source).buffer.is_null() {
                for y in 0..src_h {
                    let src_row = (*source).buffer.add(y * src_pitch);
                    let dst_row = ptr.add(y * target_pitch);
                    for x in 0..src_w {
                        let byte = *src_row.add(x / 8);
                        let bit = (byte >> (7 - (x % 8))) & 1;
                        *dst_row.add(x) = if bit != 0 { 0xFF } else { 0x00 };
                    }
                }
            }
            *target = FT_Bitmap {
                rows: (*source).rows,
                width: (*source).width,
                pitch: target_pitch as c_int,
                buffer: ptr,
                num_grays: 256,
                pixel_mode: FT_PIXEL_MODE_GRAY,
                palette_mode: 0,
                palette: ptr::null_mut(),
            };
            0
        }
        FT_PIXEL_MODE_BGRA => {
            // 4 bytes per pixel color bitmap
            let row_bytes = src_w * 4;
            let target_pitch = ((row_bytes + align - 1) / align) * align;
            let target_len = target_pitch * src_h;
            let ptr = calloc(target_len, 1) as *mut u8;
            if ptr.is_null() {
                return 1;
            }
            if !(*source).buffer.is_null() {
                for y in 0..src_h {
                    let s_offset = y * src_pitch;
                    let d_offset = y * target_pitch;
                    let copy_w = row_bytes.min(src_pitch);
                    ptr::copy_nonoverlapping((*source).buffer.add(s_offset), ptr.add(d_offset), copy_w);
                }
            }
            *target = FT_Bitmap {
                rows: (*source).rows,
                width: (*source).width,
                pitch: target_pitch as c_int,
                buffer: ptr,
                num_grays: (*source).num_grays,
                pixel_mode: FT_PIXEL_MODE_BGRA,
                palette_mode: 0,
                palette: ptr::null_mut(),
            };
            0
        }
        FT_PIXEL_MODE_GRAY2 | FT_PIXEL_MODE_GRAY4 => {
            // Unpack 2/4-bit gray into one byte per pixel; levels are kept (num_grays 4/16).
            let bits = if (*source).pixel_mode == FT_PIXEL_MODE_GRAY2 { 2 } else { 4 };
            let per_byte = 8 / bits;
            let target_pitch = ((src_w + align - 1) / align) * align;
            let ptr = calloc(target_pitch * src_h, 1) as *mut u8;
            if ptr.is_null() {
                return FT_ERR_OUT_OF_MEMORY;
            }
            if !(*source).buffer.is_null() {
                for y in 0..src_h {
                    let src_row = (*source).buffer.add(y * src_pitch);
                    let dst_row = ptr.add(y * target_pitch);
                    for x in 0..src_w {
                        let byte = *src_row.add(x / per_byte);
                        let shift = 8 - bits * (x % per_byte + 1);
                        *dst_row.add(x) = (byte >> shift) & ((1u8 << bits) - 1);
                    }
                }
            }
            *target = FT_Bitmap {
                rows: (*source).rows,
                width: (*source).width,
                pitch: target_pitch as c_int,
                buffer: ptr,
                num_grays: 1 << bits,
                pixel_mode: FT_PIXEL_MODE_GRAY,
                palette_mode: 0,
                palette: ptr::null_mut(),
            };
            0
        }
        _ => {
            // FT_PIXEL_MODE_GRAY or other 8-bit grayscale modes
            let target_pitch = ((src_w + align - 1) / align) * align;
            let target_len = target_pitch * src_h;
            let ptr = calloc(target_len, 1) as *mut u8;
            if ptr.is_null() {
                return 1;
            }
            if !(*source).buffer.is_null() {
                for y in 0..src_h {
                    let s_offset = y * src_pitch;
                    let d_offset = y * target_pitch;
                    let copy_w = src_w.min(src_pitch);
                    ptr::copy_nonoverlapping((*source).buffer.add(s_offset), ptr.add(d_offset), copy_w);
                }
            }
            *target = FT_Bitmap {
                rows: (*source).rows,
                width: (*source).width,
                pitch: target_pitch as c_int,
                buffer: ptr,
                num_grays: (*source).num_grays,
                pixel_mode: FT_PIXEL_MODE_GRAY,
                palette_mode: 0,
                palette: ptr::null_mut(),
            };
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Bitmap_Copy(
    library: *mut c_void,
    source: *const FT_Bitmap,
    target: *mut FT_Bitmap,
) -> c_int {
    FT_Bitmap_Convert(library, source, target, 1)
}

/// Synthetic bold for a loaded slot (Qt / Cairo when no bold face exists).
#[no_mangle]
pub unsafe extern "C" fn FT_GlyphSlot_Embolden(slot: *mut FT_GlyphSlotRec) {
    if slot.is_null() || (*slot).face.is_null() {
        return;
    }
    let s = &mut *slot;
    let face = &*s.face;
    if s.format != FT_GLYPH_FORMAT_OUTLINE {
        return;
    }
    let y_scale = if face.internal.is_null() {
        0x10000
    } else {
        (*active_size(s.face)).metrics.y_scale
    };
    // FreeType: strength = units_per_EM scaled to 26.6 pixels / 24.
    let strength = ft_mul_fix(face.units_per_EM as c_long, y_scale) / 24;
    if FT_Outline_EmboldenXY(&mut s.outline, strength, strength) != 0 {
        return;
    }
    if s.advance.x != 0 {
        s.advance.x += strength;
    }
    if s.advance.y != 0 {
        s.advance.y += strength;
    }
    s.metrics.width += strength;
    s.metrics.height += strength;
    s.metrics.horiAdvance += strength;
    s.metrics.vertAdvance += strength;
    s.metrics.horiBearingY += strength;
}

#[no_mangle]
pub unsafe extern "C" fn FT_GlyphSlot_Oblique(slot: *mut FT_GlyphSlotRec) {
    if slot.is_null() {
        return;
    }
    let matrix = FT_Matrix {
        xx: 0x10000,
        xy: 0x0366A,
        yx: 0,
        yy: 0x10000,
    };
    FT_Outline_Transform(&mut (*slot).outline, &matrix);
}

/// Reset a bitmap descriptor (FreeType `FT_Bitmap_Init`: every field zero, no buffer).
#[no_mangle]
pub unsafe extern "C" fn FT_Bitmap_Init(abitmap: *mut FT_Bitmap) {
    if abitmap.is_null() {
        return;
    }
    *abitmap = FT_Bitmap {
        rows: 0,
        width: 0,
        pitch: 0,
        buffer: ptr::null_mut(),
        num_grays: 0,
        pixel_mode: 0,
        palette_mode: 0,
        palette: ptr::null_mut(),
    };
}

/// The slot always owns its malloc'd bitmap in Honey, so there is nothing to copy.
#[no_mangle]
pub unsafe extern "C" fn FT_GlyphSlot_Own_Bitmap(slot: *mut FT_GlyphSlotRec) -> c_int {
    if slot.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    0
}

/// Synthetic bold for bitmaps (WebKit/Skia on bitmap glyphs), FreeType's exact algorithm: the
/// bitmap grows by `xStrength`/`yStrength` (26.6, rounded to whole pixels) to the right and top,
/// each pixel is summed with the `xstr` pixels on its left and OR-ed into the `ystr` rows above.
#[no_mangle]
pub unsafe extern "C" fn FT_Bitmap_Embolden(
    library: *mut c_void,
    bitmap: *mut FT_Bitmap,
    x_strength: c_long,
    y_strength: c_long,
) -> c_int {
    if bitmap.is_null() || (*bitmap).buffer.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let mut xstr = ((x_strength + 32) & !63) >> 6;
    let mut ystr = ((y_strength + 32) & !63) >> 6;
    if xstr == 0 && ystr == 0 {
        return 0;
    }
    if xstr < 0 || ystr < 0 {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let b = &mut *bitmap;
    match b.pixel_mode {
        FT_PIXEL_MODE_GRAY2 | FT_PIXEL_MODE_GRAY4 => {
            let mut tmp = std::mem::zeroed::<FT_Bitmap>();
            let error = FT_Bitmap_Convert(library, b, &mut tmp, 1);
            if error != 0 {
                return error;
            }
            FT_Bitmap_Done(library, b);
            *b = tmp;
        }
        FT_PIXEL_MODE_MONO => xstr = xstr.min(8),
        FT_PIXEL_MODE_LCD => xstr *= 3,
        FT_PIXEL_MODE_LCD_V => ystr *= 3,
        FT_PIXEL_MODE_BGRA => return 0, // FreeType does not embolden color glyphs.
        _ => {}
    }
    let (xstr, ystr) = (xstr as usize, ystr as usize);

    // ft_bitmap_assure_buffer: new rows are added at the top, new columns at the right.
    let width = b.width as usize;
    let rows = b.rows as usize;
    let pitch = b.pitch.unsigned_abs() as usize;
    let mono = b.pixel_mode == FT_PIXEL_MODE_MONO;
    let (bpp, new_pitch) = if mono { (1, (width + xstr + 7) >> 3) } else { (8, width + xstr) };
    if ystr > 0 || new_pitch > pitch {
        let len = (width * bpp + 7) >> 3;
        let Some(total) = (rows + ystr).checked_mul(new_pitch) else {
            return FT_ERR_ARRAY_TOO_LARGE;
        };
        let buffer = calloc(total.max(1), 1) as *mut u8;
        if buffer.is_null() {
            return FT_ERR_OUT_OF_MEMORY;
        }
        for r in 0..rows {
            // Positive pitch: rows go down, padding rows first; negative pitch: rows go up.
            let dst_row = if b.pitch > 0 { ystr + r } else { r };
            ptr::copy_nonoverlapping(b.buffer.add(r * pitch), buffer.add(dst_row * new_pitch), len);
        }
        free(b.buffer as *mut c_void);
        b.buffer = buffer;
        b.pitch = if b.pitch < 0 { -(new_pitch as c_int) } else { new_pitch as c_int };
    } else {
        // Same buffer: clear the padding bits the widened rows will expose.
        let bit_last = (width + xstr) * bpp;
        if bit_last < pitch * 8 {
            for r in 0..rows {
                let row = slice::from_raw_parts_mut(b.buffer.add(r * pitch), pitch);
                let first = bit_last >> 3;
                if bit_last & 7 != 0 {
                    row[first] &= 0xFFu8 << (8 - (bit_last & 7));
                    row[first + 1..].fill(0);
                } else {
                    row[first..].fill(0);
                }
            }
        }
    }

    let pitch = b.pitch.unsigned_abs() as usize;
    let max = if mono { 1 } else { (b.num_grays.max(2) - 1).min(255) as u16 };
    let data = slice::from_raw_parts_mut(b.buffer, pitch * (rows + ystr));
    for y in 0..rows {
        // Row `y` of the original glyph in memory order, top padding included for positive pitch.
        let base = if b.pitch > 0 { (y + ystr) * pitch } else { (rows - 1 - y) * pitch };
        for x in (0..pitch).rev() {
            let tmp = data[base + x];
            for i in 1..=xstr {
                if mono {
                    data[base + x] |= tmp >> i;
                    if x > 0 {
                        data[base + x] |= data[base + x - 1] << (8 - i);
                    }
                } else if x >= i {
                    let sum = data[base + x] as u16 + data[base + x - i] as u16;
                    if sum >= max {
                        data[base + x] = max as u8;
                        break;
                    }
                    data[base + x] = sum as u8;
                } else {
                    break;
                }
            }
        }
        for k in 1..=ystr {
            // The `ystr` rows visually above this one.
            let above = if b.pitch > 0 { base - k * pitch } else { base + k * pitch };
            for i in 0..pitch {
                data[above + i] |= data[base + i];
            }
        }
    }
    b.width += xstr as c_uint;
    b.rows += ystr as c_uint;
    0
}

/// FreeType `FT_Outline_Check`: contour end indices strictly increasing, last one closes the
/// point array; the empty outline is valid.
#[no_mangle]
pub unsafe extern "C" fn FT_Outline_Check(outline: *const FT_Outline) -> c_int {
    if outline.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let o = &*outline;
    let (n_points, n_contours) = (o.n_points as c_int, o.n_contours as c_int);
    if n_points == 0 && n_contours == 0 {
        return 0;
    }
    if n_points <= 0 || n_contours <= 0 || o.contours.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let mut end0: c_int = -1;
    for &end in slice::from_raw_parts(o.contours, n_contours as usize) {
        let end = end as c_int;
        if end <= end0 || end >= n_points {
            return FT_ERR_INVALID_ARGUMENT;
        }
        end0 = end;
    }
    if end0 != n_points - 1 {
        return FT_ERR_INVALID_ARGUMENT;
    }
    0
}

#[repr(C)]
pub struct FT_Size_RequestRec {
    pub type_: c_int,
    pub width: c_long,
    pub height: c_long,
    pub horiResolution: c_uint,
    pub vertResolution: c_uint,
}

const FT_SIZE_REQUEST_TYPE_NOMINAL: c_int = 0;
const FT_SIZE_REQUEST_TYPE_REAL_DIM: c_int = 1;
const FT_SIZE_REQUEST_TYPE_BBOX: c_int = 2;
const FT_SIZE_REQUEST_TYPE_CELL: c_int = 3;
const FT_SIZE_REQUEST_TYPE_SCALES: c_int = 4;

/// FreeType `FT_Request_Size` for scalable faces (`ft_request_metrics`): the request type selects
/// which font dimension is mapped to the requested size.
#[no_mangle]
pub unsafe extern "C" fn FT_Request_Size(face: *mut FT_FaceRec, req: *const FT_Size_RequestRec) -> c_int {
    if face.is_null() || (*face).internal.is_null() {
        return FT_ERR_INVALID_HANDLE;
    }
    if req.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let r = &*req;
    if r.width < 0 || r.height < 0 || !(0..=FT_SIZE_REQUEST_TYPE_SCALES).contains(&r.type_) {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let f = &*face;
    let upem = f.units_per_EM.max(1) as c_long;
    let (x_scale, y_scale, scaled_w, scaled_h);
    if r.type_ == FT_SIZE_REQUEST_TYPE_SCALES {
        let xs = if r.width != 0 { r.width } else { r.height };
        let ys = if r.height != 0 { r.height } else { r.width };
        x_scale = xs;
        y_scale = ys;
        scaled_w = ft_mul_fix(upem, xs);
        scaled_h = ft_mul_fix(upem, ys);
    } else {
        let real_h = f.ascender as c_long - f.descender as c_long;
        let (w, h) = match r.type_ {
            FT_SIZE_REQUEST_TYPE_NOMINAL => (upem, upem),
            FT_SIZE_REQUEST_TYPE_REAL_DIM => (real_h, real_h),
            FT_SIZE_REQUEST_TYPE_BBOX => (f.bbox.xMax - f.bbox.xMin, f.bbox.yMax - f.bbox.yMin),
            FT_SIZE_REQUEST_TYPE_CELL => (f.max_advance_width as c_long, real_h),
            _ => (upem, upem),
        };
        let (w, h) = (w.abs().max(1), h.abs().max(1));
        let mut sw = if r.horiResolution != 0 { (r.width * r.horiResolution as c_long + 36) / 72 } else { r.width };
        let mut sh = if r.vertResolution != 0 { (r.height * r.vertResolution as c_long + 36) / 72 } else { r.height };
        let (mut xs, mut ys);
        if r.width != 0 {
            xs = ft_div_fix(sw, w);
            if r.height != 0 {
                ys = ft_div_fix(sh, h);
                if r.type_ == FT_SIZE_REQUEST_TYPE_CELL {
                    if ys > xs {
                        ys = xs;
                    } else {
                        xs = ys;
                    }
                }
            } else {
                ys = xs;
                sh = (sw as i64 * h as i64 / w as i64) as c_long;
            }
        } else {
            ys = ft_div_fix(sh, h);
            xs = ys;
            sw = (sh as i64 * w as i64 / h as i64) as c_long;
        }
        if r.type_ != FT_SIZE_REQUEST_TYPE_NOMINAL {
            sw = ft_mul_fix(upem, xs);
            sh = ft_mul_fix(upem, ys);
        }
        x_scale = xs;
        y_scale = ys;
        scaled_w = sw;
        scaled_h = sh;
    }
    if x_scale <= 0 || y_scale <= 0 {
        return 0x17; // FT_Err_Invalid_Pixel_Size
    }
    apply_scales(face, x_scale, y_scale, scaled_w, scaled_h)
}

/// FreeType built without FT_CONFIG_OPTION_ERROR_STRINGS (Fedora, Debian) returns NULL.
#[no_mangle]
pub extern "C" fn FT_Error_String(_error_code: c_int) -> *const c_char {
    ptr::null()
}

/// Weight vectors exist only for Adobe Multiple Master Type 1 fonts, which Honey does not load:
/// FreeType answers FT_Err_Invalid_Argument for every other format (Ghostscript probes this).
#[no_mangle]
pub unsafe extern "C" fn FT_Get_MM_WeightVector(
    face: *mut FT_FaceRec,
    _len: *mut c_uint,
    _weightvector: *mut c_long,
) -> c_int {
    if face.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    FT_ERR_INVALID_ARGUMENT
}

#[no_mangle]
pub unsafe extern "C" fn FT_Set_MM_WeightVector(
    face: *mut FT_FaceRec,
    _len: c_uint,
    _weightvector: *const c_long,
) -> c_int {
    if face.is_null() {
        return 0x23;
    }
    FT_ERR_INVALID_ARGUMENT
}

/// Design coordinates of Adobe Multiple Master Type 1 fonts only; TrueType and CFF variations go
/// through FT_Set_Var_Design_Coordinates. QtWebEngine imports it and is linked with `-z now`, so
/// the symbol must exist for its applications to start.
#[no_mangle]
pub unsafe extern "C" fn FT_Set_MM_Design_Coordinates(
    face: *mut FT_FaceRec,
    _num_coords: c_uint,
    _coords: *const c_long,
) -> c_int {
    if face.is_null() {
        return 0x23; // FT_Err_Invalid_Face_Handle
    }
    FT_ERR_INVALID_ARGUMENT
}

/// Format of the `cmap` subtable behind `charmap` (4, 12, ...), -1 when there is none. Honey's
/// Unicode charmap reports its own platform/encoding record, falling back to the subtable that
/// actually serves Unicode lookups.
#[no_mangle]
pub unsafe extern "C" fn FT_Get_CMap_Format(charmap: *mut FT_CharMapRec) -> c_long {
    if charmap.is_null() || (*charmap).face.is_null() || (*(*charmap).face).internal.is_null() {
        return -1;
    }
    let Some(hf) = ctx_face((*(*charmap).face).internal) else {
        return -1;
    };
    let Some(cmap) = hf.table_data(*b"cmap") else {
        return -1;
    };
    let rd16 = |o: usize| cmap.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let rd32 = |o: usize| cmap.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let n = rd16(2).unwrap_or(0) as usize;
    let format_of = |platform: u16, encoding: u16| -> Option<c_long> {
        (0..n).find_map(|i| {
            let rec = 4 + i * 8;
            if rd16(rec)? != platform || rd16(rec + 2)? != encoding {
                return None;
            }
            rd16(rd32(rec + 4)? as usize).map(|f| f as c_long)
        })
    };
    let own = (*charmap).platform_id;
    let enc = (*charmap).encoding_id;
    format_of(own, enc)
        .or_else(|| [(3, 10), (0, 4), (0, 6), (0, 3), (3, 1), (0, 1), (0, 0)].iter().find_map(|&(p, e)| format_of(p, e)))
        .unwrap_or(-1)
}

// =========================================================================
// Stroker (Pillow, libaribcaption, poppler-style clients)
// =========================================================================

/// Point/tag/contour arrays of one stroker border.
#[derive(Default, Clone)]
struct StrokeBorder {
    points: Vec<FT_Vector>,
    tags: Vec<c_char>,
    contours: Vec<c_short>,
}

/// `FT_Stroker` handle. Borders are built by offsetting every closed contour by the stroke radius
/// on each side (mitre joins), which is exact for the closed outlines glyphs are made of.
pub struct HoneyStroker {
    radius: c_long,
    line_cap: c_int,
    line_join: c_int,
    miter_limit: c_long,
    /// Index 0: FT_STROKER_BORDER_LEFT, index 1: FT_STROKER_BORDER_RIGHT.
    borders: [StrokeBorder; 2],
}

const FT_STROKER_BORDER_LEFT: c_int = 0;
const FT_STROKER_BORDER_RIGHT: c_int = 1;

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_New(_library: *mut c_void, astroker: *mut *mut HoneyStroker) -> c_int {
    if astroker.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    *astroker = Box::into_raw(Box::new(HoneyStroker {
        radius: 0,
        line_cap: 0,
        line_join: 0,
        miter_limit: 0x10000,
        borders: [StrokeBorder::default(), StrokeBorder::default()],
    }));
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_Set(
    stroker: *mut HoneyStroker,
    radius: c_long,
    line_cap: c_int,
    line_join: c_int,
    miter_limit: c_long,
) {
    if stroker.is_null() {
        return;
    }
    let st = &mut *stroker;
    st.radius = radius;
    st.line_cap = line_cap;
    st.line_join = line_join;
    st.miter_limit = miter_limit.max(0x10000);
    st.borders = [StrokeBorder::default(), StrokeBorder::default()];
}

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_Rewind(stroker: *mut HoneyStroker) {
    if !stroker.is_null() {
        (*stroker).borders = [StrokeBorder::default(), StrokeBorder::default()];
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_Done(stroker: *mut HoneyStroker) {
    if !stroker.is_null() {
        let _ = Box::from_raw(stroker);
    }
}

/// FT_Outline_GetInsideBorder: the side the ink lies on (right for TrueType orientation).
#[no_mangle]
pub unsafe extern "C" fn FT_Outline_GetInsideBorder(outline: *mut FT_Outline) -> c_int {
    if outline.is_null() || outline_signed_area(&*outline) <= 0 {
        FT_STROKER_BORDER_RIGHT
    } else {
        FT_STROKER_BORDER_LEFT
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Outline_GetOutsideBorder(outline: *mut FT_Outline) -> c_int {
    1 - FT_Outline_GetInsideBorder(outline)
}

const FT_STROKER_LINEJOIN_ROUND: c_int = 0;
const FT_STROKER_LINEJOIN_BEVEL: c_int = 1;

/// Offset every closed contour of `o` by `distance` (26.6, positive = away from the ink) into a
/// border. Corners where the offset edges separate get the stroker's join: round (conic arcs of at
/// most 90 degrees, like FreeType), bevel, or mitre up to `miter_limit` (16.16 ratio). Where the
/// offset edges overlap they meet at their intersection. `reverse` flips each contour so the two
/// borders of a stroke wind in opposite directions.
unsafe fn stroke_border(
    o: &FT_Outline,
    distance: f64,
    join: c_int,
    miter_limit: c_long,
    reverse: bool,
) -> Result<StrokeBorder, c_int> {
    let n_points = o.n_points.max(0) as usize;
    let n_contours = o.n_contours.max(0) as usize;
    let src = slice::from_raw_parts(o.points, n_points);
    let src_tags = slice::from_raw_parts(o.tags, n_points);
    let ends = slice::from_raw_parts(o.contours, n_contours);
    let area = outline_signed_area(o);
    // Same convention as offset_outline: outward normal of direction u is sign * (-u.y, u.x).
    let sign: f64 = if area < 0 { 1.0 } else { -1.0 };
    let unit = |ax: f64, ay: f64| -> Option<(f64, f64)> {
        let len = ax.hypot(ay);
        (len > 1e-9).then(|| (ax / len, ay / len))
    };
    let normal = |u: (f64, f64)| (sign * -u.1, sign * u.0);
    let limit = (miter_limit.max(0x10000) as f64) / 65536.0;

    let mut out = StrokeBorder::default();
    let mut first = 0usize;
    for &end in ends {
        let last = end as usize;
        if last < first || last >= n_points {
            return Err(FT_ERR_INVALID_OUTLINE);
        }
        let (orig, tags) = expand_stroke_contour(&src[first..=last], &src_tags[first..=last]);
        let n = orig.len();
        let mut pts: Vec<(f64, f64)> = Vec::with_capacity(n + 8);
        let mut tg: Vec<c_char> = Vec::with_capacity(n + 8);
        for k in 0..n {
            let cur = orig[k];
            let neighbour = |dir: isize| {
                (1..n).find_map(|step| {
                    let idx = (k as isize + dir * step as isize).rem_euclid(n as isize) as usize;
                    let p = orig[idx];
                    if dir < 0 { unit(cur.0 - p.0, cur.1 - p.1) } else { unit(p.0 - cur.0, p.1 - cur.1) }
                })
            };
            let (Some(i), Some(u)) = (neighbour(-1), neighbour(1)) else {
                pts.push(cur);
                tg.push(tags[k]);
                continue;
            };
            let dot = (i.0 * u.0 + i.1 * u.1).clamp(-1.0, 1.0);
            let (n1, n2) = (normal(i), normal(u));
            let a = (cur.0 + distance * n1.0, cur.1 + distance * n1.1);
            let b = (cur.0 + distance * n2.0, cur.1 + distance * n2.1);
            // The offset edges separate (outer corner) when the gap A->B points forward along i.
            let outer = (b.0 - a.0) * i.0 + (b.1 - a.1) * i.1 > 1e-9;
            let theta = dot.acos();
            // Inner corner (ft_stroker_inside): the offset edges meet at their intersection only
            // between two lines long enough to reach it and below a ~179 degree turn; otherwise
            // FreeType joins them with a straight line, leaving a small loop that nonzero fill inks.
            let on_curve = tags[k] & 1 != 0 && theta >= 0.02 && dot >= -0.9999;
            if on_curve && !outer {
                let (pi, ni) = ((k + n - 1) % n, (k + 1) % n);
                let half = theta / 2.0;
                let min_len = distance.abs() * half.tan();
                let lin = (cur.0 - orig[pi].0).hypot(cur.1 - orig[pi].1);
                let lout = (orig[ni].0 - cur.0).hypot(orig[ni].1 - cur.1);
                let intersect = tags[pi] & 1 != 0
                    && tags[ni] & 1 != 0
                    && half <= 89.6_f64.to_radians()
                    && min_len > 0.0
                    && lin >= min_len
                    && lout >= min_len;
                if !intersect {
                    pts.push(a);
                    tg.push(1);
                    pts.push(b);
                    tg.push(1);
                    continue;
                }
            }
            if !on_curve || !outer {
                if dot > -0.9375 {
                    let q = 1.0 + dot;
                    pts.push((cur.0 + distance * (n1.0 + n2.0) / q, cur.1 + distance * (n1.1 + n2.1) / q));
                } else {
                    pts.push(cur);
                }
                tg.push(tags[k]);
                continue;
            }
            let mitre_ratio = 1.0 / (theta / 2.0).cos();
            match join {
                FT_STROKER_LINEJOIN_ROUND => {
                    pts.push(a);
                    tg.push(1);
                    let segments = (theta / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
                    let sin_t = theta.sin().max(1e-12);
                    let dir_at = |t: f64| {
                        let (w1, w2) = (((1.0 - t) * theta).sin() / sin_t, (t * theta).sin() / sin_t);
                        (w1 * n1.0 + w2 * n2.0, w1 * n1.1 + w2 * n2.1)
                    };
                    let half = theta / segments as f64 / 2.0;
                    for sgm in 0..segments {
                        let mid = dir_at((sgm as f64 + 0.5) / segments as f64);
                        let endp = dir_at((sgm + 1) as f64 / segments as f64);
                        let r = distance / half.cos();
                        pts.push((cur.0 + r * mid.0, cur.1 + r * mid.1));
                        tg.push(0); // conic control on the tangent intersection
                        pts.push((cur.0 + distance * endp.0, cur.1 + distance * endp.1));
                        tg.push(1);
                    }
                }
                FT_STROKER_LINEJOIN_BEVEL => {
                    pts.push(a);
                    tg.push(1);
                    pts.push(b);
                    tg.push(1);
                }
                _ if mitre_ratio <= limit => {
                    let q = 1.0 + dot;
                    pts.push((cur.0 + distance * (n1.0 + n2.0) / q, cur.1 + distance * (n1.1 + n2.1) / q));
                    tg.push(1);
                }
                _ => {
                    pts.push(a);
                    tg.push(1);
                    pts.push(b);
                    tg.push(1);
                }
            }
        }
        if reverse {
            pts.reverse();
            tg.reverse();
        }
        out.points.extend(pts.iter().map(|p| FT_Vector { x: p.0.round() as c_long, y: p.1.round() as c_long }));
        out.tags.extend(tg);
        let Ok(end_idx) = c_short::try_from(out.points.len() - 1) else {
            return Err(FT_ERR_ARRAY_TOO_LARGE);
        };
        out.contours.push(end_idx);
        first = last + 1;
    }
    Ok(out)
}

/// Rewrite one closed contour with explicit on-curve points (implicit TrueType conic midpoints,
/// off-curve starts) and split every conic turning more than 30 degrees and every cubic turning
/// more than 22.5 degrees, like FreeType's stroker, so that offsetting control points along the
/// tangent normals stays close to the true parallel curve on tight bowls.
fn expand_stroke_contour(src: &[FT_Vector], src_tags: &[c_char]) -> (Vec<(f64, f64)>, Vec<c_char>) {
    let n = src.len();
    let mut pts = Vec::with_capacity(n * 2);
    let mut tg = Vec::with_capacity(n * 2);
    if n == 0 {
        return (pts, tg);
    }
    let mid = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let raw: Vec<((f64, f64), c_char)> =
        src.iter().zip(src_tags).map(|(p, t)| ((p.x as f64, p.y as f64), t & 3)).collect();
    let seq: Vec<((f64, f64), c_char)> = match raw.iter().position(|e| e.1 & 1 != 0) {
        Some(s) => (0..n).map(|i| raw[(s + i) % n]).collect(),
        None => std::iter::once((mid(raw[n - 1].0, raw[0].0), 1)).chain(raw.iter().copied()).collect(),
    };
    let len = seq.len();
    let at = |i: usize| if i >= len { seq[0] } else { seq[i] };
    let mut cur = seq[0].0;
    pts.push(cur);
    tg.push(1);
    let mut i = 1;
    while i <= len {
        let (p, t) = at(i);
        if i == len && t & 1 != 0 {
            break; // closing point coincides with the start
        }
        if t & 1 != 0 {
            pts.push(p);
            tg.push(1);
            cur = p;
            i += 1;
        } else if t == 0 {
            let (nx, nt) = at(i + 1);
            let (end, step) = if nt == 0 && i + 1 <= len { (mid(p, nx), 1) } else { (nx, 2) };
            push_conic(&mut pts, &mut tg, cur, p, end, 0);
            cur = end;
            i += step;
        } else {
            let (c2, end) = (at(i + 1).0, at(i + 2).0);
            push_cubic(&mut pts, &mut tg, cur, p, c2, end, 0);
            cur = end;
            i += 3;
        }
    }
    // The last segment ended on the start point: drop the duplicate so the contour closes on it.
    if pts.len() > 1 && tg.last() == Some(&1) && pts.last() == Some(&seq[0].0) {
        pts.pop();
        tg.pop();
    }
    (pts, tg)
}

fn turn_angle(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la, lb) = (a.0.hypot(a.1), b.0.hypot(b.1));
    if la < 1e-9 || lb < 1e-9 {
        return 0.0;
    }
    ((a.0 * b.0 + a.1 * b.1) / (la * lb)).clamp(-1.0, 1.0).acos()
}

fn push_conic(pts: &mut Vec<(f64, f64)>, tg: &mut Vec<c_char>, p0: (f64, f64), c: (f64, f64), p2: (f64, f64), depth: u32) {
    let ang = turn_angle((c.0 - p0.0, c.1 - p0.1), (p2.0 - c.0, p2.1 - c.1));
    if depth < 6 && ang > std::f64::consts::PI / 6.0 {
        let q0 = ((p0.0 + c.0) / 2.0, (p0.1 + c.1) / 2.0);
        let q1 = ((c.0 + p2.0) / 2.0, (c.1 + p2.1) / 2.0);
        let m = ((q0.0 + q1.0) / 2.0, (q0.1 + q1.1) / 2.0);
        push_conic(pts, tg, p0, q0, m, depth + 1);
        push_conic(pts, tg, m, q1, p2, depth + 1);
        return;
    }
    pts.push(c);
    tg.push(0);
    pts.push(p2);
    tg.push(1);
}

#[allow(clippy::too_many_arguments)]
fn push_cubic(
    pts: &mut Vec<(f64, f64)>,
    tg: &mut Vec<c_char>,
    p0: (f64, f64),
    c1: (f64, f64),
    c2: (f64, f64),
    p3: (f64, f64),
    depth: u32,
) {
    let d0 = (c1.0 - p0.0, c1.1 - p0.1);
    let d1 = (c2.0 - c1.0, c2.1 - c1.1);
    let d2 = (p3.0 - c2.0, p3.1 - c2.1);
    let ang = turn_angle(d0, d1) + turn_angle(d1, d2);
    if depth < 6 && ang > std::f64::consts::PI / 8.0 {
        let m = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let (a, b, c) = (m(p0, c1), m(c1, c2), m(c2, p3));
        let (ab, bc) = (m(a, b), m(b, c));
        let mm = m(ab, bc);
        push_cubic(pts, tg, p0, a, ab, mm, depth + 1);
        push_cubic(pts, tg, mm, bc, c, p3, depth + 1);
        return;
    }
    pts.push(c1);
    tg.push(2);
    pts.push(c2);
    tg.push(2);
    pts.push(p3);
    tg.push(1);
}

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_ParseOutline(
    stroker: *mut HoneyStroker,
    outline: *mut FT_Outline,
    opened: c_uchar,
) -> c_int {
    if stroker.is_null() || outline.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    if opened != 0 {
        // Caps on open sub-paths are not produced by glyph outlines; not supported.
        return FT_ERR_UNIMPLEMENTED_FEATURE;
    }
    let st = &mut *stroker;
    st.borders = [StrokeBorder::default(), StrokeBorder::default()];
    let o = &*outline;
    if FT_Outline_Check(o) != 0 {
        return FT_ERR_INVALID_OUTLINE;
    }
    if o.n_points == 0 {
        return 0;
    }
    let r = st.radius as f64;
    // offset_outline moves edges away from the ink for positive distances.
    let outside = FT_Outline_GetOutsideBorder(outline);
    let (left_d, right_d) = if outside == FT_STROKER_BORDER_LEFT { (r, -r) } else { (-r, r) };
    // FreeType closes the right border reversed, so left + right fill the stroke band.
    let left = match stroke_border(o, left_d, st.line_join, st.miter_limit, false) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let right = match stroke_border(o, right_d, st.line_join, st.miter_limit, true) {
        Ok(b) => b,
        Err(e) => return e,
    };
    st.borders = [left, right];
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_GetBorderCounts(
    stroker: *mut HoneyStroker,
    border: c_int,
    anum_points: *mut c_uint,
    anum_contours: *mut c_uint,
) -> c_int {
    if stroker.is_null() || !(0..=1).contains(&border) {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let b = &(*stroker).borders[border as usize];
    if !anum_points.is_null() {
        *anum_points = b.points.len() as c_uint;
    }
    if !anum_contours.is_null() {
        *anum_contours = b.contours.len() as c_uint;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_GetCounts(
    stroker: *mut HoneyStroker,
    anum_points: *mut c_uint,
    anum_contours: *mut c_uint,
) -> c_int {
    if stroker.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let bs = &(*stroker).borders;
    if !anum_points.is_null() {
        *anum_points = (bs[0].points.len() + bs[1].points.len()) as c_uint;
    }
    if !anum_contours.is_null() {
        *anum_contours = (bs[0].contours.len() + bs[1].contours.len()) as c_uint;
    }
    0
}

/// Append a border to `outline`, whose arrays the caller sized with the counts above.
#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_ExportBorder(stroker: *mut HoneyStroker, border: c_int, outline: *mut FT_Outline) {
    if stroker.is_null() || outline.is_null() || !(0..=1).contains(&border) {
        return;
    }
    let b = &(*stroker).borders[border as usize];
    let o = &mut *outline;
    let base_points = o.n_points.max(0) as usize;
    let base_contours = o.n_contours.max(0) as usize;
    let (Ok(n_points), Ok(n_contours)) = (
        c_short::try_from(base_points + b.points.len()),
        c_short::try_from(base_contours + b.contours.len()),
    ) else {
        return;
    };
    if b.points.is_empty() || o.points.is_null() || o.tags.is_null() || o.contours.is_null() {
        return;
    }
    ptr::copy_nonoverlapping(b.points.as_ptr(), o.points.add(base_points), b.points.len());
    ptr::copy_nonoverlapping(b.tags.as_ptr(), o.tags.add(base_points), b.tags.len());
    for (k, &end) in b.contours.iter().enumerate() {
        *o.contours.add(base_contours + k) = (end as usize + base_points) as c_short;
    }
    o.n_points = n_points;
    o.n_contours = n_contours;
}

#[no_mangle]
pub unsafe extern "C" fn FT_Stroker_Export(stroker: *mut HoneyStroker, outline: *mut FT_Outline) {
    FT_Stroker_ExportBorder(stroker, FT_STROKER_BORDER_LEFT, outline);
    FT_Stroker_ExportBorder(stroker, FT_STROKER_BORDER_RIGHT, outline);
}

/// Shared body of FT_Glyph_Stroke / FT_Glyph_StrokeBorder: `border` None strokes both sides.
unsafe fn glyph_stroke(
    pglyph: *mut *mut FT_GlyphRec,
    stroker: *mut HoneyStroker,
    border: Option<bool>,
    destroy: c_uchar,
) -> c_int {
    if pglyph.is_null() || stroker.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let glyph = *pglyph;
    if glyph.is_null() || (*glyph).format != FT_GLYPH_FORMAT_OUTLINE {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let px_size = (*(glyph as *mut FT_OutlineGlyphRec)).px_size;
    let source = &mut (*(glyph as *mut FT_OutlineGlyphRec)).outline;
    let error = FT_Stroker_ParseOutline(stroker, source, 0);
    if error != 0 {
        return error;
    }
    let st = &*stroker;
    let selected: Vec<&StrokeBorder> = match border {
        None => st.borders.iter().collect(),
        Some(inside) => {
            let outside = FT_Outline_GetOutsideBorder(source);
            let idx = if inside { 1 - outside } else { outside };
            vec![&st.borders[idx as usize]]
        }
    };
    let n_points: usize = selected.iter().map(|b| b.points.len()).sum();
    let n_contours: usize = selected.iter().map(|b| b.contours.len()).sum();
    if c_short::try_from(n_points).is_err() || c_short::try_from(n_contours).is_err() {
        return FT_ERR_ARRAY_TOO_LARGE;
    }
    let points = calloc(n_points.max(1), std::mem::size_of::<FT_Vector>()) as *mut FT_Vector;
    let tags = calloc(n_points.max(1), 1) as *mut c_char;
    let contours = calloc(n_contours.max(1), std::mem::size_of::<c_short>()) as *mut c_short;
    if points.is_null() || tags.is_null() || contours.is_null() {
        free(points as *mut c_void);
        free(tags as *mut c_void);
        free(contours as *mut c_void);
        return FT_ERR_OUT_OF_MEMORY;
    }
    let mut out = FT_Outline { n_contours: 0, n_points: 0, points, tags, contours, flags: source.flags | FT_OUTLINE_OWNER };
    for (k, _) in selected.iter().enumerate() {
        let idx = match border {
            None => k as c_int,
            Some(inside) => {
                let outside = FT_Outline_GetOutsideBorder(source);
                if inside { 1 - outside } else { outside }
            }
        };
        FT_Stroker_ExportBorder(stroker, idx, &mut out);
    }
    let library = (*glyph).library;
    let stroked = FT_OutlineGlyphRec { root: ptr::read(&*glyph), outline: out, px_size };
    if destroy != 0 {
        FT_Done_Glyph(glyph);
    }
    *pglyph = new_glyph_object(library, stroked);
    if (*pglyph).is_null() { FT_ERR_OUT_OF_MEMORY } else { 0 }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Glyph_Stroke(pglyph: *mut *mut FT_GlyphRec, stroker: *mut HoneyStroker, destroy: c_uchar) -> c_int {
    glyph_stroke(pglyph, stroker, None, destroy)
}

#[no_mangle]
pub unsafe extern "C" fn FT_Glyph_StrokeBorder(
    pglyph: *mut *mut FT_GlyphRec,
    stroker: *mut HoneyStroker,
    inside: c_uchar,
    destroy: c_uchar,
) -> c_int {
    glyph_stroke(pglyph, stroker, Some(inside != 0), destroy)
}

// =========================================================================
// Multiple Masters & Variable Fonts (OpenType fvar / gvar / HVAR)
// =========================================================================

#[repr(C)]
pub struct FT_Var_Axis {
    pub name: *mut c_char,
    pub minimum: c_long,
    pub def: c_long,
    pub maximum: c_long,
    pub tag: c_ulong,
    pub strid: c_uint,
}

#[repr(C)]
pub struct FT_Var_Named_Style {
    pub coords: *mut c_long,
    pub strid: c_uint,
    pub psid: c_uint,
}

#[repr(C)]
pub struct FT_MM_Var {
    pub num_axis: c_uint,
    pub num_designs: c_uint,
    pub num_namedstyles: c_uint,
    pub axis: *mut FT_Var_Axis,
    pub namedstyle: *mut FT_Var_Named_Style,
}

const FT_ERR_INVALID_ARGUMENT: c_int = 6;

fn to_fixed(v: f32) -> c_long {
    (v as f64 * 65536.0).round() as c_long
}

fn tag_to_ulong(t: [u8; 4]) -> c_ulong {
    u32::from_be_bytes(t) as c_ulong
}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// Current design coordinates of every axis (defaults for axes not explicitly set).
unsafe fn current_design_coords(ctx: *const FaceContext, axes: &[honey_core::VariationAxis]) -> Vec<f32> {
    axes.iter()
        .map(|a| {
            (*ctx)
                .var_coords
                .iter()
                .find(|(t, _)| *t == a.tag)
                .map(|&(_, v)| v)
                .unwrap_or(a.default)
        })
        .collect()
}

/// Static fvar data of a face (axes, named instances), or None for static fonts.
unsafe fn face_fvar(face: *mut FT_FaceRec) -> Option<(*mut FaceContext, Vec<honey_core::VariationAxis>, Vec<honey_core::NamedInstance>, Vec<Option<String>>)> {
    if face.is_null() || (*face).internal.is_null() {
        return None;
    }
    let ctx = (*face).internal;
    let data: &[u8] = &(&(*ctx).font_data)[..];
    let hf = HoneyFace::from_slice(data, (*ctx).actual_face_index).ok()?;
    let axes = hf.variation_axes();
    if axes.is_empty() {
        return None;
    }
    let names = axes.iter().map(|a| hf.name_string(a.name_id)).collect();
    Some((ctx, axes, hf.named_instances(), names))
}

/// Allocates one malloc block (header, axis flags, axes, styles, coords, names) so both
/// FT_Done_MM_Var and a plain free() (legacy fontconfig) release it correctly.
#[no_mangle]
pub unsafe extern "C" fn FT_Get_MM_Var(face: *mut FT_FaceRec, amaster: *mut *mut FT_MM_Var) -> c_int {
    if amaster.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    *amaster = ptr::null_mut();
    let Some((_, axes, instances, names)) = face_fvar(face) else {
        return FT_ERR_INVALID_ARGUMENT;
    };
    let na = axes.len();
    let ni = instances.len();
    let name_bytes: Vec<Vec<u8>> = axes
        .iter()
        .zip(&names)
        .map(|(a, n)| {
            let mut v = n.clone().map(|s| s.into_bytes()).unwrap_or_else(|| a.tag.to_vec());
            v.retain(|&c| c != 0);
            v.push(0);
            v
        })
        .collect();

    let off_flags = align8(std::mem::size_of::<FT_MM_Var>());
    let off_axes = align8(off_flags + na * 4);
    let off_styles = align8(off_axes + na * std::mem::size_of::<FT_Var_Axis>());
    let off_coords = align8(off_styles + ni * std::mem::size_of::<FT_Var_Named_Style>());
    let off_names = align8(off_coords + ni * na * std::mem::size_of::<c_long>());
    let total = off_names + name_bytes.iter().map(Vec::len).sum::<usize>();

    let base = calloc(total, 1) as *mut u8;
    if base.is_null() {
        return 0x40; // FT_Err_Out_Of_Memory
    }
    let mm = base as *mut FT_MM_Var;
    let flags = base.add(off_flags) as *mut c_uint;
    let axis_arr = base.add(off_axes) as *mut FT_Var_Axis;
    let style_arr = base.add(off_styles) as *mut FT_Var_Named_Style;
    let coords = base.add(off_coords) as *mut c_long;
    let mut name_ptr = base.add(off_names);

    for (i, a) in axes.iter().enumerate() {
        ptr::copy_nonoverlapping(name_bytes[i].as_ptr(), name_ptr, name_bytes[i].len());
        *flags.add(i) = a.flags as c_uint;
        axis_arr.add(i).write(FT_Var_Axis {
            name: name_ptr as *mut c_char,
            minimum: to_fixed(a.min),
            def: to_fixed(a.default),
            maximum: to_fixed(a.max),
            tag: tag_to_ulong(a.tag),
            strid: a.name_id as c_uint,
        });
        name_ptr = name_ptr.add(name_bytes[i].len());
    }
    for (i, inst) in instances.iter().enumerate() {
        let c = coords.add(i * na);
        for (k, &v) in inst.coords.iter().take(na).enumerate() {
            *c.add(k) = to_fixed(v);
        }
        style_arr.add(i).write(FT_Var_Named_Style {
            coords: c,
            strid: inst.subfamily_name_id as c_uint,
            psid: inst.postscript_name_id.map_or(0xFFFF, |p| p as c_uint),
        });
    }
    mm.write(FT_MM_Var {
        num_axis: na as c_uint,
        num_designs: c_uint::MAX, // unused for OpenType variations (FreeType sets ~0)
        num_namedstyles: ni as c_uint,
        axis: axis_arr,
        namedstyle: style_arr,
    });
    *amaster = mm;
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Done_MM_Var(_library: *mut c_void, amaster: *mut FT_MM_Var) -> c_int {
    if !amaster.is_null() {
        free(amaster as *mut c_void);
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Var_Axis_Flags(
    master: *mut FT_MM_Var,
    axis_index: c_uint,
    flags: *mut c_uint,
) -> c_int {
    if master.is_null() || flags.is_null() || axis_index >= (*master).num_axis {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let off_flags = align8(std::mem::size_of::<FT_MM_Var>());
    *flags = *((master as *mut u8).add(off_flags) as *const c_uint).add(axis_index as usize);
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Set_Var_Design_Coordinates(
    face: *mut FT_FaceRec,
    num_coords: c_uint,
    coords: *const c_long,
) -> c_int {
    let Some((ctx, axes, _, _)) = face_fvar(face) else {
        return FT_ERR_INVALID_ARGUMENT;
    };
    if num_coords > 0 && coords.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let given = slice::from_raw_parts(coords, (num_coords as usize).min(axes.len()));
    (*ctx).var_coords = axes
        .iter()
        .enumerate()
        .map(|(i, a)| {
            // FreeType keeps the requested design value (FT_Get_Var_Design_Coordinates and the
            // PostScript name report it); only the normalized coordinate is clamped.
            (a.tag, given.get(i).map_or(a.default, |&f| f as f32 / 65536.0))
        })
        .collect();
    (*face).face_index &= 0xFFFF; // no longer a named instance
    // ftmm.c: FT_FACE_FLAG_VARIATION follows whether a given coordinate is off its default.
    sync_var_state(ctx, None, false, false);
    let n = (num_coords as usize).min(axes.len());
    let is_variation = (*ctx).var_state.coords.iter().take(n).any(|&c| c != 0);
    sync_var_state(ctx, None, false, is_variation);
    set_variation_flag(face, is_variation);
    0
}

unsafe fn set_variation_flag(face: *mut FT_FaceRec, on: bool) {
    if on {
        (*face).face_flags |= FT_FACE_FLAG_VARIATION;
    } else {
        (*face).face_flags &= !FT_FACE_FLAG_VARIATION;
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Var_Design_Coordinates(
    face: *mut FT_FaceRec,
    num_coords: c_uint,
    coords: *mut c_long,
) -> c_int {
    let Some((ctx, axes, _, _)) = face_fvar(face) else {
        return FT_ERR_INVALID_ARGUMENT;
    };
    if coords.is_null() {
        return if num_coords == 0 { 0 } else { FT_ERR_INVALID_ARGUMENT };
    }
    let cur = current_design_coords(ctx, &axes);
    for i in 0..num_coords as usize {
        *coords.add(i) = cur.get(i).map_or(0, |&v| to_fixed(v));
    }
    0
}

/// Normalized (-1..1) coordinate of a design value, without avar remapping.
fn normalize(a: &honey_core::VariationAxis, v: f32) -> f32 {
    let v = v.clamp(a.min.min(a.max), a.max.max(a.min));
    if v < a.default && a.default > a.min {
        (v - a.default) / (a.default - a.min)
    } else if v > a.default && a.max > a.default {
        (v - a.default) / (a.max - a.default)
    } else {
        0.0
    }
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Var_Blend_Coordinates(
    face: *mut FT_FaceRec,
    num_coords: c_uint,
    coords: *mut c_long,
) -> c_int {
    let Some((ctx, axes, _, _)) = face_fvar(face) else {
        return FT_ERR_INVALID_ARGUMENT;
    };
    if coords.is_null() {
        return if num_coords == 0 { 0 } else { FT_ERR_INVALID_ARGUMENT };
    }
    let cur = current_design_coords(ctx, &axes);
    let exact = (*ctx).var_exact && (*ctx).var_state.coords.len() == axes.len();
    for i in 0..num_coords as usize {
        *coords.add(i) = if exact {
            (&(*ctx).var_state.coords).get(i).copied().unwrap_or(0) as c_long
        } else {
            match (axes.get(i), cur.get(i)) {
                (Some(a), Some(&v)) => to_fixed(normalize(a, v)),
                _ => 0,
            }
        };
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Set_Var_Blend_Coordinates(
    face: *mut FT_FaceRec,
    num_coords: c_uint,
    coords: *const c_long,
) -> c_int {
    let Some((ctx, axes, _, _)) = face_fvar(face) else {
        return FT_ERR_INVALID_ARGUMENT;
    };
    if num_coords > 0 && coords.is_null() {
        return FT_ERR_INVALID_ARGUMENT;
    }
    let given = slice::from_raw_parts(coords, (num_coords as usize).min(axes.len()));
    (*ctx).var_coords = axes
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let n = given.get(i).map_or(0.0, |&f| (f as f32 / 65536.0).clamp(-1.0, 1.0));
            let v = if n < 0.0 { a.default + n * (a.default - a.min) } else { a.default + n * (a.max - a.default) };
            (a.tag, v)
        })
        .collect();
    (*face).face_index &= 0xFFFF;
    // FreeType keeps the normalized values as given (no avar mapping) and flags a variation
    // when any of them is non-zero (TT_Set_MM_Blend).
    let blend: Vec<i64> = given.iter().map(|&c| c as i64).collect();
    let is_variation = blend.iter().any(|&c| c != 0);
    sync_var_state(ctx, Some(blend), false, is_variation);
    set_variation_flag(face, is_variation);
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Set_Named_Instance(face: *mut FT_FaceRec, instance_index: c_uint) -> c_int {
    let Some((ctx, axes, instances, _)) = face_fvar(face) else {
        return FT_ERR_INVALID_ARGUMENT;
    };
    if instance_index == 0 {
        (*ctx).var_coords.clear();
    } else {
        let Some(inst) = instances.get(instance_index as usize - 1) else {
            return FT_ERR_INVALID_ARGUMENT;
        };
        (*ctx).var_coords = axes.iter().zip(&inst.coords).map(|(a, &v)| (a.tag, v)).collect();
    }
    (*face).face_index = ((*face).face_index & 0xFFFF) | ((instance_index as c_long) << 16);
    sync_var_state(ctx, None, instance_index > 0, false);
    set_variation_flag(face, false);
    0
}

// =========================================================================
// Fontconfig, Cairo and HarfBuzz Required Symbols
// =========================================================================

#[repr(C)]
pub struct PS_FontInfoRec {
    pub version: *mut c_char,
    pub notice: *mut c_char,
    pub full_name: *mut c_char,
    pub family_name: *mut c_char,
    pub weight: *mut c_char,
    pub italic_angle: c_long,
    pub is_fixed_pitch: c_uchar,
    pub underline_position: c_short,
    pub underline_thickness: c_ushort,
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_PS_Font_Info(
    face: *mut FT_FaceRec,
    afont_info: *mut PS_FontInfoRec,
) -> c_int {
    if face.is_null() || afont_info.is_null() {
        return 1;
    }
    if let Some(ps) = (*face).internal.as_ref().and_then(|ctx| ctx.ps.as_ref()) {
        let [version, notice, full_name, family_name, weight] = &ps.strings;
        let i = &ps.font.info;
        *afont_info = PS_FontInfoRec {
            version: version.as_ptr() as *mut c_char,
            notice: notice.as_ptr() as *mut c_char,
            full_name: full_name.as_ptr() as *mut c_char,
            family_name: family_name.as_ptr() as *mut c_char,
            weight: weight.as_ptr() as *mut c_char,
            italic_angle: i.italic_angle as c_long,
            is_fixed_pitch: i.fixed_pitch as c_uchar,
            underline_position: i.underline_position,
            underline_thickness: i.underline_thickness as c_ushort,
        };
        return 0;
    }
    (*afont_info).version = ptr::null_mut();
    (*afont_info).notice = ptr::null_mut();
    (*afont_info).full_name = (*face).family_name;
    (*afont_info).family_name = (*face).family_name;
    (*afont_info).weight = (*face).style_name;
    (*afont_info).italic_angle = 0;
    (*afont_info).is_fixed_pitch = 0;
    (*afont_info).underline_position = (*face).underline_position;
    (*afont_info).underline_thickness = (*face).underline_thickness as c_ushort;
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_PS_Font_Private(
    _face: *mut FT_FaceRec,
    _afont_private: *mut c_void,
) -> c_int {
    6 // FT_Err_Invalid_Argument
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_PS_Font_Value(
    _face: *mut FT_FaceRec,
    _key: c_uint,
    _idx: c_uint,
    _value: *mut c_void,
    _value_len: c_long,
) -> c_long {
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Has_PS_Glyph_Names(face: *mut FT_FaceRec) -> c_int {
    if face.is_null() {
        return 0;
    }
    1
}

#[repr(C)]
pub struct BDF_PropertyRec {
    pub prop_type: c_int,
    pub u: [usize; 2],
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_BDF_Property(
    _face: *mut FT_FaceRec,
    _prop_name: *const c_char,
    _aproperty: *mut BDF_PropertyRec,
) -> c_int {
    6 // FT_Err_Invalid_Argument (not a BDF font)
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_BDF_Charset_ID(
    _face: *mut FT_FaceRec,
    _acharset_encoding: *mut *const c_char,
    _acharset_registry: *mut *const c_char,
) -> c_int {
    6 // FT_Err_Invalid_Argument
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_FSType_Flags(_face: *mut FT_FaceRec) -> c_ushort {
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Gasp(_face: *mut FT_FaceRec, _ppem: c_uint) -> c_int {
    0 // FT_GASP_NO_TABLE
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_WinFNT_Header(
    _face: *mut FT_FaceRec,
    _aheader: *mut c_void,
) -> c_int {
    6 // FT_Err_Invalid_Argument
}

#[no_mangle]
pub unsafe extern "C" fn FT_Face_GetCharVariantIndex(
    face: *mut FT_FaceRec,
    charcode: c_ulong,
    _variantSelector: c_ulong,
) -> c_uint {
    FT_Get_Char_Index(face, charcode)
}

#[no_mangle]
pub unsafe extern "C" fn FT_Face_GetCharVariantIsDefault(
    _face: *mut FT_FaceRec,
    _charcode: c_ulong,
    _variantSelector: c_ulong,
) -> c_int {
    1
}

#[no_mangle]
pub unsafe extern "C" fn FT_Face_GetVariantSelectors(_face: *mut FT_FaceRec) -> *mut c_uint {
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn FT_Face_GetVariantsOfChar(
    _face: *mut FT_FaceRec,
    _charcode: c_ulong,
) -> *mut c_uint {
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn FT_Face_GetCharsOfVariant(
    _face: *mut FT_FaceRec,
    _variantSelector: c_ulong,
) -> *mut c_uint {
    ptr::null_mut()
}


#[no_mangle]
pub unsafe extern "C" fn FT_Get_Track_Kerning(
    _face: *mut FT_FaceRec,
    _point_size: c_long,
    _degree: c_int,
    akerning: *mut c_long,
) -> c_int {
    if !akerning.is_null() {
        *akerning = 0;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Get_Default_Named_Instance(
    _face: *mut FT_FaceRec,
    instance_index: *mut c_uint,
) -> c_int {
    if !instance_index.is_null() {
        *instance_index = 0;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Face_CheckTrueTypePatents(_face: *mut FT_FaceRec) -> c_uchar {
    0
}

#[no_mangle]
pub unsafe extern "C" fn FT_Face_SetUnpatentedHinting(
    _face: *mut FT_FaceRec,
    _value: c_uchar,
) -> c_uchar {
    0
}

#[no_mangle]
pub extern "C" fn FT_MulDiv(a: c_long, b: c_long, c: c_long) -> c_long {
    if c == 0 {
        return 0;
    }
    ((a as i128 * b as i128) / c as i128) as c_long
}

#[no_mangle]
pub extern "C" fn FT_DivFix(a: c_long, b: c_long) -> c_long {
    if b == 0 {
        return 0;
    }
    (((a as i128) << 16) / b as i128) as c_long
}

#[no_mangle]
pub unsafe extern "C" fn FT_Matrix_Multiply(a: *const FT_Matrix, b: *mut FT_Matrix) {
    if a.is_null() || b.is_null() {
        return;
    }
    let (xx1, xy1, yx1, yy1) = ((*a).xx, (*a).xy, (*a).yx, (*a).yy);
    let (xx2, xy2, yx2, yy2) = ((*b).xx, (*b).xy, (*b).yx, (*b).yy);

    (*b).xx = (FT_MulFix(xx1, xx2) + FT_MulFix(xy1, yx2)) as c_long;
    (*b).xy = (FT_MulFix(xx1, xy2) + FT_MulFix(xy1, yy2)) as c_long;
    (*b).yx = (FT_MulFix(yx1, xx2) + FT_MulFix(yy1, yx2)) as c_long;
    (*b).yy = (FT_MulFix(yx1, xy2) + FT_MulFix(yy1, yy2)) as c_long;
}

#[no_mangle]
pub unsafe extern "C" fn FT_Matrix_Invert(matrix: *mut FT_Matrix) -> c_int {
    if matrix.is_null() {
        return 1;
    }
    let (xx, xy, yx, yy) = ((*matrix).xx, (*matrix).xy, (*matrix).yx, (*matrix).yy);
    let det = FT_MulFix(xx, yy) - FT_MulFix(xy, yx);
    if det == 0 {
        return 1;
    }
    (*matrix).xx = FT_DivFix(yy, det);
    (*matrix).xy = -FT_DivFix(xy, det);
    (*matrix).yx = -FT_DivFix(yx, det);
    (*matrix).yy = FT_DivFix(xx, det);
    0
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ft_new_face_query_count() {
        let mut lib: *mut c_void = ptr::null_mut();
        assert_eq!(FT_Init_FreeType(&mut lib), 0);

        let font_path = if std::path::Path::new("/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf").exists() {
            "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf"
        } else if std::path::Path::new("/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf").exists() {
            "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf"
        } else if std::path::Path::new("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf").exists() {
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf"
        } else if std::path::Path::new("/System/Library/Fonts/Supplemental/Arial.ttf").exists() {
            "/System/Library/Fonts/Supplemental/Arial.ttf"
        } else if std::path::Path::new("/Library/Fonts/Arial.ttf").exists() {
            "/Library/Fonts/Arial.ttf"
        } else {
            "/System/Library/Fonts/Menlo.ttc"
        };

        let c_path = CString::new(font_path).unwrap();
        let mut face: *mut FT_FaceRec = ptr::null_mut();

        // Query mode: face_index = -1 (used by Fontconfig FcFreeTypeQueryFace)
        let err = FT_New_Face(lib, c_path.as_ptr(), -1, &mut face);
        assert_eq!(err, 0);
        assert!(!face.is_null());
        unsafe {
            assert!((*face).num_faces >= 1);
            assert_eq!((*face).face_index, -1);
            assert_eq!(FT_Done_Face(face), 0);
        }

        // Standard mode: face_index = 0
        let mut face0: *mut FT_FaceRec = ptr::null_mut();
        let err0 = FT_New_Face(lib, c_path.as_ptr(), 0, &mut face0);
        assert_eq!(err0, 0);
        assert!(!face0.is_null());
        unsafe {
            assert!((*face0).num_faces >= 1);
            assert_eq!((*face0).face_index, 0);

            // Test variable font named instance (upper 16 bits set)
            let mut face_inst: *mut FT_FaceRec = ptr::null_mut();
            let err_inst = FT_New_Face(lib, c_path.as_ptr(), 1 << 16, &mut face_inst);
            assert_eq!(err_inst, 0);
            assert!(!face_inst.is_null());

            // Test loading and rendering a regular character
            let gid_a = FT_Get_Char_Index(face_inst, 'A' as c_ulong);
            assert!(gid_a > 0);
            assert_eq!(FT_Load_Glyph(face_inst, gid_a, FT_LOAD_DEFAULT), 0);
            let slot_a = (*face_inst).glyph;
            assert_eq!(FT_Render_Glyph(slot_a, 0), 0);
            assert_eq!((*slot_a).format, FT_GLYPH_FORMAT_BITMAP);
            assert_eq!((*slot_a).bitmap.pitch % 4, 0); // 4-byte aligned stride

            // Baseline consistency: the bitmap encloses the metrics box and the Quartz outline
            // dilation (at most 0.3 px per side) may add at most one pixel on each side.
            let s = &*slot_a;
            let (mx0, my1) = (s.metrics.horiBearingX >> 6, s.metrics.horiBearingY >> 6);
            let (mw, mh) = (s.metrics.width >> 6, s.metrics.height >> 6);
            let (bx0, by1) = (s.bitmap_left as c_long, s.bitmap_top as c_long);
            let (bw, bh) = (s.bitmap.width as c_long, s.bitmap.rows as c_long);
            assert!(bx0 <= mx0 && bx0 >= mx0 - 1, "left {bx0} vs {mx0}");
            assert!(by1 >= my1 && by1 <= my1 + 1, "top {by1} vs {my1}");
            assert!(bx0 + bw >= mx0 + mw && bx0 + bw <= mx0 + mw + 1);
            assert!(by1 - bh <= my1 - mh && by1 - bh >= my1 - mh - 1);

            // Test whitespace (empty glyph) handling
            let gid_space = FT_Get_Char_Index(face_inst, ' ' as c_ulong);
            assert_eq!(FT_Load_Glyph(face_inst, gid_space, FT_LOAD_DEFAULT), 0);
            let slot_sp = (*face_inst).glyph;
            assert_eq!(FT_Render_Glyph(slot_sp, 0), 0);
            assert_eq!((*slot_sp).format, FT_GLYPH_FORMAT_BITMAP);
            assert_eq!((*slot_sp).bitmap.width, 0);
            assert_eq!((*slot_sp).bitmap.rows, 0);
            assert!((*slot_sp).advance.x > 0); // Advance width must be preserved!

            // Test descender glyph ('g') baseline metric consistency
            let gid_g = FT_Get_Char_Index(face_inst, 'g' as c_ulong);
            if gid_g > 0 {
                assert_eq!(FT_Load_Glyph(face_inst, gid_g, FT_LOAD_DEFAULT), 0);
                let slot_g = (*face_inst).glyph;
                assert_eq!(FT_Render_Glyph(slot_g, 0), 0);
                // Descender baseline anchoring, allowing the one-pixel dilation margin.
                let dx = ((*slot_g).metrics.horiBearingX >> 6) - (*slot_g).bitmap_left as c_long;
                let dy = (*slot_g).bitmap_top as c_long - ((*slot_g).metrics.horiBearingY >> 6);
                assert!((0..=1).contains(&dx) && (0..=1).contains(&dy), "g anchor {dx},{dy}");
            }

            // Test FT_Get_Glyph and FT_Glyph_To_Bitmap
            assert_eq!(FT_Load_Glyph(face_inst, gid_a, FT_LOAD_DEFAULT), 0);
            let mut glyph: *mut FT_GlyphRec = ptr::null_mut();
            assert_eq!(FT_Get_Glyph(slot_a, &mut glyph), 0);
            assert!(!glyph.is_null());
            assert_eq!((*glyph).format, FT_GLYPH_FORMAT_OUTLINE);

            assert_eq!(FT_Glyph_To_Bitmap(&mut glyph, 0, ptr::null_mut(), 1), 0);
            assert!(!glyph.is_null());
            assert_eq!((*glyph).format, FT_GLYPH_FORMAT_BITMAP);
            let bg = glyph as *mut FT_BitmapGlyphRec;
            assert!((*bg).bitmap.width > 0);
            assert!((*bg).bitmap.rows > 0);
            FT_Done_Glyph(glyph);

            assert_eq!(FT_Done_Face(face_inst), 0);
            assert_eq!(FT_Done_Face(face0), 0);
        }

        assert_eq!(FT_Done_FreeType(lib), 0);
    }

    #[test]
    fn test_bitmap_mono_convert() {
        // 8x2 1-bit monochrome bitmap
        let mono_data: [u8; 2] = [0b10101010, 0b11001100];
        let src = FT_Bitmap {
            rows: 2,
            width: 8,
            pitch: 1,
            buffer: mono_data.as_ptr() as *mut c_uchar,
            num_grays: 2,
            pixel_mode: FT_PIXEL_MODE_MONO,
            palette_mode: 0,
            palette: ptr::null_mut(),
        };

        let mut dst = FT_Bitmap {
            rows: 0,
            width: 0,
            pitch: 0,
            buffer: ptr::null_mut(),
            num_grays: 0,
            pixel_mode: 0,
            palette_mode: 0,
            palette: ptr::null_mut(),
        };

        unsafe {
            assert_eq!(FT_Bitmap_Convert(ptr::null_mut(), &src, &mut dst, 4), 0);
            assert_eq!(dst.pixel_mode, FT_PIXEL_MODE_GRAY);
            assert_eq!(dst.num_grays, 256);
            assert_eq!(dst.width, 8);
            assert_eq!(dst.rows, 2);
            assert_eq!(dst.pitch % 4, 0);

            let row0 = slice::from_raw_parts(dst.buffer, 8);
            assert_eq!(row0[0], 255);
            assert_eq!(row0[1], 0);
            assert_eq!(row0[2], 255);
            assert_eq!(row0[3], 0);
            assert_eq!(row0[4], 255);
            assert_eq!(row0[5], 0);
            assert_eq!(row0[6], 255);
            assert_eq!(row0[7], 0);

            assert_eq!(FT_Bitmap_Done(ptr::null_mut(), &mut dst), 0);
        }
    }

    #[test]
    fn test_ft_open_stream() {
        let mut lib: *mut c_void = ptr::null_mut();
        assert_eq!(FT_Init_FreeType(&mut lib), 0);

        let font_path = if std::path::Path::new("/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf").exists() {
            "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf"
        } else if std::path::Path::new("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf").exists() {
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf"
        } else if std::path::Path::new("/System/Library/Fonts/Helvetica.ttc").exists() {
            "/System/Library/Fonts/Helvetica.ttc"
        } else {
            "/System/Library/Fonts/Menlo.ttc"
        };

        let font_bytes = std::fs::read(font_path).expect("Failed to read font file");
        let mut mem_stream = FT_StreamRec {
            base: font_bytes.as_ptr() as *mut c_uchar,
            size: font_bytes.len() as c_ulong,
            pos: 0,
            descriptor: ptr::null_mut(),
            pathname: ptr::null_mut(),
            read: None,
            close: None,
            memory: ptr::null_mut(),
            cursor: ptr::null_mut(),
            limit: ptr::null_mut(),
        };

        let open_args = FT_Open_Args {
            flags: FT_OPEN_STREAM,
            memory_base: ptr::null(),
            memory_size: 0,
            pathname: ptr::null_mut(),
            stream: &mut mem_stream,
            driver: ptr::null_mut(),
            num_params: 0,
            params: ptr::null_mut(),
        };

        let mut face: *mut FT_FaceRec = ptr::null_mut();
        unsafe {
            let res = FT_Open_Face(lib, &open_args, 0, &mut face);
            assert_eq!(res, 0);
            assert!(!face.is_null());
            assert!((*face).num_glyphs > 0);

            // Test FT_Attach stubs
            assert_eq!(FT_Attach_File(face, ptr::null()), 0);
            let mut attach_args = open_args;
            assert_eq!(FT_Attach_Stream(face, &mut attach_args), 0);

            assert_eq!(FT_Done_Face(face), 0);
            assert_eq!(FT_Done_FreeType(lib), 0);
        }
    }

    /// Quartz font smoothing calibration: quartzFree doc 12 measured +16.06% ink on Helvetica 'e'
    /// at 16 px (macOS Sequoia). Nimbus Sans is the metric clone of Helvetica.
    #[test]
    fn test_quartz_dilation_matches_macos_measurement() {
        // Nimbus Sans is the Helvetica design measured on macOS (urw-base35-nimbus-sans-fonts).
        let path = "/usr/share/fonts/urw-base35/NimbusSans-Regular.otf";
        if !std::path::Path::new(path).exists() {
            eprintln!("SKIPPED: {path} not installed, Quartz dilation calibration not verified");
            return;
        }
        let c_path = CString::new(path).unwrap();
        let mut lib: *mut c_void = ptr::null_mut();
        let mut face: *mut FT_FaceRec = ptr::null_mut();
        unsafe {
            assert_eq!(FT_Init_FreeType(&mut lib), 0);
            assert_eq!(FT_New_Face(lib, c_path.as_ptr(), 0, &mut face), 0);
            assert_eq!(FT_Set_Pixel_Sizes(face, 0, 16), 0);
            let gid = FT_Get_Char_Index(face, 'e' as c_ulong);
            assert_eq!(FT_Load_Glyph(face, gid, FT_LOAD_NO_HINTING), 0);
            let slot = &mut *(*face).glyph;
            let (l, t, w, h) = outline_pixel_box(&slot.outline, 64).expect("box");
            let raw: u64 = rasterize_outline(&slot.outline, l, t, w, h, 64)
                .expect("raw")
                .iter()
                .map(|&v| v as u64)
                .sum();
            assert_eq!(FT_Render_Glyph(slot, FT_RENDER_MODE_NORMAL), 0);
            let mut smooth: u64 = 0;
            for y in 0..slot.bitmap.rows as usize {
                let row = slice::from_raw_parts(
                    slot.bitmap.buffer.add(y * slot.bitmap.pitch as usize),
                    slot.bitmap.width as usize,
                );
                smooth += row.iter().map(|&v| v as u64).sum::<u64>();
            }
            let gain = smooth as f64 / raw as f64 - 1.0;
            assert!((0.155..=0.167).contains(&gain), "ink gain {:.2}% (macOS: +16.06%)", gain * 100.0);
            FT_Done_Face(face);
        }
    }

    #[test]
    fn light_text_only_where_announced_and_never_in_document_programs() {
        assert!(uses_light_text(Some("1"), "dolphin"));
        assert!(!uses_light_text(None, "dolphin"));
        assert!(!uses_light_text(Some("0"), "dolphin"));
        assert!(!uses_light_text(Some("1"), "zen"));
        assert_eq!(dilation_gain(false, true), 1.0);
        assert!((dilation_gain(true, false) - 1.5).abs() < 1e-6);
        assert!((dilation_gain(true, true) - 2.0).abs() < 1e-6);
    }

    /// The dilation follows the font size on every render path, including glyph objects rendered
    /// after another size was loaded and outlines rendered without a face.
    #[test]
    fn test_dilation_uses_the_glyph_size_on_every_path() {
        let path = "/usr/share/fonts/urw-base35/NimbusSans-Regular.otf";
        if !std::path::Path::new(path).exists() {
            eprintln!("SKIPPED: {path} not installed, dilation paths not verified");
            return;
        }
        let c_path = CString::new(path).unwrap();
        let mut lib: *mut c_void = ptr::null_mut();
        let mut face: *mut FT_FaceRec = ptr::null_mut();
        unsafe fn pixels(b: &FT_Bitmap) -> Vec<u8> {
            (0..b.rows as usize)
                .flat_map(|y| slice::from_raw_parts(b.buffer.add(y * b.pitch as usize), b.width as usize).to_vec())
                .collect()
        }
        unsafe {
            assert_eq!(FT_Init_FreeType(&mut lib), 0);
            assert_eq!(FT_New_Face(lib, c_path.as_ptr(), 0, &mut face), 0);
            let gid = FT_Get_Char_Index(face, 'e' as c_ulong);
            for px in [9u32, 11, 16, 24, 48] {
                // Glyph object, copied, then another size is loaded before rendering it.
                assert_eq!(FT_Set_Pixel_Sizes(face, 0, px), 0);
                assert_eq!(FT_Load_Glyph(face, gid, FT_LOAD_NO_HINTING), 0);
                let (mut glyph, mut copy) = (ptr::null_mut(), ptr::null_mut());
                assert_eq!(FT_Get_Glyph((*face).glyph, &mut glyph), 0);
                assert_eq!(FT_Glyph_Copy(glyph, &mut copy), 0);
                assert_eq!(FT_Set_Pixel_Sizes(face, 0, 100), 0);
                assert_eq!(FT_Load_Glyph(face, gid, FT_LOAD_NO_HINTING), 0);
                assert_eq!(FT_Glyph_To_Bitmap(&mut copy, FT_RENDER_MODE_NORMAL, ptr::null_mut(), 1), 0);
                let object = pixels(&(*(copy as *mut FT_BitmapGlyphRec)).bitmap);

                // Glyph slot.
                assert_eq!(FT_Set_Pixel_Sizes(face, 0, px), 0);
                assert_eq!(FT_Load_Glyph(face, gid, FT_LOAD_NO_HINTING), 0);
                let slot = &mut *(*face).glyph;
                assert_eq!(FT_Render_Glyph(slot, FT_RENDER_MODE_NORMAL), 0);
                let (w, h) = (slot.bitmap.width, slot.bitmap.rows);
                let (left, bottom) = (slot.bitmap_left, slot.bitmap_top - h as c_int);
                let rendered = pixels(&slot.bitmap);

                // Bare outline into client memory (Skia, Gecko).
                assert_eq!(FT_Load_Glyph(face, gid, FT_LOAD_NO_HINTING), 0);
                FT_Outline_Translate(&mut slot.outline, -(left as c_long) * 64, -(bottom as c_long) * 64);
                let mut buffer = vec![0u8; (w * h) as usize];
                let target = FT_Bitmap {
                    rows: h,
                    width: w,
                    pitch: w as c_int,
                    buffer: buffer.as_mut_ptr(),
                    num_grays: 256,
                    pixel_mode: FT_PIXEL_MODE_GRAY,
                    palette_mode: 0,
                    palette: ptr::null_mut(),
                };
                assert_eq!(FT_Outline_Get_Bitmap(lib, &mut slot.outline, &target), 0);

                assert_eq!(object, rendered, "glyph object differs from slot at {px} px");
                assert_eq!(buffer, rendered, "bare outline differs from slot at {px} px");
                FT_Done_Glyph(copy);
                FT_Done_Glyph(glyph);
            }
            FT_Done_Face(face);
        }
    }

    /// Type 1 faces: encoding, names, and glyph records allocated and released through the
    /// client's own allocator, the contract Ghostscript relies on.
    #[test]
    fn test_type1_face_with_client_allocator() {
        let path = "/usr/share/fonts/urw-base35/NimbusSans-Regular.t1";
        if !std::path::Path::new(path).exists() {
            eprintln!("SKIPPED: {path} not installed, Type 1 support not verified");
            return;
        }
        unsafe extern "C" fn alloc(memory: *mut FT_MemoryRec, size: c_long) -> *mut c_void {
            *((*memory).user as *mut i32) += 1;
            malloc(size as usize)
        }
        unsafe extern "C" fn release(memory: *mut FT_MemoryRec, block: *mut c_void) {
            *((*memory).user as *mut i32) -= 1;
            free(block)
        }
        let mut live = 0i32;
        let mut memory =
            FT_MemoryRec { user: &mut live as *mut i32 as *mut c_void, alloc: Some(alloc), free: Some(release), realloc: None };
        let c_path = CString::new(path).unwrap();
        let mut lib: *mut c_void = ptr::null_mut();
        let mut face: *mut FT_FaceRec = ptr::null_mut();
        unsafe {
            assert_eq!(FT_New_Library(&mut memory, &mut lib), 0);
            assert_eq!(FT_New_Face(lib, c_path.as_ptr(), 0, &mut face), 0);
            assert_eq!(CStr::from_ptr(FT_Get_Font_Format(face)).to_bytes(), b"Type 1");
            assert_eq!((*face).face_flags & FT_FACE_FLAG_SFNT, 0);
            let by_name = FT_Get_Name_Index(face, c"eacute".as_ptr());
            assert_ne!(by_name, 0);
            assert_eq!(FT_Get_Char_Index(face, 0xE9), by_name);
            assert_eq!(FT_Set_Pixel_Sizes(face, 0, 20), 0);
            assert_eq!(FT_Load_Glyph(face, by_name, FT_LOAD_NO_HINTING), 0);
            let (mut outline, mut bitmap) = (ptr::null_mut(), ptr::null_mut());
            assert_eq!(FT_Get_Glyph((*face).glyph, &mut outline), 0);
            assert_eq!(FT_Glyph_Copy(outline, &mut bitmap), 0);
            assert_eq!(FT_Glyph_To_Bitmap(&mut bitmap, FT_RENDER_MODE_MONO, ptr::null_mut(), 1), 0);
            assert_eq!(*(memory.user as *const i32), 2);
            assert!((*(bitmap as *mut FT_BitmapGlyphRec)).bitmap.rows > 10);
            FT_Done_Glyph(outline);
            FT_Done_Glyph(bitmap);
            assert_eq!(*(memory.user as *const i32), 0);
            FT_Done_Face(face);
            FT_Done_Library(lib);
        }
    }
}
