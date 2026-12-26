//! Pre-dilated copies of TrueType fonts, for programs that embed their own rasterizer.
//!
//! Chromium and Electron link Skia with a private font engine, so replacing `libfreetype.so.6`
//! never reaches their text. The Quartz dilation is proportional to the font size
//! (`QUARTZ_FONT_DILATION_PER_EM`), hence it can be stored in the outlines themselves: moving every
//! edge by that share of the em gives the same contour at any size. Only the cap for large text
//! (`QUARTZ_FONT_DILATION_MAX_PX`, above about 46 px) cannot be expressed this way.
//!
//! Advances, kerning and vertical metrics are untouched. Hinting programs are dropped because they
//! refer to the original coordinates.

use crate::dilation::{
    QUARTZ_FONT_DILATION_PER_EM, QUARTZ_LIGHT_CODE_DILATION_PER_EM, QUARTZ_LIGHT_TEXT_DILATION_PER_EM,
};

/// What the copy is meant for. Each one gets its own family names, so the copies never shadow the
/// original font nor each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Any background: the dilation Honey applies at render time.
    General,
    /// Programs that are mostly light text on dark, such as code editors.
    LightText,
}

impl Target {
    fn per_em(self, monospaced: bool) -> f64 {
        match self {
            Target::General => QUARTZ_FONT_DILATION_PER_EM as f64,
            Target::LightText if monospaced => QUARTZ_LIGHT_CODE_DILATION_PER_EM as f64,
            Target::LightText => QUARTZ_LIGHT_TEXT_DILATION_PER_EM as f64,
        }
    }

    /// Suffixes for the family and PostScript names.
    fn suffixes(self) -> (&'static str, &'static str) {
        match self {
            Target::General => (" Honey", "-Honey"),
            Target::LightText => (" Honey Editor", "-HoneyEditor"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredilateError {
    /// Truncated or inconsistent tables.
    Malformed,
    /// Collections, CFF outlines and variable fonts.
    Unsupported,
}

type Result<T> = core::result::Result<T, PredilateError>;
use PredilateError::{Malformed, Unsupported};

const DROPPED: [&[u8; 4]; 9] =
    [b"fpgm", b"prep", b"cvt ", b"cvar", b"hdmx", b"VDMX", b"LTSH", b"DSIG", b"gasp"];

const ON_CURVE: u8 = 0x01;
const X_SHORT: u8 = 0x02;
const Y_SHORT: u8 = 0x04;
const REPEAT: u8 = 0x08;
const X_SAME: u8 = 0x10;
const Y_SAME: u8 = 0x20;
const OVERLAP: u8 = 0x40;

fn u16_at(d: &[u8], o: usize) -> Result<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]])).ok_or(Malformed)
}

fn i16_at(d: &[u8], o: usize) -> Result<i16> {
    u16_at(d, o).map(|v| v as i16)
}

fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok_or(Malformed)
}

fn put_i16(d: &mut [u8], o: usize, v: i32) -> Result<()> {
    let v = i16::try_from(v).map_err(|_| Malformed)?;
    d.get_mut(o..o + 2).ok_or(Malformed)?.copy_from_slice(&v.to_be_bytes());
    Ok(())
}

/// Sum `delta` to the `i16` stored at `o`.
fn shift_i16(d: &mut [u8], o: usize, delta: i32) -> Result<()> {
    let v = i16_at(d, o)? as i32;
    put_i16(d, o, v + delta)
}

/// Push every edge of the glyph outwards by `d` units, mitred at the vertices. `ends` holds the
/// index of the last point of each contour. Same geometry as the shim applies at render time.
fn offset_points(pts: &mut [(i32, i32)], ends: &[usize], d: f64) {
    let mut area = 0i64;
    let mut first = 0;
    for &end in ends {
        let c = &pts[first..=end];
        for (k, a) in c.iter().enumerate() {
            let b = c[(k + 1) % c.len()];
            area += a.0 as i64 * b.1 as i64 - b.0 as i64 * a.1 as i64;
        }
        first = end + 1;
    }
    if area == 0 {
        return;
    }
    // Clockwise contours keep the ink on the right of each edge: outwards is left.
    let d = if area < 0 { d } else { -d };
    let unit = |a: (i32, i32), b: (i32, i32)| {
        let (x, y) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
        let len = x.hypot(y);
        (len > 0.0).then(|| (x / len, y / len))
    };
    first = 0;
    for &end in ends {
        let src = pts[first..=end].to_vec();
        let n = src.len();
        for k in 0..n {
            // Repeated points take the direction of the nearest distinct neighbours.
            let prev = (1..n).find_map(|s| unit(src[(k + n - s) % n], src[k]));
            let next = (1..n).find_map(|s| unit(src[k], src[(k + s) % n]));
            let (Some(i), Some(o)) = (prev, next) else { continue };
            let dot = i.0 * o.0 + i.1 * o.1;
            if dot <= -0.9375 {
                continue; // near-reversal: the mitre would shoot away
            }
            let q = d / (1.0 + dot);
            pts[first + k] = (
                (src[k].0 as f64 - (i.1 + o.1) * q).round() as i32,
                (src[k].1 as f64 + (i.0 + o.0) * q).round() as i32,
            );
        }
        first = end + 1;
    }
}

/// Dilate one simple glyph and append it to `out`.
fn rewrite_simple(g: &[u8], contours: usize, d: f64, out: &mut Vec<u8>) -> Result<()> {
    let mut ends = Vec::with_capacity(contours);
    for c in 0..contours {
        let end = u16_at(g, 10 + 2 * c)? as usize;
        if ends.last().is_some_and(|&p| end <= p) {
            return Err(Malformed);
        }
        ends.push(end);
    }
    let n = ends.last().map_or(0, |e| e + 1);
    let mut at = 10 + 2 * contours;
    at += 2 + u16_at(g, at)? as usize;

    let mut flags = Vec::with_capacity(n);
    while flags.len() < n {
        let f = *g.get(at).ok_or(Malformed)?;
        at += 1;
        let mut times = 1;
        if f & REPEAT != 0 {
            times += *g.get(at).ok_or(Malformed)? as usize;
            at += 1;
        }
        flags.extend(core::iter::repeat_n(f, times.min(n - flags.len())));
    }
    let mut axis = |short: u8, same: u8| -> Result<Vec<i32>> {
        let mut v = 0i32;
        flags
            .iter()
            .map(|f| {
                if f & short != 0 {
                    let b = *g.get(at).ok_or(Malformed)? as i32;
                    at += 1;
                    v += if f & same != 0 { b } else { -b };
                } else if f & same == 0 {
                    v += i16_at(g, at)? as i32;
                    at += 2;
                }
                Ok(v)
            })
            .collect()
    };
    let xs = axis(X_SHORT, X_SAME)?;
    let ys = axis(Y_SHORT, Y_SAME)?;
    let mut pts: Vec<(i32, i32)> = xs.into_iter().zip(ys).collect();
    offset_points(&mut pts, &ends, d);

    out.extend_from_slice(&g[..10 + 2 * contours]);
    out.extend_from_slice(&[0, 0]); // no instructions
    let (mut x_data, mut y_data) = (Vec::new(), Vec::new());
    let mut last = (0, 0);
    let encode = |delta: i32, short: u8, same: u8, data: &mut Vec<u8>| -> Result<u8> {
        Ok(match delta {
            0 => same,
            1..=255 => {
                data.push(delta as u8);
                short | same
            }
            -255..=-1 => {
                data.push((-delta) as u8);
                short
            }
            _ => {
                data.extend(i16::try_from(delta).map_err(|_| Malformed)?.to_be_bytes());
                0
            }
        })
    };
    for (f, &p) in flags.iter().zip(&pts) {
        let x = encode(p.0 - last.0, X_SHORT, X_SAME, &mut x_data)?;
        let y = encode(p.1 - last.1, Y_SHORT, Y_SAME, &mut y_data)?;
        out.push((f & (ON_CURVE | OVERLAP)) | x | y);
        last = p;
    }
    out.extend(x_data);
    out.extend(y_data);
    Ok(())
}

/// `name` table with the suffixes of `target` on every family, full and PostScript name.
fn rename(name: &[u8], target: Target) -> Result<Vec<u8>> {
    let (family, postscript) = target.suffixes();
    let count = u16_at(name, 2)? as usize;
    let storage = u16_at(name, 4)? as usize;
    let mut records = Vec::new();
    let mut strings = Vec::new();
    for r in 0..count {
        let o = 6 + 12 * r;
        let platform = u16_at(name, o)?;
        let id = u16_at(name, o + 6)?;
        let (len, at) = (u16_at(name, o + 8)? as usize, storage + u16_at(name, o + 10)? as usize);
        let mut text = name.get(at..at + len).ok_or(Malformed)?.to_vec();
        let suffix = match id {
            1 | 3 | 4 | 16 | 21 => family,
            6 | 25 => postscript,
            _ => "",
        };
        for b in suffix.bytes() {
            if platform != 1 {
                text.push(0);
            }
            text.push(b);
        }
        let offset = u16::try_from(strings.len()).map_err(|_| Unsupported)?;
        records.extend_from_slice(&name[o..o + 8]);
        records.extend((text.len() as u16).to_be_bytes());
        records.extend(offset.to_be_bytes());
        strings.extend(text);
    }
    let mut out = vec![0, 0];
    out.extend((count as u16).to_be_bytes());
    out.extend(((6 + records.len()) as u16).to_be_bytes());
    out.extend(records);
    out.extend(strings);
    Ok(out)
}

fn checksum(d: &[u8]) -> u32 {
    d.chunks(4).fold(0u32, |sum, c| {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        sum.wrapping_add(u32::from_be_bytes(w))
    })
}

/// Whether "i" and "m" advance the same. `post.isFixedPitch` is not reliable: Noto Sans Mono leaves
/// it at 0.
fn is_monospaced(font: &[u8]) -> bool {
    let Ok(face) = ttf_parser::Face::parse(font, 0) else { return false };
    let advance = |c| face.glyph_index(c).and_then(|g| face.glyph_hor_advance(g));
    advance('i').is_some() && advance('i') == advance('m')
}

/// Copy of a static TrueType font with the Quartz dilation built into its outlines and
/// the suffix of `target` appended to its names.
pub fn predilate(font: &[u8], target: Target) -> Result<Vec<u8>> {
    if !matches!(u32_at(font, 0)?, 0x0001_0000 | 0x7472_7565) {
        return Err(Unsupported);
    }
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for t in 0..u16_at(font, 4)? as usize {
        let o = 12 + 16 * t;
        let tag: [u8; 4] = font.get(o..o + 4).ok_or(Malformed)?.try_into().map_err(|_| Malformed)?;
        if matches!(&tag, b"fvar" | b"gvar" | b"CFF " | b"CFF2") {
            return Err(Unsupported);
        }
        let (at, len) = (u32_at(font, o + 8)? as usize, u32_at(font, o + 12)? as usize);
        let end = at.checked_add(len).ok_or(Malformed)?;
        if !DROPPED.contains(&&tag) {
            tables.push((tag, font.get(at..end).ok_or(Malformed)?.to_vec()));
        }
    }
    let find = |tag: &[u8; 4]| tables.iter().position(|t| &t.0 == tag);
    let (Some(head), Some(maxp), Some(hhea), Some(hmtx), Some(loca), Some(glyf), Some(name)) = (
        find(b"head"), find(b"maxp"), find(b"hhea"), find(b"hmtx"),
        find(b"loca"), find(b"glyf"), find(b"name"),
    ) else {
        return Err(Unsupported);
    };

    let d = u16_at(&tables[head].1, 18)? as f64 * target.per_em(is_monospaced(font));
    let grow = d.round() as i32;
    let long_loca = i16_at(&tables[head].1, 50)? != 0;
    let glyphs = u16_at(&tables[maxp].1, 4)? as usize;
    let metrics = u16_at(&tables[hhea].1, 34)? as usize;
    let offset = |g: usize| -> Result<usize> {
        let l = &tables[loca].1;
        if long_loca { u32_at(l, 4 * g).map(|v| v as usize) } else { u16_at(l, 2 * g).map(|v| 2 * v as usize) }
    };

    let mut new_hmtx = tables[hmtx].1.clone();
    let mut new_glyf = Vec::with_capacity(tables[glyf].1.len());
    let mut new_loca = Vec::with_capacity(4 * (glyphs + 1));
    for g in 0..glyphs {
        new_loca.extend((new_glyf.len() as u32).to_be_bytes());
        let data = tables[glyf].1.get(offset(g)?..offset(g + 1)?).ok_or(Malformed)?;
        if data.is_empty() {
            continue;
        }
        let start = new_glyf.len();
        match i16_at(data, 0)? {
            0 => continue,
            c if c > 0 => rewrite_simple(data, c as usize, d, &mut new_glyf)?,
            _ => new_glyf.extend_from_slice(data), // components are dilated on their own
        }
        for (o, delta) in [(2, -grow), (4, -grow), (6, grow), (8, grow)] {
            shift_i16(&mut new_glyf[start..], o, delta)?;
        }
        // The rasterizer places the glyph at `lsb - xMin`: both move together.
        let lsb = if g < metrics { 4 * g + 2 } else { 4 * metrics + 2 * (g - metrics) };
        shift_i16(&mut new_hmtx, lsb, -grow)?;
        new_glyf.resize(new_glyf.len().next_multiple_of(4), 0);
    }
    new_loca.extend((new_glyf.len() as u32).to_be_bytes());

    let renamed = rename(&tables[name].1, target)?;
    let h = &mut tables[head].1;
    for (o, delta) in [(36, -grow), (38, -grow), (40, grow), (42, grow)] {
        shift_i16(h, o, delta)?;
    }
    put_i16(h, 50, 1)?;
    h.get_mut(8..12).ok_or(Malformed)?.fill(0);
    tables[name].1 = renamed;
    tables[hmtx].1 = new_hmtx;
    tables[glyf].1 = new_glyf;
    tables[loca].1 = new_loca;
    Ok(assemble(&mut tables))
}

fn assemble(tables: &mut [([u8; 4], Vec<u8>)]) -> Vec<u8> {
    tables.sort_by_key(|t| t.0);
    let n = tables.len() as u16;
    let log = n.ilog2() as u16;
    let range = 16u16 << log;
    let mut out = 0x0001_0000u32.to_be_bytes().to_vec();
    for v in [n, range, log, 16 * n - range] {
        out.extend(v.to_be_bytes());
    }
    let mut at = 12 + 16 * tables.len();
    let mut head_at = 0;
    for (tag, data) in tables.iter() {
        if tag == b"head" {
            head_at = at;
        }
        out.extend(tag);
        for v in [checksum(data), at as u32, data.len() as u32] {
            out.extend(v.to_be_bytes());
        }
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in tables.iter() {
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let adjustment = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
    out[head_at + 8..head_at + 12].copy_from_slice(&adjustment.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_grows_and_its_counter_shrinks() {
        // Clockwise outer square, counter-clockwise hole.
        let mut p = vec![(0, 0), (0, 100), (100, 100), (100, 0), (30, 30), (70, 30), (70, 70), (30, 70)];
        offset_points(&mut p, &[3, 7], 7.0);
        assert_eq!(&p[..4], &[(-7, -7), (-7, 107), (107, 107), (107, -7)]);
        assert_eq!(&p[4..], &[(37, 37), (63, 37), (63, 63), (37, 63)]);
    }

    #[test]
    fn rejects_what_it_cannot_rewrite() {
        assert_eq!(predilate(b"OTTO\0\0", Target::General), Err(Unsupported));
        assert_eq!(predilate(b"ttcf\0\0", Target::General), Err(Unsupported));
        assert_eq!(predilate(&[0, 1, 0, 0], Target::General), Err(Malformed));
    }

    #[test]
    fn system_font_keeps_advances_and_gains_ink() {
        let candidates = [
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ];
        let mono = "/usr/share/fonts/google-noto/NotoSansMono-Regular.ttf";
        if let Ok(data) = std::fs::read(mono) {
            assert!(is_monospaced(&data));
            check_copy(&data, Target::LightText);
        }
        let Some(data) = candidates.iter().find_map(|p| std::fs::read(p).ok()) else { return };
        assert!(!is_monospaced(&data));
        for target in [Target::General, Target::LightText] {
            check_copy(&data, target);
        }
    }

    fn check_copy(data: &[u8], target: Target) {
        let out = predilate(data, target).expect("fuente TrueType estatica");
        let (a, b) = (ttf_parser::Face::parse(data, 0).unwrap(), ttf_parser::Face::parse(&out, 0).unwrap());
        let grow = (a.units_per_em() as f64 * target.per_em(is_monospaced(data))).round() as i32;
        assert_eq!(a.number_of_glyphs(), b.number_of_glyphs());
        for g in (0..a.number_of_glyphs()).map(ttf_parser::GlyphId) {
            assert_eq!(a.glyph_hor_advance(g), b.glyph_hor_advance(g));
        }
        let (i, j) = (a.glyph_index('l').unwrap(), b.glyph_index('l').unwrap());
        let (r, s) = (a.glyph_bounding_box(i).unwrap(), b.glyph_bounding_box(j).unwrap());
        assert_eq!(s.x_min as i32, r.x_min as i32 - grow);
        assert_eq!(s.x_max as i32, r.x_max as i32 + grow);
        assert_eq!(checksum(&out), 0xB1B0_AFBA);
    }
}
