//! Raw TrueType `glyf` loader that reproduces FreeType's unhinted glyph loading.
//!
//! `ttf-parser` hands outlines over as resolved curves (implicit on-curve midpoints become
//! explicit points, coordinates are scaled in floating point). Clients that read
//! `FT_Outline.points` directly (Qt, Skia, fontconfig, PDF writers) see the raw TrueType
//! point list from FreeType instead, so this module follows `ttgload.c` (simple and
//! composite glyphs, phantom points, `FT_MulFix` scaling per point) and `ttgxvar.c`
//! (`gvar` tuples with IUP interpolation, `avar` normalization and the `HVAR` advance
//! adjustment) with FreeType's fixed-point arithmetic, so the outline and the metrics
//! derived from it match FreeType 2.14 bit for bit in the unhinted case.

/// FreeType `FT_MulFix` (64-bit C implementation).
#[inline]
pub fn mul_fix(a: i64, b: i64) -> i64 {
    let ab = a.wrapping_mul(b);
    (ab.wrapping_add(0x8000 - (ab < 0) as i64)) >> 16
}

/// FreeType `FT_DivFix`.
#[inline]
pub fn div_fix(a: i64, b: i64) -> i64 {
    let neg = (a < 0) != (b < 0);
    let (a, b) = (a.unsigned_abs(), b.unsigned_abs());
    let q = if b == 0 { 0x7FFF_FFFF } else { ((a << 16) + (b >> 1)) / b };
    let q = q as i64;
    if neg {
        -q
    } else {
        q
    }
}

/// FreeType `FT_MulDiv`.
#[inline]
pub fn mul_div(a: i64, b: i64, c: i64) -> i64 {
    let neg = ((a < 0) != (b < 0)) != (c < 0);
    let (a, b, c) = (a.unsigned_abs(), b.unsigned_abs(), c.unsigned_abs());
    let d = if c == 0 { 0x7FFF_FFFF } else { (a * b + (c >> 1)) / c };
    let d = d as i64;
    if neg {
        -d
    } else {
        d
    }
}

#[inline]
fn fixed_to_int(x: i64) -> i64 {
    // FT_fixedToInt casts to FT_Short.
    ((x + 0x8000) >> 16) as i16 as i64
}

#[inline]
fn fixed_to_fdot6(x: i64) -> i64 {
    (x + 0x200) >> 10
}

#[inline]
fn pix_round(x: i64) -> i64 {
    (x + 32) & !63
}

fn rd_u16(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}
fn rd_i16(d: &[u8], o: usize) -> Option<i16> {
    rd_u16(d, o).map(|v| v as i16)
}
fn rd_u32(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
fn rd_i32(d: &[u8], o: usize) -> Option<i32> {
    rd_u32(d, o).map(|v| v as i32)
}

/// Raw access to the SFNT tables a TrueType glyph load needs.
pub trait TableSource<'a> {
    fn table(&self, tag: [u8; 4]) -> Option<&'a [u8]>;
}

/// One `fvar` axis with FreeType's sanitized 16.16 values.
#[derive(Clone, Copy, Debug)]
pub struct FixedAxis {
    pub min: i64,
    pub def: i64,
    pub max: i64,
}

/// `fvar` axes as FreeType reads them (`TT_Get_MM_Var`).
pub fn fvar_axes(fvar: &[u8]) -> Option<Vec<FixedAxis>> {
    let axes_off = rd_u16(fvar, 4)? as usize;
    let count = rd_u16(fvar, 8)? as usize;
    let size = rd_u16(fvar, 10)? as usize;
    if size < 20 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = axes_off + i * size;
        let min = rd_i32(fvar, o + 4)? as i64;
        let def = rd_i32(fvar, o + 8)? as i64;
        let max = rd_i32(fvar, o + 12)? as i64;
        // FreeType: `if (a->minimum > a->def) a->minimum = a->def;` and likewise for max.
        let min = if min > def { def } else { min };
        let max = if max < def { def } else { max };
        out.push(FixedAxis { min, def, max });
    }
    Some(out)
}

/// FreeType `ft_var_to_normalized` with `avar` version 1 segment maps.
///
/// Returns `None` when the font has an `avar` version 2 table (its item variation store
/// is not reproduced here), so callers can fall back to the generic outline path.
pub fn normalize_design(axes: &[FixedAxis], avar: Option<&[u8]>, design: &[i64]) -> Option<Vec<i64>> {
    let mut n: Vec<i64> = axes
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let coord = design.get(i).copied().unwrap_or(a.def);
            if coord > a.def {
                if coord >= a.max {
                    0x10000
                } else {
                    div_fix(coord - a.def, a.max - a.def)
                }
            } else if coord < a.def {
                if coord <= a.min {
                    -0x10000
                } else {
                    div_fix(coord - a.def, a.def - a.min)
                }
            } else {
                0
            }
        })
        .collect();
    if let Some(avar) = avar {
        let major = rd_u16(avar, 0)?;
        if major >= 2 {
            return None;
        }
        // ft_var_load_avar: ignore the table unless it covers exactly the fvar axes.
        let axis_count = rd_u16(avar, 6)? as usize;
        if major == 1 && axis_count == axes.len() {
            let mut o = 8;
            let mut segments = Vec::with_capacity(axis_count);
            for _ in 0..axis_count {
                let pairs = rd_u16(avar, o)? as usize;
                o += 2;
                let mut seg = Vec::with_capacity(pairs);
                for _ in 0..pairs {
                    let from = (rd_i16(avar, o)? as i64) << 2;
                    let to = (rd_i16(avar, o + 2)? as i64) << 2;
                    seg.push((from, to));
                    o += 4;
                }
                segments.push(seg);
            }
            for (v, seg) in n.iter_mut().zip(&segments) {
                for j in 1..seg.len() {
                    if *v < seg[j].0 {
                        *v = mul_div(*v - seg[j - 1].0, seg[j].1 - seg[j - 1].1, seg[j].0 - seg[j - 1].0)
                            + seg[j - 1].1;
                        break;
                    }
                }
            }
        }
    }
    Some(n)
}

/// `hmtx` entry of `gid`: (left side bearing, advance width) in font units, without variations.
pub fn hmtx_metrics(hmtx: &[u8], num_hmetrics: u32, gid: u32) -> (i64, i64) {
    let n = num_hmetrics as usize;
    if n == 0 {
        return (0, 0);
    }
    let g = gid as usize;
    if g < n {
        (rd_i16(hmtx, g * 4 + 2).unwrap_or(0) as i64, rd_u16(hmtx, g * 4).unwrap_or(0) as i64)
    } else {
        (rd_i16(hmtx, n * 4 + (g - n) * 2).unwrap_or(0) as i64, rd_u16(hmtx, (n - 1) * 4).unwrap_or(0) as i64)
    }
}

/// `numberOfHMetrics` from `hhea`.
pub fn hhea_num_hmetrics(hhea: &[u8]) -> u32 {
    rd_u16(hhea, 34).unwrap_or(0) as u32
}

/// Unhinted CFF/CFF2 point as FreeType's CF2 engine emits it: the 16.16 glyph-space value is
/// scaled by 1/64 (`0x400`) and truncated with `>> 10` in the builder, i.e. floored to whole
/// font units, before `cff_slot_load` scales it with `FT_MulFix`.
#[inline]
pub fn cff_unhinted_units(v: f32) -> i64 {
    let v16 = (v as f64 * 65536.0).round() as i64;
    mul_fix(v16, 0x400) >> 10
}

/// Variation state of a face, mirroring FreeType's `GX_Blend` bookkeeping.
#[derive(Clone, Debug, Default)]
pub struct VarState {
    /// `blend->normalizedcoords` (16.16).
    pub coords: Vec<i64>,
    /// `!IS_DEFAULT_INSTANCE`: a named instance is selected or `FT_FACE_FLAG_VARIATION` is set.
    pub non_default: bool,
    /// `FT_IS_VARIATION`: the `HVAR` advance adjustment is only applied in this state.
    pub is_variation: bool,
    /// `TT_FACE_FLAG_VAR_HADVANCE`, latched the first time `HVAR` is used on the face.
    pub hvar_latched: bool,
}

impl VarState {
    fn doblend(&self) -> bool {
        self.coords.iter().any(|&c| c != 0)
    }
}

/// Result of a glyph load: FreeType's `FT_Outline` and the values `compute_glyph_metrics` uses.
#[derive(Clone, Debug, Default)]
pub struct TtGlyph {
    /// Points in 26.6 (or font units with `no_scale`), already translated by `-pp1.x`.
    pub points: Vec<(i64, i64)>,
    /// FreeType tags (`1` on curve, `0` conic control).
    pub tags: Vec<u8>,
    pub contours: Vec<u16>,
    /// `FT_OUTLINE_OVERLAP` from the first point of a simple glyph.
    pub overlap: bool,
    /// `pp2.x - pp1.x`: the unhinted `horiAdvance`.
    pub hori_advance: i64,
    /// `loader->linear`: advance in font units (HVAR or `gvar` phantom adjusted).
    pub linear: i64,
    /// Scaled phantom points pp3/pp4 (vertical metrics).
    pub pp3_y: i64,
    pub pp4_y: i64,
    /// Unscaled glyph header bounding box of the top-level glyph (composite metrics).
    pub header_bbox: (i64, i64, i64, i64),
}

const ON_CURVE: u8 = 0x01;
const X_SHORT: u8 = 0x02;
const Y_SHORT: u8 = 0x04;
const REPEAT: u8 = 0x08;
const X_SAME: u8 = 0x10;
const Y_SAME: u8 = 0x20;
const OVERLAP_SIMPLE: u8 = 0x40;

const ARGS_ARE_WORDS: u16 = 0x0001;
const ARGS_ARE_XY_VALUES: u16 = 0x0002;
const WE_HAVE_A_SCALE: u16 = 0x0008;
const MORE_COMPONENTS: u16 = 0x0020;
const WE_HAVE_AN_XY_SCALE: u16 = 0x0040;
const WE_HAVE_A_2X2: u16 = 0x0080;
const USE_MY_METRICS: u16 = 0x0200;
const SCALED_COMPONENT_OFFSET: u16 = 0x0800;

#[derive(Clone, Copy)]
struct SubGlyph {
    flags: u16,
    index: u16,
    arg1: i64,
    arg2: i64,
    xx: i64,
    xy: i64,
    yx: i64,
    yy: i64,
}

/// Client callback returning the raw `glyf` description of a glyph (incremental fonts).
pub type GlyphSource<'a> = &'a dyn Fn(u32) -> Option<Vec<u8>>;

/// Tables of one face, parsed once and shared by every glyph load.
pub struct TtFace<'a> {
    glyf: &'a [u8],
    loca: &'a [u8],
    long_loca: bool,
    num_glyphs: u32,
    hmtx: &'a [u8],
    num_hmetrics: u32,
    vmtx: Option<&'a [u8]>,
    num_vmetrics: u32,
    /// sTypoAscender/sTypoDescender, or hhea ascender/descender without OS/2.
    default_asc: i64,
    default_desc: i64,
    gvar: Option<Gvar<'a>>,
    hvar: Option<Hvar<'a>>,
}

struct Gvar<'a> {
    data: &'a [u8],
    axis_count: usize,
    shared: Vec<i64>,
    glyph_offsets: Vec<u32>,
    data_start: usize,
}

/// `HVAR` advance width deltas (`tt_hvadvance_adjust`).
pub struct Hvar<'a> {
    store: ItemStore<'a>,
    /// advanceWidthMapping: (map data, entry size, inner bits, map count).
    width_map: Option<(&'a [u8], usize, u32, usize)>,
}

struct ItemStore<'a> {
    data: &'a [u8],
    axis_count: usize,
    regions: Vec<i64>,
    region_count: usize,
    var_data: Vec<usize>,
}

impl<'a> TtFace<'a> {
    /// Collect the tables. `None` means the face has no TrueType outlines.
    /// With `incremental`, glyph data comes from the client and both tables may be missing.
    pub fn new<T: TableSource<'a>>(src: &T, num_glyphs: u32, num_axes: usize, incremental: bool) -> Option<Self> {
        let empty: Option<&'a [u8]> = if incremental { Some(&[]) } else { None };
        let glyf = src.table(*b"glyf").or(empty)?;
        let loca = src.table(*b"loca").or(empty)?;
        let head = src.table(*b"head")?;
        let long_loca = rd_i16(head, 50)? != 0;
        let hhea = src.table(*b"hhea")?;
        let hmtx = src.table(*b"hmtx").unwrap_or(&[]);
        let num_hmetrics = rd_u16(hhea, 34)? as u32;
        let (vmtx, num_vmetrics) = match (src.table(*b"vhea"), src.table(*b"vmtx")) {
            (Some(vhea), Some(vmtx)) => (Some(vmtx), rd_u16(vhea, 34).unwrap_or(0) as u32),
            _ => (None, 0),
        };
        let (default_asc, default_desc) = match src.table(*b"OS/2") {
            Some(os2) if os2.len() >= 72 => (rd_i16(os2, 68)? as i64, rd_i16(os2, 70)? as i64),
            _ => (rd_i16(hhea, 4)? as i64, rd_i16(hhea, 6)? as i64),
        };
        let gvar = if num_axes > 0 { src.table(*b"gvar").and_then(|d| Gvar::parse(d, num_axes, num_glyphs)) } else { None };
        let hvar = if num_axes > 0 { src.table(*b"HVAR").and_then(|d| Hvar::parse(d, num_axes)) } else { None };
        Some(TtFace {
            glyf,
            loca,
            long_loca,
            num_glyphs,
            hmtx,
            num_hmetrics,
            vmtx,
            num_vmetrics,
            default_asc,
            default_desc,
            gvar,
            hvar,
        })
    }

    pub fn has_hvar(&self) -> bool {
        self.hvar.is_some()
    }

    /// `tt_face_get_location`.
    fn location(&self, gid: u32) -> (usize, usize) {
        let (start, end) = if self.long_loca {
            (rd_u32(self.loca, gid as usize * 4), rd_u32(self.loca, gid as usize * 4 + 4))
        } else {
            (
                rd_u16(self.loca, gid as usize * 2).map(|v| v as u32 * 2),
                rd_u16(self.loca, gid as usize * 2 + 2).map(|v| v as u32 * 2),
            )
        };
        let Some(start) = start else { return (0, 0) };
        let start = start as usize;
        // FreeType: a missing next entry or an offset past the table yields what is left.
        let end = end.map(|e| e as usize).unwrap_or(self.glyf.len());
        if start >= self.glyf.len() {
            return (0, 0);
        }
        let end = end.min(self.glyf.len());
        if end <= start {
            return (start, 0);
        }
        (start, end - start)
    }

    /// `tt_face_get_metrics` horizontal part (without the variation hook).
    fn hmetrics(&self, gid: u32) -> (i64, i64) {
        hmtx_metrics(self.hmtx, self.num_hmetrics, gid)
    }

    /// `TT_Get_VMetrics`: (top bearing, advance height).
    fn vmetrics(&self, gid: u32, y_max: i64) -> (i64, i64) {
        if let Some(vmtx) = self.vmtx {
            let n = self.num_vmetrics as usize;
            if n > 0 {
                let g = gid as usize;
                return if g < n {
                    (rd_i16(vmtx, g * 4 + 2).unwrap_or(0) as i64, rd_u16(vmtx, g * 4).unwrap_or(0) as i64)
                } else {
                    (
                        rd_i16(vmtx, n * 4 + (g - n) * 2).unwrap_or(0) as i64,
                        rd_u16(vmtx, (n - 1) * 4).unwrap_or(0) as i64,
                    )
                };
            }
        }
        let ah = self.default_asc - self.default_desc;
        (self.default_asc - y_max, ah)
    }

    /// Load glyph `gid`. `scale` is `(x_scale, y_scale)` in 16.16, `None` for `FT_LOAD_NO_SCALE`.
    pub fn load(&self, gid: u32, scale: Option<(i64, i64)>, var: &mut VarState) -> Option<TtGlyph> {
        self.load_from(gid, scale, var, None)
    }

    /// `load` reading every glyph description from `source` instead of the `glyf` table.
    pub fn load_from(&self, gid: u32, scale: Option<(i64, i64)>, var: &mut VarState, source: Option<GlyphSource>) -> Option<TtGlyph> {
        let mut l = Loader {
            face: self,
            source,
            scale,
            var,
            points: Vec::new(),
            tags: Vec::new(),
            contours: Vec::new(),
            overlap: false,
            pp: [(0, 0); 4],
            linear: 0,
            linear_def: false,
            advance: 0,
            vadvance: 0,
            bbox: (0, 0, 0, 0),
            n_contours: 0,
            composites: Vec::new(),
            top_bbox: None,
        };
        l.load_glyph(gid, 0)?;
        let pp1x = l.pp[0].0;
        if pp1x != 0 {
            for p in &mut l.points {
                p.0 -= pp1x;
            }
        }
        Some(TtGlyph {
            hori_advance: l.pp[1].0 - l.pp[0].0,
            linear: l.linear,
            pp3_y: l.pp[2].1,
            pp4_y: l.pp[3].1,
            header_bbox: l.top_bbox.unwrap_or((0, 0, 0, 0)),
            points: l.points,
            tags: l.tags,
            contours: l.contours,
            overlap: l.overlap,
        })
    }

    /// `tt_hvadvance_adjust` for the horizontal advance.
    fn hvar_delta(&self, gid: u32, coords: &[i64]) -> Option<i64> {
        self.hvar.as_ref()?.advance_delta(gid, coords)
    }
}

impl<'a> Gvar<'a> {
    fn parse(data: &'a [u8], num_axes: usize, num_glyphs: u32) -> Option<Self> {
        if rd_u16(data, 0)? != 1 {
            return None;
        }
        let axis_count = rd_u16(data, 4)? as usize;
        if axis_count != num_axes {
            return None;
        }
        let shared_count = rd_u16(data, 6)? as usize;
        let shared_off = rd_u32(data, 8)? as usize;
        let glyph_count = rd_u16(data, 12)? as usize;
        let flags = rd_u16(data, 14)?;
        let data_off = rd_u32(data, 16)? as usize;
        if glyph_count as u32 != num_glyphs {
            return None;
        }
        let mut glyph_offsets = Vec::with_capacity(glyph_count + 1);
        for i in 0..=glyph_count {
            let off = if flags & 1 != 0 { rd_u32(data, 20 + i * 4)? } else { rd_u16(data, 20 + i * 2)? as u32 * 2 };
            glyph_offsets.push(off);
        }
        let mut shared = Vec::with_capacity(shared_count * axis_count);
        for i in 0..shared_count * axis_count {
            shared.push((rd_i16(data, shared_off + i * 2)? as i64) << 2);
        }
        Some(Gvar { data, axis_count, shared, glyph_offsets, data_start: data_off })
    }
}

impl<'a> Hvar<'a> {
    /// Advance delta in font units for `gid` at the normalized coordinates `coords`.
    pub fn advance_delta(&self, gid: u32, coords: &[i64]) -> Option<i64> {
        let (outer, inner) = match self.width_map {
            Some((map, entry_size, inner_bits, count)) => {
                if count == 0 {
                    return Some(0);
                }
                let idx = (gid as usize).min(count - 1);
                let mut v: u32 = 0;
                for k in 0..entry_size {
                    v = (v << 8) | *map.get(idx * entry_size + k)? as u32;
                }
                (v >> inner_bits, v & ((1u32 << inner_bits) - 1))
            }
            None => (0, gid),
        };
        Some(self.store.delta(outer as usize, inner as usize, coords))
    }

    pub fn parse(data: &'a [u8], num_axes: usize) -> Option<Self> {
        if rd_u16(data, 0)? != 1 {
            return None;
        }
        let store_off = rd_u32(data, 4)? as usize;
        let width_off = rd_u32(data, 8)? as usize;
        let store = ItemStore::parse(data.get(store_off..)?, num_axes)?;
        let width_map = if width_off != 0 {
            let m = data.get(width_off..)?;
            let format = *m.first()?;
            let entry_format = *m.get(1)? as u32;
            let (count, hdr) = match format {
                0 => (rd_u16(m, 2)? as usize, 4),
                1 => (rd_u32(m, 4)? as usize, 8),
                _ => return None,
            };
            let entry_size = (((entry_format >> 4) & 3) + 1) as usize;
            let inner_bits = (entry_format & 0xF) + 1;
            Some((m.get(hdr..)?, entry_size, inner_bits, count))
        } else {
            None
        };
        Some(Hvar { store, width_map })
    }
}

impl<'a> ItemStore<'a> {
    fn parse(data: &'a [u8], num_axes: usize) -> Option<Self> {
        if rd_u16(data, 0)? != 1 {
            return None;
        }
        let region_off = rd_u32(data, 2)? as usize;
        let count = rd_u16(data, 6)? as usize;
        let axis_count = rd_u16(data, region_off)? as usize;
        if axis_count != num_axes {
            return None;
        }
        let region_count = rd_u16(data, region_off + 2)? as usize;
        let mut regions = Vec::with_capacity(region_count * axis_count * 3);
        for i in 0..region_count * axis_count * 3 {
            regions.push((rd_i16(data, region_off + 4 + i * 2)? as i64) << 2);
        }
        let mut var_data = Vec::with_capacity(count);
        for i in 0..count {
            var_data.push(rd_u32(data, 8 + i * 4)? as usize);
        }
        Some(ItemStore { data, axis_count, regions, region_count, var_data })
    }

    /// `tt_var_get_item_delta`.
    fn delta(&self, outer: usize, inner: usize, coords: &[i64]) -> i64 {
        if outer == 0xFFFF && inner == 0xFFFF {
            return 0;
        }
        let Some(&off) = self.var_data.get(outer) else { return 0 };
        let d = self.data;
        let (Some(item_count), Some(word_raw), Some(region_idx_count)) = (rd_u16(d, off), rd_u16(d, off + 2), rd_u16(d, off + 4)) else {
            return 0;
        };
        let (item_count, region_idx_count) = (item_count as usize, region_idx_count as usize);
        if inner >= item_count || region_idx_count == 0 {
            return 0;
        }
        let long_words = word_raw & 0x8000 != 0;
        let word_count = (word_raw & 0x7FFF) as usize;
        let mut per_region = word_count + region_idx_count;
        if long_words {
            per_region *= 2;
        }
        let deltas_start = off + 6 + region_idx_count * 2;
        let mut p = deltas_start + per_region * inner;
        let mut acc: i64 = 0;
        for master in 0..region_idx_count {
            let Some(region) = rd_u16(d, off + 6 + master * 2) else { return 0 };
            let region = region as usize;
            let size = match (long_words, master < word_count) {
                (true, true) => 4,
                (true, false) | (false, true) => 2,
                (false, false) => 1,
            };
            if region < self.region_count {
                let scalar = self.scalar(region, coords);
                if scalar != 0 {
                    let delta = match size {
                        4 => rd_i32(d, p).unwrap_or(0) as i64,
                        2 => rd_i16(d, p).unwrap_or(0) as i64,
                        _ => d.get(p).map(|&b| b as i8 as i64).unwrap_or(0),
                    };
                    acc += delta * scalar;
                }
            }
            p += size;
        }
        // ft_round_and_shift16 returns an FT_ItemVarDelta (FT_Int32).
        ((acc + 0x8000) >> 16) as i32 as i64
    }

    /// `tt_calculate_scalar`.
    fn scalar(&self, region: usize, coords: &[i64]) -> i64 {
        let mut scalar: i64 = 0x10000;
        for j in 0..self.axis_count {
            let base = (region * self.axis_count + j) * 3;
            let (start, peak, end) = (self.regions[base], self.regions[base + 1], self.regions[base + 2]);
            let ncv = coords.get(j).copied().unwrap_or(0);
            if peak == ncv || peak == 0 {
                continue;
            } else if ncv <= start || ncv >= end {
                return 0;
            } else if ncv < peak {
                scalar = mul_div(scalar, ncv - start, peak - start);
            } else {
                scalar = mul_div(scalar, end - ncv, end - peak);
            }
        }
        scalar
    }
}

struct Loader<'f, 'a, 'v> {
    source: Option<GlyphSource<'f>>,
    face: &'f TtFace<'a>,
    scale: Option<(i64, i64)>,
    var: &'v mut VarState,
    points: Vec<(i64, i64)>,
    tags: Vec<u8>,
    contours: Vec<u16>,
    overlap: bool,
    pp: [(i64, i64); 4],
    linear: i64,
    linear_def: bool,
    advance: i64,
    vadvance: i64,
    bbox: (i64, i64, i64, i64),
    n_contours: i32,
    composites: Vec<u32>,
    top_bbox: Option<(i64, i64, i64, i64)>,
}

impl<'f, 'a, 'v> Loader<'f, 'a, 'v> {
    fn non_default(&self) -> bool {
        self.var.non_default
    }

    /// `tt_get_metrics`, including the `HVAR` hook of `tt_face_get_metrics`.
    fn get_metrics(&mut self, gid: u32) -> (i64, i64) {
        let (lsb, mut aw) = self.face.hmetrics(gid);
        if self.var.is_variation && self.var.doblend() {
            if let Some(delta) = self.face.hvar_delta(gid, &self.var.coords) {
                self.var.hvar_latched = true;
                aw = (aw + delta) as u16 as i64;
            }
        }
        let (tsb, ah) = self.face.vmetrics(gid, self.bbox.3);
        self.advance = aw;
        self.vadvance = ah;
        if !self.linear_def {
            self.linear_def = true;
            self.linear = aw;
        }
        (lsb, tsb)
    }

    fn set_pp(&mut self, lsb: i64, tsb: i64) {
        let pp1x = self.bbox.0 - lsb;
        let pp3y = self.bbox.3 + tsb;
        self.pp = [(pp1x, 0), (pp1x + self.advance, 0), (0, pp3y), (0, pp3y - self.vadvance)];
    }

    fn scale_pp(&mut self) {
        if let Some((xs, ys)) = self.scale {
            for p in &mut self.pp {
                p.0 = mul_fix(p.0, xs);
                p.1 = mul_fix(p.1, ys);
            }
        }
    }

    fn load_glyph(&mut self, gid: u32, depth: u32) -> Option<()> {
        if depth > 100 || (gid >= self.face.num_glyphs && self.source.is_none()) {
            return None;
        }
        let supplied = match self.source {
            Some(source) => Some(source(gid)?),
            None => None,
        };
        let (glyf, offset, len) = match &supplied {
            Some(data) => (&data[..], 0, data.len()),
            None => {
                let (offset, len) = self.face.location(gid);
                (self.face.glyf, offset, len)
            }
        };
        if len > 0 {
            if len < 10 {
                return None;
            }
            self.n_contours = rd_i16(glyf, offset)? as i32;
            self.bbox = (
                rd_i16(glyf, offset + 2)? as i64,
                rd_i16(glyf, offset + 4)? as i64,
                rd_i16(glyf, offset + 6)? as i64,
                rd_i16(glyf, offset + 8)? as i64,
            );
        } else {
            self.n_contours = 0;
        }
        if len == 0 || self.n_contours == 0 {
            self.bbox = (0, 0, 0, 0);
        }
        if depth == 0 {
            self.top_bbox = Some(self.bbox);
        }
        let (lsb, tsb) = self.get_metrics(gid);
        self.set_pp(lsb, tsb);

        if len == 0 || self.n_contours == 0 {
            if self.non_default() {
                let mut pts = self.pp.to_vec();
                self.apply_deltas(gid, &mut pts, &[], &[])?;
            }
            self.scale_pp();
            return Some(());
        }

        let body = glyf.get(offset + 10..offset + len)?;
        if self.n_contours > 0 {
            self.load_simple(gid, body)
        } else {
            self.load_composite(gid, body, depth)
        }
    }

    fn load_simple(&mut self, gid: u32, p: &[u8]) -> Option<()> {
        let n_contours = self.n_contours as usize;
        if n_contours >= 0xFFF || 2 * n_contours + 2 > p.len() {
            return None;
        }
        let base_point = self.points.len();
        let mut ends = Vec::with_capacity(n_contours);
        let mut last: i64 = -1;
        for i in 0..n_contours {
            let e = rd_u16(p, i * 2)? as i64;
            if e <= last {
                return None;
            }
            last = e;
            ends.push(e as u16);
        }
        let n_points = (last + 1) as usize;
        let mut c = 2 * n_contours;
        let n_ins = rd_u16(p, c)? as usize;
        c += 2;
        if c + n_ins > p.len() {
            return None;
        }
        c += n_ins;
        let mut flags = Vec::with_capacity(n_points);
        while flags.len() < n_points {
            let f = *p.get(c)?;
            c += 1;
            flags.push(f);
            if f & REPEAT != 0 {
                let count = *p.get(c)? as usize;
                c += 1;
                if flags.len() + count > n_points {
                    return None;
                }
                for _ in 0..count {
                    flags.push(f);
                }
            }
        }
        if n_points > 0 && flags[0] & OVERLAP_SIMPLE != 0 {
            self.overlap = true;
        }
        let mut pts: Vec<(i64, i64)> = Vec::with_capacity(n_points + 4);
        let mut x: i64 = 0;
        for &f in &flags {
            if f & X_SHORT != 0 {
                let d = *p.get(c)? as i64;
                c += 1;
                x += if f & X_SAME != 0 { d } else { -d };
            } else if f & X_SAME == 0 {
                x += rd_i16(p, c)? as i64;
                c += 2;
            }
            pts.push((x, 0));
        }
        let mut y: i64 = 0;
        for (i, &f) in flags.iter().enumerate() {
            if f & Y_SHORT != 0 {
                let d = *p.get(c)? as i64;
                c += 1;
                y += if f & Y_SAME != 0 { d } else { -d };
            } else if f & Y_SAME == 0 {
                y += rd_i16(p, c)? as i64;
                c += 2;
            }
            pts[i].1 = y;
        }

        // TT_Process_Simple_Glyph: phantom points, deltas, scaling.
        pts.extend_from_slice(&self.pp);
        let unrounded = if self.non_default() { Some(self.apply_deltas(gid, &mut pts, &ends, &flags)?) } else { None };
        if let Some((xs, ys)) = self.scale {
            match &unrounded {
                Some(u) => {
                    for (v, u) in pts.iter_mut().zip(u) {
                        v.0 = (mul_fix(u.0, xs) + 32) >> 6;
                        v.1 = (mul_fix(u.1, ys) + 32) >> 6;
                    }
                }
                None => {
                    for v in &mut pts {
                        v.0 = mul_fix(v.0, xs);
                        v.1 = mul_fix(v.1, ys);
                    }
                }
            }
        }
        let n = pts.len();
        self.pp = [pts[n - 4], pts[n - 3], pts[n - 2], pts[n - 1]];
        pts.truncate(n - 4);

        let offset = base_point as u16;
        for e in &mut ends {
            *e += offset;
        }
        for f in &mut flags {
            *f &= ON_CURVE;
        }
        // A simple top-level glyph hands its buffers over instead of copying them.
        if self.points.is_empty() && self.tags.is_empty() && self.contours.is_empty() {
            self.points = pts;
            self.tags = flags;
            self.contours = ends;
        } else {
            self.points.extend_from_slice(&pts);
            self.tags.extend_from_slice(&flags);
            self.contours.extend_from_slice(&ends);
        }
        Some(())
    }

    fn load_composite(&mut self, gid: u32, p: &[u8], depth: u32) -> Option<()> {
        // Infinite recursion check (FreeType keeps the chain of composite glyph indices).
        self.composites.truncate(depth as usize);
        if self.composites.contains(&gid) {
            return None;
        }
        self.composites.push(gid);

        let mut subs = Vec::new();
        let mut c = 0usize;
        loop {
            if c + 4 > p.len() {
                return None;
            }
            let flags = rd_u16(p, c)?;
            let index = rd_u16(p, c + 2)?;
            c += 4;
            if index as u32 >= self.face.num_glyphs {
                return None;
            }
            let mut count = 2;
            if flags & ARGS_ARE_WORDS != 0 {
                count += 2;
            }
            if flags & WE_HAVE_A_SCALE != 0 {
                count += 2;
            } else if flags & WE_HAVE_AN_XY_SCALE != 0 {
                count += 4;
            } else if flags & WE_HAVE_A_2X2 != 0 {
                count += 8;
            }
            if c + count > p.len() {
                return None;
            }
            let (arg1, arg2);
            if flags & ARGS_ARE_XY_VALUES != 0 {
                if flags & ARGS_ARE_WORDS != 0 {
                    arg1 = rd_i16(p, c)? as i64;
                    arg2 = rd_i16(p, c + 2)? as i64;
                    c += 4;
                } else {
                    arg1 = p[c] as i8 as i64;
                    arg2 = p[c + 1] as i8 as i64;
                    c += 2;
                }
            } else if flags & ARGS_ARE_WORDS != 0 {
                arg1 = rd_u16(p, c)? as i64;
                arg2 = rd_u16(p, c + 2)? as i64;
                c += 4;
            } else {
                arg1 = p[c] as i64;
                arg2 = p[c + 1] as i64;
                c += 2;
            }
            let (mut xx, mut xy, mut yx, mut yy) = (0x10000, 0, 0, 0x10000);
            if flags & WE_HAVE_A_SCALE != 0 {
                xx = rd_i16(p, c)? as i64 * 4;
                yy = xx;
                c += 2;
            } else if flags & WE_HAVE_AN_XY_SCALE != 0 {
                xx = rd_i16(p, c)? as i64 * 4;
                yy = rd_i16(p, c + 2)? as i64 * 4;
                c += 4;
            } else if flags & WE_HAVE_A_2X2 != 0 {
                xx = rd_i16(p, c)? as i64 * 4;
                yx = rd_i16(p, c + 2)? as i64 * 4;
                xy = rd_i16(p, c + 4)? as i64 * 4;
                yy = rd_i16(p, c + 6)? as i64 * 4;
                c += 8;
            }
            subs.push(SubGlyph { flags, index, arg1, arg2, xx, xy, yx, yy });
            if flags & MORE_COMPONENTS == 0 {
                break;
            }
        }

        if self.non_default() {
            let mut pts: Vec<(i64, i64)> = subs.iter().map(|s| (s.arg1, s.arg2)).collect();
            pts.extend_from_slice(&self.pp);
            let ends: Vec<u16> = (0..subs.len() as u16).collect();
            let flags = vec![ON_CURVE; subs.len()];
            self.apply_deltas(gid, &mut pts, &ends, &flags)?;
            for (s, p) in subs.iter_mut().zip(&pts) {
                if s.flags & ARGS_ARE_XY_VALUES != 0 {
                    s.arg1 = p.0 as i16 as i64;
                    s.arg2 = p.1 as i16 as i64;
                }
            }
        }
        self.scale_pp();

        let start_point = self.points.len();
        for s in &subs {
            let saved_pp = self.pp;
            let saved_linear = self.linear;
            let saved_vadvance = self.vadvance;
            let num_base_points = self.points.len();
            self.load_glyph(s.index as u32, depth + 1)?;
            if s.flags & USE_MY_METRICS == 0 {
                self.pp = saved_pp;
                self.linear = saved_linear;
                self.vadvance = saved_vadvance;
            }
            if self.points.len() == num_base_points {
                continue;
            }
            self.process_component(s, start_point, num_base_points)?;
        }
        Some(())
    }

    /// `TT_Process_Composite_Component`.
    fn process_component(&mut self, s: &SubGlyph, start_point: usize, num_base_points: usize) -> Option<()> {
        let have_scale = s.flags & (WE_HAVE_A_SCALE | WE_HAVE_AN_XY_SCALE | WE_HAVE_A_2X2) != 0;
        if have_scale {
            for p in &mut self.points[num_base_points..] {
                let (x, y) = *p;
                *p = (mul_fix(x, s.xx) + mul_fix(y, s.xy), mul_fix(x, s.yx) + mul_fix(y, s.yy));
            }
        }
        let (x, y);
        if s.flags & ARGS_ARE_XY_VALUES == 0 {
            let k = s.arg1 as usize + start_point;
            let l = s.arg2 as usize + num_base_points;
            if k >= num_base_points || l >= self.points.len() {
                return None;
            }
            x = self.points[k].0 - self.points[l].0;
            y = self.points[k].1 - self.points[l].1;
        } else {
            let (mut ox, mut oy) = (s.arg1, s.arg2);
            if ox == 0 && oy == 0 {
                return Some(());
            }
            if have_scale && s.flags & SCALED_COMPONENT_OFFSET != 0 {
                let mac_x = ((s.xx as f64).hypot(s.xy as f64)).round() as i64;
                let mac_y = ((s.yy as f64).hypot(s.yx as f64)).round() as i64;
                ox = mul_fix(ox, mac_x);
                oy = mul_fix(oy, mac_y);
            }
            if let Some((xs, ys)) = self.scale {
                ox = mul_fix(ox, xs);
                oy = mul_fix(oy, ys);
            }
            x = ox;
            y = oy;
        }
        if x != 0 || y != 0 {
            for p in &mut self.points[num_base_points..] {
                p.0 += x;
                p.1 += y;
            }
        }
        Some(())
    }

    /// `TT_Vary_Apply_Glyph_Deltas`. `pts` holds the outline points followed by the four
    /// phantom points (font units); they are updated in place and the unrounded 26.6
    /// coordinates are returned.
    fn apply_deltas(&mut self, gid: u32, pts: &mut [(i64, i64)], ends: &[u16], _flags: &[u8]) -> Option<Vec<(i64, i64)>> {
        let n_points = pts.len();
        let mut unrounded: Vec<(i64, i64)> = pts.iter().map(|&(x, y)| (x * 64, y * 64)).collect();
        if !self.var.doblend() {
            return Some(unrounded);
        }
        let Some(gvar) = self.face.gvar.as_ref() else {
            return Some(unrounded);
        };
        let g = gid as usize;
        if g + 1 >= gvar.glyph_offsets.len() || gvar.glyph_offsets[g] == gvar.glyph_offsets[g + 1] {
            return Some(unrounded);
        }
        let start = gvar.data_start + gvar.glyph_offsets[g] as usize;
        let end = gvar.data_start + gvar.glyph_offsets[g + 1] as usize;
        let data = gvar.data.get(start..end)?;
        let data_size = data.len();
        let mut tuple_count = rd_u16(data, 0)? as usize;
        let mut offset_to_data = rd_u16(data, 2)? as usize;
        if offset_to_data > data_size || (tuple_count & 0x0FFF) * 4 > data_size {
            return None;
        }
        let axis_count = gvar.axis_count;
        let mut shared_points: Option<Vec<u16>> = None;
        let mut shared_all = false;
        if tuple_count & 0x8000 != 0 {
            let mut cur = offset_to_data;
            match read_packed_points(data, &mut cur) {
                PackedPoints::All => shared_all = true,
                PackedPoints::List(v) => shared_points = Some(v),
                PackedPoints::Invalid => {}
            }
            offset_to_data = cur;
        }
        tuple_count &= 0x0FFF;

        let points_org: Vec<(i64, i64)> = pts.iter().map(|&(x, y)| (x << 16, y << 16)).collect();
        let mut point_deltas = vec![(0i64, 0i64); n_points];
        let mut points_out = vec![(0i64, 0i64); n_points];
        let mut has_delta = vec![false; n_points];
        let mut peak = vec![0i64; axis_count];
        let mut im_start = vec![0i64; axis_count];
        let mut im_end = vec![0i64; axis_count];
        let coords = &self.var.coords;

        let mut hp = 4usize;
        for _ in 0..tuple_count {
            let tuple_data_size = rd_u16(data, hp)? as usize;
            let tuple_index = rd_u16(data, hp + 2)?;
            hp += 4;
            let tuple_coords: Vec<i64>;
            if tuple_index & 0x8000 != 0 {
                for j in 0..axis_count {
                    peak[j] = (rd_i16(data, hp)? as i64) << 2;
                    hp += 2;
                }
                tuple_coords = peak.clone();
            } else {
                let idx = (tuple_index & 0x0FFF) as usize;
                let s = gvar.shared.get(idx * axis_count..idx * axis_count + axis_count)?;
                tuple_coords = s.to_vec();
            }
            let intermediate = tuple_index & 0x4000 != 0;
            if intermediate {
                for j in 0..axis_count {
                    im_start[j] = (rd_i16(data, hp)? as i64) << 2;
                    hp += 2;
                }
                for j in 0..axis_count {
                    im_end[j] = (rd_i16(data, hp)? as i64) << 2;
                    hp += 2;
                }
            }
            let apply = apply_tuple(coords, &tuple_coords, intermediate, &im_start, &im_end);
            if apply == 0 {
                offset_to_data += tuple_data_size;
                continue;
            }
            let mut cur = offset_to_data;
            let (all, points): (bool, Option<Vec<u16>>) = if tuple_index & 0x2000 != 0 {
                match read_packed_points(data, &mut cur) {
                    PackedPoints::All => (true, None),
                    PackedPoints::List(v) => (false, Some(v)),
                    PackedPoints::Invalid => (false, None),
                }
            } else {
                (shared_all, shared_points.clone())
            };
            let count = if all { n_points } else { points.as_ref().map_or(0, |p| p.len()) };
            let count = if count == 0 { n_points } else { count };
            let dx = read_packed_deltas(data, &mut cur, count);
            let dy = dx.as_ref().and_then(|_| read_packed_deltas(data, &mut cur, count));
            match (dx, dy) {
                (Some(dx), Some(dy)) if all => {
                    for j in 0..n_points {
                        point_deltas[j].0 += mul_fix(dx[j], apply);
                        point_deltas[j].1 += mul_fix(dy[j], apply);
                    }
                }
                (Some(dx), Some(dy)) if points.is_some() => {
                    let points = points.as_ref().map_or(&[][..], |v| &v[..]);
                    for j in 0..n_points {
                        has_delta[j] = false;
                        points_out[j] = points_org[j];
                    }
                    for (j, &idx) in points.iter().enumerate() {
                        let idx = idx as usize;
                        if idx >= n_points {
                            continue;
                        }
                        has_delta[idx] = true;
                        points_out[idx].0 += mul_fix(dx[j], apply);
                        points_out[idx].1 += mul_fix(dy[j], apply);
                    }
                    interpolate_deltas(ends, &mut points_out, &points_org, &has_delta);
                    for j in 0..n_points {
                        point_deltas[j].0 += points_out[j].0 - points_org[j].0;
                        point_deltas[j].1 += points_out[j].1 - points_org[j].1;
                    }
                }
                _ => {}
            }
            offset_to_data += tuple_data_size;
        }

        if self.var.hvar_latched {
            point_deltas[n_points - 4] = (0, 0);
            point_deltas[n_points - 3] = (0, 0);
        }
        for i in 0..n_points {
            unrounded[i].0 += fixed_to_fdot6(point_deltas[i].0);
            unrounded[i].1 += fixed_to_fdot6(point_deltas[i].1);
            pts[i].0 += fixed_to_int(point_deltas[i].0);
            pts[i].1 += fixed_to_int(point_deltas[i].1);
        }
        if !self.var.hvar_latched {
            self.pp[0] = pts[n_points - 4];
            self.pp[1] = pts[n_points - 3];
            self.linear = pix_round(unrounded[n_points - 3].0 - unrounded[n_points - 4].0) / 64;
        }
        self.pp[2] = pts[n_points - 2];
        self.pp[3] = pts[n_points - 1];
        self.vadvance = pix_round(unrounded[n_points - 1].1 - unrounded[n_points - 2].1) / 64;
        Some(unrounded)
    }
}

/// `ft_var_apply_tuple`.
fn apply_tuple(coords: &[i64], tuple: &[i64], intermediate: bool, im_start: &[i64], im_end: &[i64]) -> i64 {
    let mut apply: i64 = 0x10000;
    for i in 0..tuple.len() {
        if tuple[i] == 0 {
            continue;
        }
        let ncv = coords.get(i).copied().unwrap_or(0);
        if ncv == 0 {
            return 0;
        }
        if tuple[i] == ncv {
            continue;
        }
        if !intermediate {
            if (tuple[i] > ncv && ncv > 0) || (tuple[i] < ncv && ncv < 0) {
                apply = mul_div(apply, ncv, tuple[i]);
            } else {
                return 0;
            }
        } else {
            if ncv <= im_start[i] || ncv >= im_end[i] {
                return 0;
            }
            if ncv < tuple[i] {
                apply = mul_div(apply, ncv - im_start[i], tuple[i] - im_start[i]);
            } else {
                apply = mul_div(apply, im_end[i] - ncv, im_end[i] - tuple[i]);
            }
        }
    }
    apply
}

enum PackedPoints {
    All,
    List(Vec<u16>),
    Invalid,
}

/// `ft_var_readpackedpoints`.
fn read_packed_points(d: &[u8], cur: &mut usize) -> PackedPoints {
    let Some(&b0) = d.get(*cur) else { return PackedPoints::Invalid };
    *cur += 1;
    let mut n = b0 as usize;
    if n == 0 {
        return PackedPoints::All;
    }
    if n & 0x80 != 0 {
        let Some(&b1) = d.get(*cur) else { return PackedPoints::Invalid };
        *cur += 1;
        n = ((n & 0x7F) << 8) | b1 as usize;
    }
    let mut points = Vec::with_capacity(n);
    let mut first: u16 = 0;
    while points.len() < n {
        let Some(&run) = d.get(*cur) else { return PackedPoints::Invalid };
        *cur += 1;
        let mut cnt = (run & 0x7F) as usize + 1;
        cnt = cnt.min(n - points.len());
        if run & 0x80 != 0 {
            for _ in 0..cnt {
                let Some(v) = rd_u16(d, *cur) else { return PackedPoints::Invalid };
                *cur += 2;
                first = first.wrapping_add(v);
                points.push(first);
            }
        } else {
            for _ in 0..cnt {
                let Some(&v) = d.get(*cur) else { return PackedPoints::Invalid };
                *cur += 1;
                first = first.wrapping_add(v as u16);
                points.push(first);
            }
        }
    }
    PackedPoints::List(points)
}

/// `ft_var_readpackeddeltas`: 16.16 deltas.
fn read_packed_deltas(d: &[u8], cur: &mut usize, count: usize) -> Option<Vec<i64>> {
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let run = *d.get(*cur)?;
        *cur += 1;
        let cnt = ((run & 0x3F) as usize + 1).min(count - out.len());
        if run & 0x80 != 0 {
            out.extend(std::iter::repeat(0).take(cnt));
        } else if run & 0x40 != 0 {
            for _ in 0..cnt {
                out.push((rd_i16(d, *cur)? as i64) << 16);
                *cur += 2;
            }
        } else {
            for _ in 0..cnt {
                out.push((*d.get(*cur)? as i8 as i64) << 16);
                *cur += 1;
            }
        }
    }
    Some(out)
}

/// `tt_interpolate_deltas` (IUP over the outline contours; phantom points are untouched).
fn interpolate_deltas(ends: &[u16], out: &mut [(i64, i64)], inp: &[(i64, i64)], has: &[bool]) {
    let mut point = 0usize;
    for &end in ends {
        let end_point = end as usize;
        let first_point = point;
        while point <= end_point && !has[point] {
            point += 1;
        }
        if point <= end_point {
            let first_delta = point;
            let mut cur_delta = point;
            point += 1;
            while point <= end_point {
                if has[point] {
                    delta_interpolate(cur_delta + 1, point as isize - 1, cur_delta, point, inp, out);
                    cur_delta = point;
                }
                point += 1;
            }
            if cur_delta == first_delta {
                delta_shift(first_point, end_point, cur_delta, inp, out);
            } else {
                delta_interpolate(cur_delta + 1, end_point as isize, cur_delta, first_delta, inp, out);
                if first_delta > 0 {
                    delta_interpolate(first_point, first_delta as isize - 1, cur_delta, first_delta, inp, out);
                }
            }
        }
        point = end_point + 1;
    }
}

fn delta_shift(p1: usize, p2: usize, r: usize, inp: &[(i64, i64)], out: &mut [(i64, i64)]) {
    let dx = out[r].0 - inp[r].0;
    let dy = out[r].1 - inp[r].1;
    if dx == 0 && dy == 0 {
        return;
    }
    for p in p1..=p2 {
        if p != r {
            out[p].0 += dx;
            out[p].1 += dy;
        }
    }
}

fn delta_interpolate(p1: usize, p2: isize, ref1: usize, ref2: usize, inp: &[(i64, i64)], out: &mut [(i64, i64)]) {
    if (p1 as isize) > p2 {
        return;
    }
    let p2 = p2 as usize;
    for axis in 0..2 {
        let get = |v: &(i64, i64)| if axis == 0 { v.0 } else { v.1 };
        let (mut r1, mut r2) = (ref1, ref2);
        if get(&inp[r1]) > get(&inp[r2]) {
            std::mem::swap(&mut r1, &mut r2);
        }
        let (in1, in2) = (get(&inp[r1]), get(&inp[r2]));
        let (out1, out2) = (get(&out[r1]), get(&out[r2]));
        let (d1, d2) = (out1 - in1, out2 - in2);
        if in1 != in2 || out1 == out2 {
            let scale = if in1 != in2 { div_fix(out2 - out1, in2 - in1) } else { 0 };
            for p in p1..=p2 {
                let mut o = get(&inp[p]);
                if o <= in1 {
                    o += d1;
                } else if o >= in2 {
                    o += d2;
                } else {
                    o = out1 + mul_fix(o - in1, scale);
                }
                if axis == 0 {
                    out[p].0 = o;
                } else {
                    out[p].1 = o;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_helpers_match_freetype() {
        assert_eq!(mul_fix(0x10000, 0x10000), 0x10000);
        // FreeType: (ab + 0x8000 - (ab < 0)) >> 16 with an arithmetic shift.
        assert_eq!(mul_fix(-3, 0x8000), -2);
        assert_eq!(mul_fix(3, 0x8000), 2);
        assert_eq!(div_fix(1, 2), 0x8000);
        assert_eq!(div_fix(-1, 2), -0x8000);
        assert_eq!(mul_div(7, 3, 2), 11);
        assert_eq!(mul_div(-7, 3, 2), -11);
        assert_eq!(fixed_to_int(0x18000), 2);
        assert_eq!(fixed_to_int(-0x18000), -1);
    }

    #[test]
    fn packed_points_and_deltas() {
        // 3 points as bytes: run of 3 (count-1 = 2) with deltas 1, 2, 3 -> 1, 3, 6.
        let d = [3u8, 2, 1, 2, 3];
        let mut c = 0;
        match read_packed_points(&d, &mut c) {
            PackedPoints::List(v) => assert_eq!(v, vec![1, 3, 6]),
            _ => panic!("expected a point list"),
        }
        assert_eq!(c, 5);
        let d = [0x81u8, 0x01, 0xFF];
        let mut c = 0;
        assert_eq!(read_packed_deltas(&d, &mut c, 3), Some(vec![0, 0, -(1 << 16)]));
    }

    #[test]
    fn iup_interpolates_between_references() {
        // One contour of 3 points on a line; points 0 and 2 move by +10 and +20.
        let inp = vec![(0i64, 0i64), (50 << 16, 0), (100 << 16, 0)];
        let mut out = inp.clone();
        out[0].0 += 10 << 16;
        out[2].0 += 20 << 16;
        let has = vec![true, false, true];
        interpolate_deltas(&[2], &mut out, &inp, &has);
        // FreeType: out1 + FT_MulFix(in - in1, FT_DivFix(out2 - out1, in2 - in1)).
        let expected = (10 << 16) + mul_fix(50 << 16, div_fix(110 << 16, 100 << 16));
        assert_eq!(out[1].0, expected);
        assert_eq!(expected, 4_259_860);
    }
}
