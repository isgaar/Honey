// Honey GNOME/GTK typographic specimen.
//
// Renders a deterministic page through Pango + Cairo (cairo-ft -> libfreetype.so.6), the same
// glyph path used by GTK 4, libadwaita and GNOME Shell (St/Clutter), so one binary can be
// compared with the system FreeType and with Honey.
//
// Build:
//   gcc -O2 -Wall examples/pango_specimen.c -o /tmp/pango_specimen $(pkg-config --cflags --libs pangocairo)
// Usage:
//   /tmp/pango_specimen out.png
//   HONEY_SPECIMEN_FAMILY="Inter Variable" /tmp/pango_specimen out.png   (default Noto Sans)

#include <pango/pangocairo.h>
#include <stdio.h>
#include <stdlib.h>

static const char *kPangram = "Sphinx of black quartz, judge my vow 0123456789 aeg ñ á";

static const char *family(void) {
    const char *env = getenv("HONEY_SPECIMEN_FAMILY");
    return (env && *env) ? env : "Noto Sans";
}

static PangoContext *g_ctx;

static void draw(cairo_t *cr, double x, double y, const char *fam, double pt, PangoWeight weight,
                 PangoStyle style, const char *text) {
    PangoLayout *layout = pango_layout_new(g_ctx);
    PangoFontDescription *desc = pango_font_description_new();
    pango_font_description_set_family(desc, fam);
    pango_font_description_set_size(desc, (int)(pt * PANGO_SCALE));
    pango_font_description_set_weight(desc, weight);
    pango_font_description_set_style(desc, style);
    pango_layout_set_font_description(layout, desc);
    pango_layout_set_text(layout, text, -1);
    // Place the baseline at y, like QPainter::drawText(QPointF, ...).
    double baseline = (double)pango_layout_get_baseline(layout) / PANGO_SCALE;
    cairo_move_to(cr, x, y - baseline);
    pango_cairo_show_layout(cr, layout);
    pango_font_description_free(desc);
    g_object_unref(layout);
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s out.png\n", argv[0]);
        return 2;
    }
    const int width = 1200, height = 940;
    cairo_surface_t *surface = cairo_image_surface_create(CAIRO_FORMAT_RGB24, width, height);
    cairo_t *cr = cairo_create(surface);

    // 96 dpi, grayscale antialiasing: what GNOME applies with font-antialiasing=grayscale.
    PangoFontMap *map = pango_cairo_font_map_get_default();
    pango_cairo_font_map_set_resolution(PANGO_CAIRO_FONT_MAP(map), 96.0);
    cairo_font_options_t *options = cairo_font_options_create();
    cairo_font_options_set_antialias(options, CAIRO_ANTIALIAS_GRAY);
    g_ctx = pango_cairo_create_context(cr);
    pango_cairo_context_set_font_options(g_ctx, options);

    const char *fam = family();
    cairo_set_source_rgb(cr, 1, 1, 1);
    cairo_paint(cr);
    cairo_set_source_rgb(cr, 0x1D / 255.0, 0x1D / 255.0, 0x1F / 255.0);

    double y = 24;
    char label[160];
    snprintf(label, sizeof label, "family=%s pango=%s cairo=%s", fam, pango_version_string(),
             cairo_version_string());
    draw(cr, 16, y, "Noto Sans Mono", 8, PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL, label);
    y += 22;

    // 1. Optical size ramp.
    const int sizes[] = {8, 9, 10, 11, 12, 13, 14, 16, 20, 28};
    for (size_t i = 0; i < sizeof sizes / sizeof *sizes; ++i) {
        int pt = sizes[i];
        char tag[8];
        snprintf(tag, sizeof tag, "%dpt", pt);
        draw(cr, 16, y + pt, "Noto Sans Mono", 8, PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL, tag);
        draw(cr, 70, y + pt, fam, pt, PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL, kPangram);
        y += pt * 1.9 + 4;
    }

    // 2. Weight axis.
    const PangoWeight weights[] = {PANGO_WEIGHT_LIGHT,    PANGO_WEIGHT_NORMAL, PANGO_WEIGHT_MEDIUM,
                                   PANGO_WEIGHT_SEMIBOLD, PANGO_WEIGHT_BOLD,   PANGO_WEIGHT_HEAVY};
    const char *names[] = {"300", "400", "500", "600", "700", "900"};
    for (int i = 0; i < 6; ++i) {
        draw(cr, 16, y + 14, "Noto Sans Mono", 8, PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL, names[i]);
        draw(cr, 70, y + 14, fam, 11, weights[i], PANGO_STYLE_NORMAL, kPangram);
        y += 26;
    }

    // 3. Italic and bold italic.
    draw(cr, 70, y + 14, fam, 11, PANGO_WEIGHT_NORMAL, PANGO_STYLE_ITALIC, kPangram);
    y += 26;
    draw(cr, 70, y + 14, fam, 11, PANGO_WEIGHT_BOLD, PANGO_STYLE_ITALIC, kPangram);
    y += 30;

    // 4. Monospace (GNOME Text Editor / Ptyxis).
    draw(cr, 70, y + 14, "Noto Sans Mono", 10, PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL,
         "fn main() { let x: u32 = 0x1F; } // il1| O0 {}[]");
    y += 30;

    // 5. Subpixel positioning: same stem at x + 0, 0.25, 0.5, 0.75.
    for (int i = 0; i < 4; ++i) {
        draw(cr, 70 + i * 40 + i * 0.25, y + 20, fam, 16, PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL, "lI");
    }
    draw(cr, 260, y + 20, "Noto Sans Mono", 8, PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL,
         "subpixel x+0 / +0.25 / +0.50 / +0.75");
    y += 36;

    // 6. Dark panel: linear-gamma blending check.
    cairo_set_source_rgb(cr, 0x1E / 255.0, 0x1E / 255.0, 0x1E / 255.0);
    cairo_rectangle(cr, 0, y, width, height - y);
    cairo_fill(cr);
    cairo_set_source_rgb(cr, 0xF5 / 255.0, 0xF5 / 255.0, 0xF7 / 255.0);
    double dy = y + 26;
    const int dark_sizes[] = {9, 11, 13};
    for (int i = 0; i < 3; ++i) {
        draw(cr, 70, dy, fam, dark_sizes[i], PANGO_WEIGHT_NORMAL, PANGO_STYLE_NORMAL, kPangram);
        dy += dark_sizes[i] * 1.9 + 6;
    }

    g_object_unref(g_ctx);
    cairo_font_options_destroy(options);
    cairo_destroy(cr);
    cairo_status_t status = cairo_surface_write_to_png(surface, argv[1]);
    cairo_surface_destroy(surface);
    return status == CAIRO_STATUS_SUCCESS ? 0 : 1;
}
