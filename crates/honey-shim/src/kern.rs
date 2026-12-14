//! TrueType `kern` table (format 0) as FreeType reads it (`sfnt/ttkern.c`).
//!
//! Subtables are validated once when the face is opened, and lookups use a binary search when
//! the pairs are sorted, so `FT_Get_Kerning` costs the same as in FreeType instead of a linear
//! scan over every pair. Fedora builds FreeType without `TT_CONFIG_OPTION_GPOS_KERNING`, so the
//! `kern` table is the only kerning source, and it alone decides `FT_FACE_FLAG_KERNING`.

/// One usable (horizontal, format 0) subtable.
struct Subtable {
    /// Offset of the first pair inside the `kern` table.
    pairs: usize,
    num_pairs: usize,
    /// Coverage bit 3: the value replaces the accumulated one instead of adding to it.
    overrides: bool,
    ordered: bool,
}

pub struct KernTable {
    subtables: Vec<Subtable>,
}

#[inline]
fn u16_at(d: &[u8], o: usize) -> usize {
    u16::from_be_bytes([d[o], d[o + 1]]) as usize
}

#[inline]
fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

impl KernTable {
    /// `tt_face_load_kern`: returns None when no subtable is usable.
    pub fn load(t: &[u8]) -> Option<KernTable> {
        if t.len() < 4 {
            return None;
        }
        let limit = t.len();
        let num_tables = u16_at(t, 2).min(32);
        let mut p = 4;
        let mut subtables = Vec::new();
        for _ in 0..num_tables {
            if p + 6 > limit {
                break;
            }
            let length = u16_at(t, p + 2);
            let coverage = u16_at(t, p + 4);
            if length <= 6 + 8 {
                break;
            }
            let next = (p + length).min(limit);
            let body = p + 6;
            // Format 0, horizontal, not cross-stream.
            if coverage >> 8 == 0 && coverage & 3 == 1 && body + 8 <= next {
                let pairs = body + 8;
                let num_pairs = u16_at(t, body).min((next - pairs) / 6);
                let ordered = num_pairs > 0
                    && (1..num_pairs).all(|i| u32_at(t, pairs + 6 * i) >= u32_at(t, pairs + 6 * (i - 1)));
                subtables.push(Subtable { pairs, num_pairs, overrides: coverage & 8 != 0, ordered });
            }
            p = next;
        }
        if subtables.is_empty() {
            None
        } else {
            Some(KernTable { subtables })
        }
    }

    /// `tt_face_get_kerning`: kerning in font units for the pair.
    pub fn get(&self, t: &[u8], left: u32, right: u32) -> i32 {
        let key0 = ((left & 0xFFFF) << 16) | (right & 0xFFFF);
        let mut result = 0i32;
        for st in &self.subtables {
            let value = if st.ordered {
                let (mut lo, mut hi) = (0, st.num_pairs);
                let mut found = None;
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let q = st.pairs + 6 * mid;
                    let key = u32_at(t, q);
                    if key == key0 {
                        found = Some(u16_at(t, q + 4) as u16 as i16);
                        break;
                    }
                    if key < key0 {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                found
            } else {
                (0..st.num_pairs)
                    .map(|i| st.pairs + 6 * i)
                    .find(|&q| u32_at(t, q) == key0)
                    .map(|q| u16_at(t, q + 4) as u16 as i16)
            };
            if let Some(v) = value {
                if st.overrides {
                    result = v as i32;
                } else {
                    result += v as i32;
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(pairs: &[(u16, u16, i16)]) -> Vec<u8> {
        let mut t = vec![0, 0, 0, 1];
        let length = 14 + 6 * pairs.len();
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&(length as u16).to_be_bytes());
        t.extend_from_slice(&[0, 1]); // coverage: horizontal, format 0
        t.extend_from_slice(&(pairs.len() as u16).to_be_bytes());
        t.extend_from_slice(&[0; 6]);
        for &(l, r, v) in pairs {
            t.extend_from_slice(&l.to_be_bytes());
            t.extend_from_slice(&r.to_be_bytes());
            t.extend_from_slice(&v.to_be_bytes());
        }
        t
    }

    #[test]
    fn sorted_and_unsorted_pairs_resolve() {
        let sorted = table(&[(1, 2, -10), (1, 5, 7), (3, 4, -30)]);
        let k = KernTable::load(&sorted).expect("usable subtable");
        assert!(k.subtables[0].ordered);
        assert_eq!(k.get(&sorted, 1, 5), 7);
        assert_eq!(k.get(&sorted, 3, 4), -30);
        assert_eq!(k.get(&sorted, 2, 2), 0);

        let unsorted = table(&[(3, 4, -30), (1, 2, -10)]);
        let k = KernTable::load(&unsorted).expect("usable subtable");
        assert!(!k.subtables[0].ordered);
        assert_eq!(k.get(&unsorted, 1, 2), -10);
    }

    #[test]
    fn truncated_tables_are_ignored() {
        assert!(KernTable::load(&[0, 0]).is_none());
        assert!(KernTable::load(&[0, 0, 0, 1, 0, 0, 0, 10, 0, 1]).is_none());
    }
}
