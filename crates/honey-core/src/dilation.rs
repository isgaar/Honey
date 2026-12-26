//! Optical stem darkening and contour dilation engine.
//!
//! Replicates `CGContextSetFontDilation(context, CGSize(w, h))` and FreeType darkening curves.

/// Desktop rendering profile for compositor compensation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DesktopProfile {
    #[default]
    Standard,
    /// GNOME (Mutter, GTK 4, GNOME Shell). The geometric Quartz dilation is the same as on every
    /// other desktop; the legacy coverage kernel (`compute_dilation_factor_with_profile`) still
    /// boosts reading sizes 1.15x for `honey-bench` comparisons.
    Gnome,
    /// KDE Plasma profile: 1:1 unwarped vector curves for QtQuick SDF distance fields.
    Kde,
}

/// Quartz font smoothing as a geometric outline dilation: share of the font size (device pixels
/// per em) by which every contour edge moves outwards, per side, for black text.
///
/// CoreGraphics dilates the outline in device space before computing coverage, by a distance
/// proportional to the font size and capped for large text. Calibrated so 16 px gives 0.105 px, the
/// quartzFree measurement of Helvetica 'e' on macOS Sequoia (doc 12: +16.06% ink energy). It sits
/// between two independent CoreGraphics measurements: 0.0117/2 per em (lapce/floem#1382, macOS
/// 15.6) and 0.0067 per em (hal-c2/ljos-ui#1147). Both also find a larger share for light text,
/// which cannot be reproduced here: the FreeType API never receives the text colour.
pub const QUARTZ_FONT_DILATION_PER_EM: f32 = 0.105 / 16.0;

/// Shares for light text on a dark background, which macOS dilates more. Only usable where the
/// background is known beforehand (`predilate`, `HONEY_LIGHT_TEXT` in the shim). Calibrated against a screenshot of Antigravity
/// on macOS, in ink per character (em^2). Interface at 13 px: 0.127 there, 0.125 for Inter with this
/// value and 0.117 with `QUARTZ_FONT_DILATION_PER_EM`. More than this closes the dot of the "i".
pub const QUARTZ_LIGHT_TEXT_DILATION_PER_EM: f32 = 1.5 * QUARTZ_FONT_DILATION_PER_EM;

/// Same for monospaced fonts. Code at 12 px: 0.170 for Menlo on macOS, 0.169 for DejaVu Sans Mono
/// with this value and 0.155 with `QUARTZ_FONT_DILATION_PER_EM`.
pub const QUARTZ_LIGHT_CODE_DILATION_PER_EM: f32 = 2.0 * QUARTZ_FONT_DILATION_PER_EM;

/// Upper bound of the dilation, in device pixels per side (reached at about 46 px).
pub const QUARTZ_FONT_DILATION_MAX_PX: f32 = 0.3;

/// Outline dilation (device pixels per side) for text of `px_size` device pixels per em.
///
/// Every profile uses the macOS calibration. GNOME used to get a 1.15x boost to compensate Mutter's
/// bilinear downsampling of 2x supersampled surfaces, but GNOME 47+ renders GTK 4 and Shell text
/// directly at the (fractional) monitor scale, and at 100% nothing is resampled: the boost only
/// moved GNOME away from macOS (+18.55% ink instead of +16.06%).
pub fn font_dilation_px(_profile: DesktopProfile, px_size: f32) -> f32 {
    (px_size * QUARTZ_FONT_DILATION_PER_EM).clamp(0.0, QUARTZ_FONT_DILATION_MAX_PX)
}

/// Compute optical dilation factor based on typographic font size (pt).
///
/// Follows the Apple optical scaling curve: maximum dilation at small reading sizes
/// (8-14pt), tapering smoothly to zero at display headline sizes (>36pt).
pub fn compute_dilation_factor(pt_size: f32) -> f32 {
    if pt_size <= 8.0 {
        0.18
    } else if pt_size <= 16.0 {
        // Linear transition: 0.18 down to 0.12
        0.18 - (pt_size - 8.0) * (0.06 / 8.0)
    } else if pt_size <= 32.0 {
        // Transition down to 0.04
        0.12 - (pt_size - 16.0) * (0.08 / 16.0)
    } else if pt_size <= 48.0 {
        0.04 - (pt_size - 32.0) * (0.04 / 16.0)
    } else {
        0.0
    }
}

/// Compute optical dilation factor taking into account the active desktop profile.
pub fn compute_dilation_factor_with_profile(pt_size: f32, profile: DesktopProfile) -> f32 {
    let base = compute_dilation_factor(pt_size);
    match profile {
        DesktopProfile::Gnome => {
            if pt_size >= 9.0 && pt_size <= 16.0 {
                (base * 1.15).min(0.25)
            } else {
                base
            }
        }
        _ => base,
    }
}

/// Apply isotropic 8-connected outline dilation on an 8-bit grayscale coverage bitmap.
///
/// Expands glyph coverage outward along the normal boundary without warping glyph metrics.
pub fn dilate_mask(src: &[u8], width: usize, height: usize, factor: f32) -> Vec<u8> {
    if factor <= 0.0 || width == 0 || height == 0 {
        return src.to_vec();
    }

    let mut dst = vec![0u8; width * height];
    let weight_center = 1.0f32;
    let weight_cross = factor * 0.35f32;
    let weight_diag = factor * 0.15f32;

    for y in 0..height {
        for x in 0..width {
            let idx = y * width + x;
            let c = src[idx] as f32;
            let mut max_val = c * weight_center;

            // 4-connected neighbors
            if x > 0 {
                let v = src[idx - 1] as f32 * weight_cross;
                if v > max_val {
                    max_val = v;
                }
            }
            if x + 1 < width {
                let v = src[idx + 1] as f32 * weight_cross;
                if v > max_val {
                    max_val = v;
                }
            }
            if y > 0 {
                let v = src[idx - width] as f32 * weight_cross;
                if v > max_val {
                    max_val = v;
                }
            }
            if y + 1 < height {
                let v = src[idx + width] as f32 * weight_cross;
                if v > max_val {
                    max_val = v;
                }
            }

            // Diagonal neighbors (8-connected circular kernel)
            if x > 0 && y > 0 {
                let v = src[idx - width - 1] as f32 * weight_diag;
                if v > max_val {
                    max_val = v;
                }
            }
            if x + 1 < width && y > 0 {
                let v = src[idx - width + 1] as f32 * weight_diag;
                if v > max_val {
                    max_val = v;
                }
            }
            if x > 0 && y + 1 < height {
                let v = src[idx + width - 1] as f32 * weight_diag;
                if v > max_val {
                    max_val = v;
                }
            }
            if x + 1 < width && y + 1 < height {
                let v = src[idx + width + 1] as f32 * weight_diag;
                if v > max_val {
                    max_val = v;
                }
            }

            let dilated = c + max_val * factor;
            dst[idx] = dilated.min(255.0).round() as u8;
        }
    }

    dst
}

/// Compute total ink absorption energy of a raster mask: sum(coverage).
pub fn compute_ink_energy(mask: &[u8]) -> u64 {
    mask.iter().map(|&p| p as u64).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dilation_energy_increase() {
        let width = 16;
        let height = 16;
        let mut mask = vec![0u8; width * height];

        // Draw a synthetic 2px vertical stroke
        for y in 2..14 {
            mask[y * width + 7] = 255;
            mask[y * width + 8] = 255;
            mask[y * width + 6] = 100;
            mask[y * width + 9] = 100;
        }

        let base_energy = compute_ink_energy(&mask);
        let factor = 0.14f32;
        let dilated = dilate_mask(&mask, width, height, factor);
        let dilated_energy = compute_ink_energy(&dilated);

        assert!(
            dilated_energy > base_energy,
            "Dilated energy must exceed base energy"
        );
        let pct = (dilated_energy - base_energy) as f64 / base_energy as f64 * 100.0;
        assert!(
            pct >= 4.0 && pct <= 18.0,
            "Expected +4% to +18% ink energy boost, got +{pct:.2}%"
        );
    }

    #[test]
    fn test_font_dilation_follows_size() {
        let d = |px| font_dilation_px(DesktopProfile::Standard, px);
        assert!((d(16.0) - 0.105).abs() < 1e-6, "16 px calibration moved: {}", d(16.0));
        // Published CoreGraphics measurements for black text, per side, before the cap.
        for px in [9.0f32, 11.0, 13.0, 24.0, 32.0, 40.0] {
            let (low, high) = (0.0117 / 2.0 * px, 0.0067 * px);
            assert!((low..=high).contains(&d(px)), "{px} px: {} outside {low}..{high}", d(px));
        }
        assert_eq!(d(96.0), QUARTZ_FONT_DILATION_MAX_PX);
        assert_eq!(d(0.0), 0.0);
    }

    #[test]
    fn test_gnome_profile_dilation_boost() {
        let pt_12 = 12.0;
        let factor_std = compute_dilation_factor_with_profile(pt_12, DesktopProfile::Standard);
        let factor_gnome = compute_dilation_factor_with_profile(pt_12, DesktopProfile::Gnome);
        assert!(
            factor_gnome > factor_std,
            "GNOME profile must apply compensation boost at 12pt reading size"
        );
        let diff = factor_gnome / factor_std;
        assert!((diff - 1.15).abs() < 1e-4, "Expected 1.15x boost, got {diff}");
    }
}
