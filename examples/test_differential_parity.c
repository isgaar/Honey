/*
 * Honey differential parity harness.
 *
 * Loads the reference FreeType (system libfreetype.so.6) and Honey (libhoney_shim.so) side by side
 * in the same process via dlopen(RTLD_LOCAL) and drives both through the exact call sequences used
 * by Qt (QFontEngineFT), Cairo and Skia. Every check compares Honey against the reference instead
 * of against hard-coded expectations.
 *
 * Build:
 *   gcc -O2 -I/usr/include/freetype2 examples/test_differential_parity.c -o /tmp/test_parity -ldl -lm
 * Run:
 *   /tmp/test_parity target/release/libhoney_shim.so [font.ttf ...]
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_OUTLINE_H
#include FT_GLYPH_H
#include FT_SYNTHESIS_H
#include FT_MULTIPLE_MASTERS_H
#include FT_BITMAP_H
#include FT_STROKER_H
#include FT_COLOR_H

typedef struct {
    const char *name;
    void *handle;
    FT_Error (*Init_FreeType)(FT_Library *);
    FT_Error (*Done_FreeType)(FT_Library);
    FT_Error (*New_Face)(FT_Library, const char *, FT_Long, FT_Face *);
    FT_Error (*Done_Face)(FT_Face);
    FT_Error (*Set_Char_Size)(FT_Face, FT_F26Dot6, FT_F26Dot6, FT_UInt, FT_UInt);
    FT_UInt (*Get_Char_Index)(FT_Face, FT_ULong);
    FT_Error (*Load_Glyph)(FT_Face, FT_UInt, FT_Int32);
    FT_Error (*Render_Glyph)(FT_GlyphSlot, FT_Render_Mode);
    void (*Outline_Translate)(const FT_Outline *, FT_Pos, FT_Pos);
    void (*Outline_Get_CBox)(const FT_Outline *, FT_BBox *);
    FT_Error (*Outline_Get_Bitmap)(FT_Library, FT_Outline *, const FT_Bitmap *);
    FT_Error (*Outline_Embolden)(FT_Outline *, FT_Pos);
    FT_Error (*Outline_Decompose)(FT_Outline *, const FT_Outline_Funcs *, void *);
    void (*GlyphSlot_Embolden)(FT_GlyphSlot);
    void (*GlyphSlot_Oblique)(FT_GlyphSlot);
    void (*Set_Transform)(FT_Face, FT_Matrix *, FT_Vector *);
    FT_Error (*Get_Glyph)(FT_GlyphSlot, FT_Glyph *);
    FT_Error (*Glyph_Copy)(FT_Glyph, FT_Glyph *);
    FT_Error (*Glyph_To_Bitmap)(FT_Glyph *, FT_Render_Mode, FT_Vector *, FT_Bool);
    void (*Done_Glyph)(FT_Glyph);
    FT_Error (*Get_MM_Var)(FT_Face, FT_MM_Var **);
    FT_Error (*Done_MM_Var)(FT_Library, FT_MM_Var *);
    FT_Error (*Set_Var_Design_Coordinates)(FT_Face, FT_UInt, FT_Fixed *);
    /* GNOME audit: imported by WebKitGTK, poppler, Pillow and libaribcaption. */
    void (*Bitmap_Init)(FT_Bitmap *);
    FT_Error (*Bitmap_Done)(FT_Library, FT_Bitmap *);
    FT_Error (*Bitmap_Embolden)(FT_Library, FT_Bitmap *, FT_Pos, FT_Pos);
    FT_Error (*GlyphSlot_Own_Bitmap)(FT_GlyphSlot);
    FT_Error (*Outline_Check)(FT_Outline *);
    FT_Error (*Request_Size)(FT_Face, FT_Size_Request);
    FT_Error (*Stroker_New)(FT_Library, FT_Stroker *);
    void (*Stroker_Set)(FT_Stroker, FT_Fixed, FT_Stroker_LineCap, FT_Stroker_LineJoin, FT_Fixed);
    void (*Stroker_Done)(FT_Stroker);
    FT_Error (*Glyph_Stroke)(FT_Glyph *, FT_Stroker, FT_Bool);
    FT_Error (*Glyph_StrokeBorder)(FT_Glyph *, FT_Stroker, FT_Bool, FT_Bool);
    FT_Error (*Glyph_Get_CBox_)(FT_Glyph, FT_UInt, FT_BBox *);
    FT_Error (*New_Size)(FT_Face, FT_Size *);
    FT_Error (*Activate_Size)(FT_Size);
    FT_Error (*Done_Size)(FT_Size);
    FT_Error (*Get_Advance)(FT_Face, FT_UInt, FT_Int32, FT_Fixed *);
    const char *(*Get_Postscript_Name)(FT_Face);
    const char *(*Get_Font_Format)(FT_Face);
    /* KDE audit: Ghostscript and ImageMagick. */
    const char *(*Error_String)(FT_Error);
    FT_Error (*Get_MM_WeightVector)(FT_Face, FT_UInt *, FT_Fixed *);
    FT_Error (*Set_MM_WeightVector)(FT_Face, FT_UInt, FT_Fixed *);
    FT_Error (*Load_Sfnt_Table)(FT_Face, FT_ULong, FT_Long, FT_Byte *, FT_ULong *);
    FT_Error (*Reference_Face)(FT_Face);
    FT_Error (*Set_MM_Design_Coordinates)(FT_Face, FT_UInt, FT_Long *);
    FT_Long (*Get_CMap_Format)(FT_CharMap);
    /* Color glyphs: cairo, Skia and Qt walk the COLR v1 paint graph themselves. */
    FT_Error (*Palette_Data_Get)(FT_Face, FT_Palette_Data *);
    FT_Error (*Palette_Select)(FT_Face, FT_UShort, FT_Color **);
    FT_Bool (*Get_Color_Glyph_Layer)(FT_Face, FT_UInt, FT_UInt *, FT_UInt *, FT_LayerIterator *);
    FT_Bool (*Get_Color_Glyph_Paint)(FT_Face, FT_UInt, FT_Color_Root_Transform, FT_OpaquePaint *);
    FT_Bool (*Get_Color_Glyph_ClipBox)(FT_Face, FT_UInt, FT_ClipBox *);
    FT_Bool (*Get_Paint_Layers)(FT_Face, FT_LayerIterator *, FT_OpaquePaint *);
    FT_Bool (*Get_Colorline_Stops)(FT_Face, FT_ColorStop *, FT_ColorStopIterator *);
    FT_Bool (*Get_Paint)(FT_Face, FT_OpaquePaint, FT_COLR_Paint *);
    FT_Error (*Get_Kerning)(FT_Face, FT_UInt, FT_UInt, FT_UInt, FT_Vector *);
    FT_Long (*MulFix)(FT_Long, FT_Long);
    FT_ULong (*Get_First_Char)(FT_Face, FT_UInt *);
    FT_ULong (*Get_Next_Char)(FT_Face, FT_ULong, FT_UInt *);
    FT_Library lib;
} Engine;

static int g_fail = 0;
static int g_pass = 0;

#define CHECK(cond, ...)                                                                           \
    do {                                                                                           \
        if (cond) {                                                                                \
            g_pass++;                                                                              \
        } else {                                                                                   \
            g_fail++;                                                                              \
            printf("  [FAIL] ");                                                                   \
            printf(__VA_ARGS__);                                                                   \
            printf("\n");                                                                          \
        }                                                                                          \
    } while (0)

static void *sym(Engine *e, const char *n) {
    void *p = dlsym(e->handle, n);
    if (!p) {
        fprintf(stderr, "%s: missing symbol %s\n", e->name, n);
        exit(2);
    }
    return p;
}

static void load_engine(Engine *e, const char *name, const char *path) {
    e->name = name;
    e->handle = dlopen(path, RTLD_NOW | RTLD_LOCAL | RTLD_DEEPBIND);
    if (!e->handle) {
        fprintf(stderr, "dlopen %s: %s\n", path, dlerror());
        exit(2);
    }
#define L(f) *(void **)(&e->f) = sym(e, "FT_" #f)
    L(Init_FreeType); L(Done_FreeType); L(New_Face); L(Done_Face); L(Set_Char_Size);
    L(Get_Char_Index); L(Load_Glyph); L(Render_Glyph); L(Outline_Translate); L(Outline_Get_CBox);
    L(Outline_Get_Bitmap); L(Outline_Embolden); L(Outline_Decompose); L(GlyphSlot_Embolden);
    L(GlyphSlot_Oblique); L(Set_Transform); L(Get_Glyph); L(Glyph_Copy); L(Glyph_To_Bitmap);
    L(Done_Glyph); L(Get_MM_Var); L(Done_MM_Var); L(Set_Var_Design_Coordinates);
    L(Bitmap_Init); L(Bitmap_Done); L(Bitmap_Embolden); L(GlyphSlot_Own_Bitmap); L(Outline_Check);
    L(Request_Size); L(Stroker_New); L(Stroker_Set); L(Stroker_Done); L(Glyph_Stroke);
    L(Glyph_StrokeBorder);
    *(void **)(&e->Glyph_Get_CBox_) = sym(e, "FT_Glyph_Get_CBox");
    L(New_Size); L(Activate_Size); L(Done_Size); L(Get_Advance); L(Get_Postscript_Name);
    L(Get_Font_Format); L(Error_String); L(Get_MM_WeightVector); L(Set_MM_WeightVector); L(Set_MM_Design_Coordinates); L(Load_Sfnt_Table); L(Reference_Face);
    L(Get_CMap_Format); L(Palette_Data_Get); L(Palette_Select); L(Get_Color_Glyph_Layer);
    L(Get_Color_Glyph_Paint); L(Get_Color_Glyph_ClipBox); L(Get_Paint_Layers);
    L(Get_Colorline_Stops); L(Get_Paint); L(Get_Kerning); L(MulFix); L(Get_First_Char); L(Get_Next_Char);
#undef L
    if (e->Init_FreeType(&e->lib)) {
        fprintf(stderr, "%s: FT_Init_FreeType failed\n", name);
        exit(2);
    }
}

static double ink(const FT_Bitmap *b) {
    double sum = 0;
    if (!b->buffer) return 0;
    for (unsigned y = 0; y < b->rows; y++) {
        const unsigned char *row = b->buffer + (long)y * b->pitch;
        for (unsigned x = 0; x < b->width; x++) sum += row[x];
    }
    return sum / 255.0;
}

/* Ink-weighted horizontal centroid in pixels relative to the bitmap origin. */
static double centroid_x(const FT_Bitmap *b, int left) {
    double sum = 0, wx = 0;
    if (!b->buffer) return 0;
    for (unsigned y = 0; y < b->rows; y++) {
        const unsigned char *row = b->buffer + (long)y * b->pitch;
        for (unsigned x = 0; x < b->width; x++) {
            sum += row[x];
            wx += row[x] * ((double)left + (double)x + 0.5);
        }
    }
    return sum > 0 ? wx / sum : 0;
}

typedef struct { int moves, lines, conics, cubics; } DecompCount;
static int cb_move(const FT_Vector *to, void *u) { (void)to; ((DecompCount *)u)->moves++; return 0; }
static int cb_line(const FT_Vector *to, void *u) { (void)to; ((DecompCount *)u)->lines++; return 0; }
static int cb_conic(const FT_Vector *c, const FT_Vector *to, void *u) { (void)c; (void)to; ((DecompCount *)u)->conics++; return 0; }
static int cb_cubic(const FT_Vector *a, const FT_Vector *b, const FT_Vector *to, void *u) { (void)a; (void)b; (void)to; ((DecompCount *)u)->cubics++; return 0; }

static const char *kText = "Hamburgefonstiv0123ag@&";

static void compare_font(Engine *ref, Engine *hon, const char *path, double pt) {
    FT_Face rf, hf;
    printf("\n== %s @ %.1fpt/96dpi\n", path, pt);
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) {
        CHECK(0, "FT_New_Face failed");
        return;
    }
    CHECK((rf->style_flags & 3) == (hf->style_flags & 3), "style_flags ref=%ld honey=%ld",
          rf->style_flags, hf->style_flags);
    CHECK(strcmp(rf->family_name, hf->family_name) == 0, "family '%s' vs '%s'", rf->family_name,
          hf->family_name);
    CHECK(strcmp(rf->style_name, hf->style_name) == 0, "style '%s' vs '%s'", rf->style_name,
          hf->style_name);

    FT_F26Dot6 sz = (FT_F26Dot6)lround(pt * 64);
    ref->Set_Char_Size(rf, sz, sz, 96, 96);
    hon->Set_Char_Size(hf, sz, sz, 96, 96);
    CHECK(rf->size->metrics.x_ppem == hf->size->metrics.x_ppem, "x_ppem %d vs %d",
          rf->size->metrics.x_ppem, hf->size->metrics.x_ppem);
    CHECK(labs(rf->size->metrics.x_scale - hf->size->metrics.x_scale) <= 2, "x_scale %ld vs %ld",
          rf->size->metrics.x_scale, hf->size->metrics.x_scale);

    double ink_ratio_sum = 0;
    int ink_n = 0;
    for (const char *c = kText; *c; c++) {
        FT_UInt rg = ref->Get_Char_Index(rf, (unsigned char)*c);
        FT_UInt hg = hon->Get_Char_Index(hf, (unsigned char)*c);
        CHECK(rg == hg, "'%c' gid %u vs %u", *c, rg, hg);

        /* Qt path: NO_HINTING outline, translate by subpixel position, FT_Render_Glyph. */
        for (int q = 0; q < 4; q++) {
            ref->Load_Glyph(rf, rg, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            hon->Load_Glyph(hf, hg, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            if (q == 0) {
                CHECK(labs(rf->glyph->advance.x - hf->glyph->advance.x) <= 1,
                      "'%c' advance %ld vs %ld", *c, rf->glyph->advance.x, hf->glyph->advance.x);
                CHECK(labs(rf->glyph->linearHoriAdvance - hf->glyph->linearHoriAdvance) <= 64,
                      "'%c' linearHoriAdvance %ld vs %ld", *c, rf->glyph->linearHoriAdvance,
                      hf->glyph->linearHoriAdvance);
                FT_BBox rb, hb;
                ref->Outline_Get_CBox(&rf->glyph->outline, &rb);
                hon->Outline_Get_CBox(&hf->glyph->outline, &hb);
                CHECK(labs(rb.xMin - hb.xMin) <= 2 && labs(rb.xMax - hb.xMax) <= 2 &&
                          labs(rb.yMin - hb.yMin) <= 2 && labs(rb.yMax - hb.yMax) <= 2,
                      "'%c' cbox [%ld %ld %ld %ld] vs [%ld %ld %ld %ld]", *c, rb.xMin, rb.yMin,
                      rb.xMax, rb.yMax, hb.xMin, hb.yMin, hb.xMax, hb.yMax);
                CHECK(labs(rf->glyph->metrics.horiBearingX - hf->glyph->metrics.horiBearingX) <= 64 &&
                          labs(rf->glyph->metrics.horiBearingY - hf->glyph->metrics.horiBearingY) <= 64,
                      "'%c' bearings (%ld,%ld) vs (%ld,%ld)", *c, rf->glyph->metrics.horiBearingX,
                      rf->glyph->metrics.horiBearingY, hf->glyph->metrics.horiBearingX,
                      hf->glyph->metrics.horiBearingY);
                DecompCount rd = {0}, hd = {0};
                FT_Outline_Funcs fn = {cb_move, cb_line, cb_conic, cb_cubic, 0, 0};
                ref->Outline_Decompose(&rf->glyph->outline, &fn, &rd);
                hon->Outline_Decompose(&hf->glyph->outline, &fn, &hd);
                CHECK(rd.moves == hd.moves, "'%c' decompose moves %d vs %d", *c, rd.moves, hd.moves);
            }
            FT_Pos shift = q * 16; /* quarter pixel in 26.6 */
            ref->Outline_Translate(&rf->glyph->outline, shift, 0);
            hon->Outline_Translate(&hf->glyph->outline, shift, 0);
            ref->Render_Glyph(rf->glyph, FT_RENDER_MODE_NORMAL);
            hon->Render_Glyph(hf->glyph, FT_RENDER_MODE_NORMAL);
            const FT_Bitmap *rbm = &rf->glyph->bitmap, *hbm = &hf->glyph->bitmap;
            if (rbm->width == 0) continue;
            CHECK(hbm->pixel_mode == FT_PIXEL_MODE_GRAY, "'%c' pixel_mode %d", *c, hbm->pixel_mode);
            /* Quartz dilation moves every edge out by less than 1 px, so an edge lying on a pixel
             * boundary (stems on the baseline, x-height near a row) adds at most one pixel per side:
             * Honey may be up to 2 px larger than FreeType on each axis, never smaller by more than 1. */
            int dw = (int)hbm->width - (int)rbm->width, dr = (int)hbm->rows - (int)rbm->rows;
            CHECK(dw >= -1 && dw <= 2 && dr >= -1 && dr <= 2, "'%c' q%d bitmap %ux%u vs %ux%u", *c, q,
                  rbm->width, rbm->rows, hbm->width, hbm->rows);
            CHECK(abs(rf->glyph->bitmap_left - hf->glyph->bitmap_left) <= 1 &&
                      abs(rf->glyph->bitmap_top - hf->glyph->bitmap_top) <= 1,
                  "'%c' q%d origin (%d,%d) vs (%d,%d)", *c, q, rf->glyph->bitmap_left,
                  rf->glyph->bitmap_top, hf->glyph->bitmap_left, hf->glyph->bitmap_top);
            double rc = centroid_x(rbm, rf->glyph->bitmap_left);
            double hc = centroid_x(hbm, hf->glyph->bitmap_left);
            /* Stem darkening saturates fully covered pixels and lifts partial ones, which can move
             * the ink centroid by up to ~0.15 px; a lost subpixel shift moves it by >= 0.25 px. */
            CHECK(fabs(rc - hc) < 0.15, "'%c' q%d ink centroid %.3f vs %.3f (subpixel shift lost?)",
                  *c, q, rc, hc);
            double ri = ink(rbm), hi = ink(hbm);
            if (ri > 0) {
                ink_ratio_sum += hi / ri;
                ink_n++;
            }
        }

        /* Subpixel request (Plasma default XftSubPixel=rgb): Qt/Cairo demand FT_PIXEL_MODE_LCD
         * with 3 samples per pixel. Honey must honour the layout but keep R=G=B. */
        for (int mode = FT_RENDER_MODE_LCD; mode <= FT_RENDER_MODE_LCD_V; mode++) {
            ref->Load_Glyph(rf, rg, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            hon->Load_Glyph(hf, hg, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            ref->Render_Glyph(rf->glyph, (FT_Render_Mode)mode);
            hon->Render_Glyph(hf->glyph, (FT_Render_Mode)mode);
            const FT_Bitmap *rb = &rf->glyph->bitmap, *hb = &hf->glyph->bitmap;
            if (rb->width == 0) continue;
            CHECK(hb->pixel_mode == rb->pixel_mode, "'%c' mode %d pixel_mode %d vs %d", *c, mode,
                  rb->pixel_mode, hb->pixel_mode);
            CHECK(abs((int)rb->width - (int)hb->width) <= 6 && abs((int)rb->rows - (int)hb->rows) <= 6,
                  "'%c' mode %d bitmap %ux%u vs %ux%u", *c, mode, rb->width, rb->rows, hb->width, hb->rows);
            int fringe = 0;
            for (unsigned y = 0; hb->buffer && y < hb->rows; y++) {
                const unsigned char *row = hb->buffer + (long)y * hb->pitch;
                if (mode == FT_RENDER_MODE_LCD) {
                    for (unsigned x = 0; x + 2 < hb->width; x += 3)
                        fringe |= row[x] != row[x + 1] || row[x] != row[x + 2];
                } else if (y % 3 == 0 && y + 2 < hb->rows) {
                    for (unsigned x = 0; x < hb->width; x++)
                        fringe |= row[x] != row[x + hb->pitch] || row[x] != row[x + 2 * hb->pitch];
                }
            }
            CHECK(!fringe, "'%c' mode %d chromatic fringe (R!=G!=B) in Honey output", *c, mode);
        }

        /* Synthetic bold path (Qt when no bold face exists, Cairo FC_EMBOLDEN). */
        ref->Load_Glyph(rf, rg, FT_LOAD_NO_HINTING);
        hon->Load_Glyph(hf, hg, FT_LOAD_NO_HINTING);
        FT_Pos r_adv0 = rf->glyph->advance.x, h_adv0 = hf->glyph->advance.x;
        FT_BBox r0, h0, r1, h1;
        ref->Outline_Get_CBox(&rf->glyph->outline, &r0);
        hon->Outline_Get_CBox(&hf->glyph->outline, &h0);
        ref->GlyphSlot_Embolden(rf->glyph);
        hon->GlyphSlot_Embolden(hf->glyph);
        ref->Outline_Get_CBox(&rf->glyph->outline, &r1);
        hon->Outline_Get_CBox(&hf->glyph->outline, &h1);
        if (rf->glyph->outline.n_points > 0) {
            long rgrow = (r1.xMax - r1.xMin) - (r0.xMax - r0.xMin);
            long hgrow = (h1.xMax - h1.xMin) - (h0.xMax - h0.xMin);
            CHECK(labs(rgrow - hgrow) <= 6, "'%c' embolden width growth %ld vs %ld", *c, rgrow, hgrow);
            CHECK(labs((rf->glyph->advance.x - r_adv0) - (hf->glyph->advance.x - h_adv0)) <= 2,
                  "'%c' embolden advance delta %ld vs %ld", *c, rf->glyph->advance.x - r_adv0,
                  hf->glyph->advance.x - h_adv0);
        }

        /* Skia path: translate outline into bitmap space, FT_Outline_Get_Bitmap into caller memory. */
        ref->Load_Glyph(rf, rg, FT_LOAD_NO_HINTING);
        hon->Load_Glyph(hf, hg, FT_LOAD_NO_HINTING);
        FT_BBox cb;
        ref->Outline_Get_CBox(&rf->glyph->outline, &cb);
        cb.xMin &= ~63; cb.yMin &= ~63; cb.xMax = (cb.xMax + 63) & ~63; cb.yMax = (cb.yMax + 63) & ~63;
        unsigned w = (unsigned)((cb.xMax - cb.xMin) >> 6), h = (unsigned)((cb.yMax - cb.yMin) >> 6);
        if (w && h) {
            unsigned char *rbuf = calloc((size_t)w * h, 1), *hbuf = calloc((size_t)w * h, 1);
            FT_Bitmap rb = {h, w, (int)w, rbuf, 256, FT_PIXEL_MODE_GRAY, 0, NULL};
            FT_Bitmap hb = rb;
            hb.buffer = hbuf;
            ref->Outline_Translate(&rf->glyph->outline, -cb.xMin, -cb.yMin);
            hon->Outline_Translate(&hf->glyph->outline, -cb.xMin, -cb.yMin);
            ref->Outline_Get_Bitmap(ref->lib, &rf->glyph->outline, &rb);
            hon->Outline_Get_Bitmap(hon->lib, &hf->glyph->outline, &hb);
            double ri = ink(&rb), hi = ink(&hb);
            CHECK(ri == 0 || (hi / ri > 0.9 && hi / ri < 1.35),
                  "'%c' FT_Outline_Get_Bitmap ink %.1f vs %.1f", *c, ri, hi);
            free(rbuf);
            free(hbuf);
        }

        /* FT_Glyph path (Cairo / GTK legacy): Get_Glyph -> Copy -> To_Bitmap with origin. */
        hon->Load_Glyph(hf, hg, FT_LOAD_NO_HINTING);
        FT_Glyph g = NULL, g2 = NULL;
        if (hon->Get_Glyph(hf->glyph, &g) == 0 && hon->Glyph_Copy(g, &g2) == 0) {
            FT_Outline *o = &((FT_OutlineGlyph)g)->outline;
            FT_Pos x0 = o->n_points ? o->points[0].x : 0;
            FT_Vector origin = {32, 0};
            CHECK(hon->Glyph_To_Bitmap(&g2, FT_RENDER_MODE_NORMAL, &origin, 1) == 0,
                  "'%c' FT_Glyph_To_Bitmap", *c);
            CHECK(!o->n_points || o->points[0].x == x0, "'%c' Glyph_To_Bitmap mutated source glyph", *c);
            hon->Done_Glyph(g2);
            hon->Done_Glyph(g);
        } else {
            CHECK(0, "'%c' FT_Get_Glyph/FT_Glyph_Copy failed", *c);
        }
    }

    if (ink_n) {
        double ratio = ink_ratio_sum / ink_n;
        printf("  mean ink ratio honey/freetype (stem darkening): %+.2f%%\n", (ratio - 1) * 100);
        CHECK(ratio > 1.0 && ratio < 1.30, "stem darkening ink ratio %.3f outside (1.00, 1.30)", ratio);
    }

    ref->Done_Face(rf);
    hon->Done_Face(hf);
}

static void compare_variable(Engine *ref, Engine *hon, const char *path) {
    FT_Face rf, hf;
    printf("\n== variable font %s\n", path);
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) {
        CHECK(0, "FT_New_Face failed");
        return;
    }
    FT_MM_Var *rm = NULL, *hm = NULL;
    FT_Error re = ref->Get_MM_Var(rf, &rm);
    FT_Error he = hon->Get_MM_Var(hf, &hm);
    CHECK(re == he, "FT_Get_MM_Var error %d vs %d", re, he);
    if (!re && !he && rm && hm) {
        CHECK(rm->num_axis == hm->num_axis, "num_axis %u vs %u", rm->num_axis, hm->num_axis);
        CHECK(rm->num_namedstyles == hm->num_namedstyles, "num_namedstyles %u vs %u",
              rm->num_namedstyles, hm->num_namedstyles);
        for (FT_UInt a = 0; a < rm->num_axis && a < hm->num_axis; a++) {
            CHECK(rm->axis[a].tag == hm->axis[a].tag && rm->axis[a].minimum == hm->axis[a].minimum &&
                      rm->axis[a].def == hm->axis[a].def && rm->axis[a].maximum == hm->axis[a].maximum,
                  "axis %u mismatch", a);
        }
        for (FT_UInt i = 0; i < rm->num_namedstyles && i < hm->num_namedstyles; i++) {
            CHECK(rm->namedstyle[i].strid == hm->namedstyle[i].strid &&
                      rm->namedstyle[i].coords[0] == hm->namedstyle[i].coords[0],
                  "named style %u mismatch", i);
        }
        /* Render 'H' at default and at heaviest weight: ink must grow on both engines. */
        FT_Fixed coords[16];
        for (FT_UInt a = 0; a < rm->num_axis && a < 16; a++) coords[a] = rm->axis[a].def;
        double r_def, h_def, r_heavy, h_heavy;
        for (int pass = 0; pass < 2; pass++) {
            if (pass == 1) {
                for (FT_UInt a = 0; a < rm->num_axis && a < 16; a++)
                    if (rm->axis[a].tag == FT_MAKE_TAG('w', 'g', 'h', 't')) coords[a] = rm->axis[a].maximum;
            }
            ref->Set_Var_Design_Coordinates(rf, rm->num_axis, coords);
            hon->Set_Var_Design_Coordinates(hf, rm->num_axis, coords);
            ref->Set_Char_Size(rf, 16 * 64, 16 * 64, 96, 96);
            hon->Set_Char_Size(hf, 16 * 64, 16 * 64, 96, 96);
            ref->Load_Glyph(rf, ref->Get_Char_Index(rf, 'H'), FT_LOAD_NO_HINTING | FT_LOAD_RENDER);
            hon->Load_Glyph(hf, hon->Get_Char_Index(hf, 'H'), FT_LOAD_NO_HINTING | FT_LOAD_RENDER);
            double ri = ink(&rf->glyph->bitmap), hi = ink(&hf->glyph->bitmap);
            if (pass == 0) { r_def = ri; h_def = hi; } else { r_heavy = ri; h_heavy = hi; }
        }
        printf("  'H' ink default->heavy: freetype %.1f->%.1f honey %.1f->%.1f\n", r_def, r_heavy,
               h_def, h_heavy);
        CHECK(h_heavy / h_def > 0.8 * (r_heavy / r_def), "variation axis ignored by Honey");
    }
    if (rm) ref->Done_MM_Var(ref->lib, rm);
    if (hm) hon->Done_MM_Var(hon->lib, hm);

    /* Named instance through face_index (how fontconfig hands instances to Qt/Cairo). */
    FT_Face ri, hi;
    if (rm || 1) {
        if (ref->New_Face(ref->lib, path, (FT_Long)(3 << 16), &ri) == 0) {
            FT_Error e = hon->New_Face(hon->lib, path, (FT_Long)(3 << 16), &hi);
            CHECK(e == 0, "named instance face_index 0x30000 rejected");
            if (e == 0) {
                CHECK(strcmp(ri->style_name, hi->style_name) == 0, "instance style '%s' vs '%s'",
                      ri->style_name, hi->style_name);
                hon->Done_Face(hi);
            }
            ref->Done_Face(ri);
        }
    }
    ref->Done_Face(rf);
    hon->Done_Face(hf);
}

/* Byte-exact FT_Bitmap_Embolden on identical malloc'd inputs (both engines free with free()). */
static void embolden_case(Engine *ref, Engine *hon, unsigned char mode, int w, int h, int pitch,
                          FT_Pos xs, FT_Pos ys, const char *label) {
    FT_Bitmap rb, hb;
    ref->Bitmap_Init(&rb);
    hon->Bitmap_Init(&hb);
    int ap = abs(pitch);
    unsigned char *src = malloc((size_t)ap * h);
    for (int i = 0; i < ap * h; i++) src[i] = (unsigned char)((i * 73 + 41) % 251);
    if (mode == FT_PIXEL_MODE_GRAY)
        for (int i = 0; i < ap * h; i++) src[i] = (i % 5 == 0) ? 0 : src[i];
    rb.width = hb.width = (unsigned)w;
    rb.rows = hb.rows = (unsigned)h;
    rb.pitch = hb.pitch = pitch;
    rb.pixel_mode = hb.pixel_mode = mode;
    rb.num_grays = hb.num_grays = mode == FT_PIXEL_MODE_MONO ? 2 : 256;
    rb.buffer = malloc((size_t)ap * h);
    hb.buffer = malloc((size_t)ap * h);
    memcpy(rb.buffer, src, (size_t)ap * h);
    memcpy(hb.buffer, src, (size_t)ap * h);
    FT_Error re = ref->Bitmap_Embolden(ref->lib, &rb, xs, ys);
    FT_Error he = hon->Bitmap_Embolden(hon->lib, &hb, xs, ys);
    CHECK(re == he, "Bitmap_Embolden %s error %d vs %d", label, re, he);
    CHECK(rb.width == hb.width && rb.rows == hb.rows && rb.pitch == hb.pitch,
          "Bitmap_Embolden %s geometry %ux%u/%d vs %ux%u/%d", label, rb.width, rb.rows, rb.pitch,
          hb.width, hb.rows, hb.pitch);
    if (!re && !he && rb.rows == hb.rows && rb.pitch == hb.pitch) {
        int diff = 0;
        int bytes = mode == FT_PIXEL_MODE_MONO ? (int)(rb.width + 7) / 8 : (int)rb.width;
        for (unsigned y = 0; y < rb.rows; y++)
            for (int x = 0; x < bytes; x++)
                diff += rb.buffer[y * abs(rb.pitch) + x] != hb.buffer[y * abs(hb.pitch) + x];
        CHECK(diff == 0, "Bitmap_Embolden %s: %d bytes differ", label, diff);
    }
    ref->Bitmap_Done(ref->lib, &rb);
    hon->Bitmap_Done(hon->lib, &hb);
    free(src);
}

static void outline_check_case(Engine *ref, Engine *hon, short n_points, short n_contours,
                               const short *ends, const char *label) {
    FT_Vector pts[8] = {{0}};
    unsigned char tags[8] = {1, 1, 1, 1, 1, 1, 1, 1};
    short cont[4];
    memcpy(cont, ends, sizeof(short) * (size_t)(n_contours > 0 ? n_contours : 0));
    FT_Outline o = {0};
    o.n_points = n_points;
    o.n_contours = n_contours;
    o.points = pts;
    o.tags = tags;
    o.contours = (void *)cont;
    FT_Error re = ref->Outline_Check(&o), he = hon->Outline_Check(&o);
    CHECK((re == 0) == (he == 0), "Outline_Check %s: %d vs %d", label, re, he);
}

/* Ink of an outline rasterised by one engine, so two outlines are compared on geometry alone. */
static double outline_ink(Engine *e, FT_Outline *o) {
    FT_BBox b;
    e->Outline_Get_CBox(o, &b);
    FT_Pos x0 = b.xMin & ~63, y0 = b.yMin & ~63;
    int w = (int)(((b.xMax + 63) & ~63) - x0) >> 6, h = (int)(((b.yMax + 63) & ~63) - y0) >> 6;
    if (w <= 0 || h <= 0) return 0;
    FT_Bitmap bm = {0};
    bm.width = (unsigned)w;
    bm.rows = (unsigned)h;
    bm.pitch = w;
    bm.pixel_mode = FT_PIXEL_MODE_GRAY;
    bm.num_grays = 256;
    bm.buffer = calloc((size_t)w * h, 1);
    e->Outline_Translate(o, -x0, -y0);
    e->Outline_Get_Bitmap(e->lib, o, &bm);
    e->Outline_Translate(o, x0, y0);
    double v = ink(&bm);
    free(bm.buffer);
    return v;
}

static void compare_gnome_api(Engine *ref, Engine *hon, const char *path) {
    printf("\n== GNOME API (WebKitGTK, poppler, Pillow, libaribcaption) %s\n", path);

    /* FT_Bitmap_Embolden: gray and mono, both flows, several strengths. */
    embolden_case(ref, hon, FT_PIXEL_MODE_GRAY, 9, 7, 9, 64, 64, "gray 1x1");
    embolden_case(ref, hon, FT_PIXEL_MODE_GRAY, 9, 7, 12, 64, 0, "gray x1 padded pitch");
    embolden_case(ref, hon, FT_PIXEL_MODE_GRAY, 9, 7, -9, 128, 64, "gray 2x1 negative pitch");
    embolden_case(ref, hon, FT_PIXEL_MODE_GRAY, 5, 4, 5, 0, 0, "gray no-op");
    embolden_case(ref, hon, FT_PIXEL_MODE_MONO, 13, 6, 2, 64, 64, "mono 1x1");
    embolden_case(ref, hon, FT_PIXEL_MODE_MONO, 13, 6, 4, 192, 0, "mono x3 padded pitch");
    embolden_case(ref, hon, FT_PIXEL_MODE_GRAY, 9, 7, 9, -64, 0, "gray negative strength");

    /* FT_Outline_Check. */
    short ok[] = {3, 7}, bad_order[] = {5, 3}, bad_end[] = {3, 6}, oob[] = {9};
    outline_check_case(ref, hon, 8, 2, ok, "valid");
    outline_check_case(ref, hon, 0, 0, ok, "empty");
    outline_check_case(ref, hon, 8, 2, bad_order, "decreasing ends");
    outline_check_case(ref, hon, 8, 2, bad_end, "last end != n_points-1");
    outline_check_case(ref, hon, 8, 1, oob, "end out of range");
    outline_check_case(ref, hon, 8, 0, ok, "points without contours");

    FT_Face rf, hf;
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) {
        CHECK(0, "FT_New_Face failed");
        return;
    }

    /* FT_Request_Size: every request type, as Pillow (NOMINAL @ 72 dpi) and others use it. */
    struct { FT_Size_Request_Type t; FT_Long w, h; FT_UInt hr, vr; const char *n; } reqs[] = {
        {FT_SIZE_REQUEST_TYPE_NOMINAL, 13 * 64, 13 * 64, 72, 72, "nominal 13pt@72"},
        {FT_SIZE_REQUEST_TYPE_NOMINAL, 10 * 64, 0, 96, 96, "nominal width only @96"},
        {FT_SIZE_REQUEST_TYPE_NOMINAL, 0, 15 * 64, 0, 0, "nominal height only px"},
        {FT_SIZE_REQUEST_TYPE_REAL_DIM, 20 * 64, 20 * 64, 0, 0, "real_dim 20px"},
        {FT_SIZE_REQUEST_TYPE_BBOX, 24 * 64, 24 * 64, 0, 0, "bbox 24px"},
        {FT_SIZE_REQUEST_TYPE_CELL, 9 * 64, 18 * 64, 0, 0, "cell 9x18"},
        {FT_SIZE_REQUEST_TYPE_SCALES, 0x8000, 0, 0, 0, "scales 0.5"},
    };
    for (size_t i = 0; i < sizeof reqs / sizeof *reqs; i++) {
        FT_Size_RequestRec rq = {reqs[i].t, reqs[i].w, reqs[i].h, reqs[i].hr, reqs[i].vr};
        FT_Error re = ref->Request_Size(rf, &rq), he = hon->Request_Size(hf, &rq);
        CHECK(re == he, "Request_Size %s error %d vs %d", reqs[i].n, re, he);
        FT_Size_Metrics *rm = &rf->size->metrics, *hm = &hf->size->metrics;
        CHECK(labs(rm->x_scale - hm->x_scale) <= 2 && labs(rm->y_scale - hm->y_scale) <= 2 &&
                  rm->x_ppem == hm->x_ppem && rm->y_ppem == hm->y_ppem &&
                  rm->ascender == hm->ascender && rm->descender == hm->descender,
              "Request_Size %s: scale %ld/%ld ppem %u/%u asc %ld vs scale %ld/%ld ppem %u/%u asc %ld",
              reqs[i].n, rm->x_scale, rm->y_scale, rm->x_ppem, rm->y_ppem, rm->ascender,
              hm->x_scale, hm->y_scale, hm->x_ppem, hm->y_ppem, hm->ascender);
    }

    /* Skia/WebKit bitmap flow: own the slot bitmap, embolden it in place, then reload. */
    ref->Set_Char_Size(rf, 12 * 64, 12 * 64, 96, 96);
    hon->Set_Char_Size(hf, 12 * 64, 12 * 64, 96, 96);
    for (int pass = 0; pass < 3; pass++) {
        FT_UInt rg = ref->Get_Char_Index(rf, 'a' + pass), hg = hon->Get_Char_Index(hf, 'a' + pass);
        ref->Load_Glyph(rf, rg, FT_LOAD_NO_HINTING | FT_LOAD_RENDER);
        hon->Load_Glyph(hf, hg, FT_LOAD_NO_HINTING | FT_LOAD_RENDER);
        FT_Error re = ref->GlyphSlot_Own_Bitmap(rf->glyph), he = hon->GlyphSlot_Own_Bitmap(hf->glyph);
        CHECK(re == 0 && he == 0, "GlyphSlot_Own_Bitmap %d vs %d", re, he);
        unsigned rw = rf->glyph->bitmap.width, hw = hf->glyph->bitmap.width;
        re = ref->Bitmap_Embolden(ref->lib, &rf->glyph->bitmap, 64, 0);
        he = hon->Bitmap_Embolden(hon->lib, &hf->glyph->bitmap, 64, 0);
        CHECK(re == he && rf->glyph->bitmap.width == rw + 1 && hf->glyph->bitmap.width == hw + 1,
              "slot Bitmap_Embolden '%c': err %d/%d width %u->%u vs %u->%u", 'a' + pass, re, he, rw,
              rf->glyph->bitmap.width, hw, hf->glyph->bitmap.width);
    }

    /* Stroker: Pillow's stroke_width text and ARIB captions. */
    FT_Stroker rs, hs;
    CHECK(ref->Stroker_New(ref->lib, &rs) == 0 && hon->Stroker_New(hon->lib, &hs) == 0, "Stroker_New");
    const FT_Fixed radius = 64; /* 1 px */
    ref->Stroker_Set(rs, radius, FT_STROKER_LINECAP_ROUND, FT_STROKER_LINEJOIN_ROUND, 0);
    hon->Stroker_Set(hs, radius, FT_STROKER_LINECAP_ROUND, FT_STROKER_LINEJOIN_ROUND, 0);
    const char *probe = "OHae";
    for (const char *c = probe; *c; c++) {
        for (int mode = 0; mode < 3; mode++) {
            FT_UInt rg = ref->Get_Char_Index(rf, (unsigned char)*c), hg = hon->Get_Char_Index(hf, (unsigned char)*c);
            ref->Load_Glyph(rf, rg, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            hon->Load_Glyph(hf, hg, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            FT_Glyph rgl, hgl;
            ref->Get_Glyph(rf->glyph, &rgl);
            hon->Get_Glyph(hf->glyph, &hgl);
            FT_Error re, he;
            const char *mname = mode == 0 ? "stroke" : mode == 1 ? "outside border" : "inside border";
            if (mode == 0) {
                re = ref->Glyph_Stroke(&rgl, rs, 1);
                he = hon->Glyph_Stroke(&hgl, hs, 1);
            } else {
                re = ref->Glyph_StrokeBorder(&rgl, rs, mode == 2, 1);
                he = hon->Glyph_StrokeBorder(&hgl, hs, mode == 2, 1);
            }
            CHECK(re == he, "'%c' %s error %d vs %d", *c, mname, re, he);
            if (!re && !he) {
                FT_OutlineGlyph ro = (FT_OutlineGlyph)rgl, ho = (FT_OutlineGlyph)hgl;
                CHECK(ref->Outline_Check(&ro->outline) == 0 && hon->Outline_Check(&ho->outline) == 0,
                      "'%c' %s produced an invalid outline", *c, mname);
                FT_BBox rb, hb;
                ref->Outline_Get_CBox(&ro->outline, &rb);
                hon->Outline_Get_CBox(&ho->outline, &hb);
                /* Mitre vs round joins differ only at corners: the box agrees within 1 px. */
                CHECK(labs(rb.xMin - hb.xMin) <= 64 && labs(rb.xMax - hb.xMax) <= 64 &&
                          labs(rb.yMin - hb.yMin) <= 64 && labs(rb.yMax - hb.yMax) <= 64,
                      "'%c' %s cbox [%ld %ld %ld %ld] vs [%ld %ld %ld %ld]", *c, mname, rb.xMin,
                      rb.yMin, rb.xMax, rb.yMax, hb.xMin, hb.yMin, hb.xMax, hb.yMax);
                CHECK(ro->outline.n_contours == ho->outline.n_contours, "'%c' %s contours %d vs %d",
                      *c, mname, ro->outline.n_contours, ho->outline.n_contours);
                /* Stroke geometry only: both outlines go through FreeType's rasteriser. */
                double ri = outline_ink(ref, &ro->outline), hi = outline_ink(ref, &ho->outline);
                printf("  '%c' %-14s ink freetype %6.1f honey %6.1f\n", *c, mname, ri, hi);
                CHECK(ri > 0 && fabs(hi / ri - 1) < 0.08, "'%c' %s ink %.1f vs %.1f", *c, mname, ri, hi);
            }
            ref->Done_Glyph(rgl);
            hon->Done_Glyph(hgl);
        }
    }
    /* Other joins on corner-heavy glyphs: bevel, and mitre whose limit clips the apex of 'A'. */
    struct { FT_Stroker_LineJoin j; FT_Fixed lim; const char *n; } joins[] = {
        {FT_STROKER_LINEJOIN_BEVEL, 0, "bevel"},
        {FT_STROKER_LINEJOIN_MITER_FIXED, 4 << 16, "mitre 4"},
        {FT_STROKER_LINEJOIN_MITER_FIXED, 16 << 16, "mitre 16"},
    };
    for (size_t j = 0; j < sizeof joins / sizeof *joins; j++) {
        ref->Stroker_Set(rs, radius, FT_STROKER_LINECAP_BUTT, joins[j].j, joins[j].lim);
        hon->Stroker_Set(hs, radius, FT_STROKER_LINECAP_BUTT, joins[j].j, joins[j].lim);
        for (const char *c = "HAV"; *c; c++) {
            ref->Load_Glyph(rf, ref->Get_Char_Index(rf, (unsigned char)*c), FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            hon->Load_Glyph(hf, hon->Get_Char_Index(hf, (unsigned char)*c), FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
            FT_Glyph rgl, hgl;
            ref->Get_Glyph(rf->glyph, &rgl);
            hon->Get_Glyph(hf->glyph, &hgl);
            if (!ref->Glyph_StrokeBorder(&rgl, rs, 0, 1) && !hon->Glyph_StrokeBorder(&hgl, hs, 0, 1)) {
                double ri = outline_ink(ref, &((FT_OutlineGlyph)rgl)->outline);
                double hi = outline_ink(ref, &((FT_OutlineGlyph)hgl)->outline);
                printf("  '%c' %-14s ink freetype %6.1f honey %6.1f\n", *c, joins[j].n, ri, hi);
                CHECK(ri > 0 && fabs(hi / ri - 1) < 0.05, "'%c' %s ink %.1f vs %.1f", *c, joins[j].n, ri, hi);
            } else {
                CHECK(0, "'%c' %s StrokeBorder failed", *c, joins[j].n);
            }
            ref->Done_Glyph(rgl);
            hon->Done_Glyph(hgl);
        }
    }
    ref->Stroker_Done(rs);
    hon->Stroker_Done(hs);
    ref->Done_Face(rf);
    hon->Done_Face(hf);
}

/* Skia shares one FT_Face between text sizes: each scaler context owns an FT_Size and activates it
 * before loading. Sizes must be independent, and the active one must drive glyph loading. */
static void compare_sizes_and_advances(Engine *ref, Engine *hon, const char *path) {
    printf("\n== FT_Size objects and FT_Get_Advance %s\n", path);
    FT_Face rf, hf;
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) {
        CHECK(0, "FT_New_Face failed");
        return;
    }
    FT_Size ra, rb, ha, hb;
    CHECK(ref->New_Size(rf, &ra) == 0 && hon->New_Size(hf, &ha) == 0, "New_Size A");
    CHECK(ref->New_Size(rf, &rb) == 0 && hon->New_Size(hf, &hb) == 0, "New_Size B");
    ref->Activate_Size(ra); hon->Activate_Size(ha);
    ref->Set_Char_Size(rf, 0, 16 * 64, 72, 72); hon->Set_Char_Size(hf, 0, 16 * 64, 72, 72);
    ref->Activate_Size(rb); hon->Activate_Size(hb);
    ref->Set_Char_Size(rf, 0, 13 * 64, 72, 72); hon->Set_Char_Size(hf, 0, 13 * 64, 72, 72);
    CHECK(rf->size == rb && hf->size == hb, "active size is the last activated one");
    CHECK(ra->metrics.y_ppem == 16 && ha->metrics.y_ppem == 16 && rb->metrics.y_ppem == 13 &&
              hb->metrics.y_ppem == 13,
          "per-size ppem: freetype %u/%u honey %u/%u", ra->metrics.y_ppem, rb->metrics.y_ppem,
          ha->metrics.y_ppem, hb->metrics.y_ppem);
    for (int pass = 0; pass < 2; pass++) {
        FT_Size r = pass ? rb : ra, h = pass ? hb : ha;
        ref->Activate_Size(r); hon->Activate_Size(h);
        FT_UInt g = ref->Get_Char_Index(rf, 'H');
        ref->Load_Glyph(rf, g, FT_LOAD_NO_HINTING | FT_LOAD_RENDER);
        hon->Load_Glyph(hf, hon->Get_Char_Index(hf, 'H'), FT_LOAD_NO_HINTING | FT_LOAD_RENDER);
        CHECK(labs(rf->glyph->advance.x - hf->glyph->advance.x) <= 1 &&
                  abs((int)rf->glyph->bitmap.rows - (int)hf->glyph->bitmap.rows) <= 2,
              "size %s re-activated: advance %ld vs %ld rows %u vs %u", pass ? "13px" : "16px",
              rf->glyph->advance.x, hf->glyph->advance.x, rf->glyph->bitmap.rows, hf->glyph->bitmap.rows);
    }
    ref->Done_Size(ra); hon->Done_Size(ha);
    CHECK(hf->size == hb, "Done_Size of an inactive size keeps the active one");

    /* FT_Get_Advance units: font units (NO_SCALE) or 16.16 pixels. */
    ref->Activate_Size(rb); hon->Activate_Size(hb);
    struct { FT_Int32 f; const char *n; FT_Fixed tol; } modes[] = {
        {FT_LOAD_NO_SCALE, "NO_SCALE", 0},
        {FT_LOAD_NO_HINTING, "NO_HINTING", 64},
        {FT_LOAD_TARGET_LIGHT, "TARGET_LIGHT", 64},
        {FT_LOAD_DEFAULT, "DEFAULT (hinted)", 65536},
    };
    for (size_t m = 0; m < sizeof modes / sizeof *modes; m++) {
        int bad = 0;
        FT_Fixed worst_r = 0, worst_h = 0;
        for (const char *c = kText; *c; c++) {
            FT_Fixed ra_, ha_;
            FT_Error re = ref->Get_Advance(rf, ref->Get_Char_Index(rf, (unsigned char)*c), modes[m].f, &ra_);
            FT_Error he = hon->Get_Advance(hf, hon->Get_Char_Index(hf, (unsigned char)*c), modes[m].f, &ha_);
            if (re != he || labs(ra_ - ha_) > modes[m].tol) { bad++; worst_r = ra_; worst_h = ha_; }
        }
        CHECK(bad == 0, "Get_Advance %s: %d glyphs differ (e.g. %ld vs %ld)", modes[m].n, bad, worst_r, worst_h);
    }
    FT_Fixed dummy;
    CHECK((ref->Get_Advance(rf, 0xFFFF, FT_LOAD_NO_SCALE, &dummy) != 0) ==
              (hon->Get_Advance(hf, 0xFFFF, FT_LOAD_NO_SCALE, &dummy) != 0),
          "Get_Advance invalid glyph index");

    /* Whole font file (tag 0), as Gecko reads web fonts, and one table for comparison. */
    FT_ULong tags[] = {0, FT_MAKE_TAG('h', 'e', 'a', 'd')};
    for (int i = 0; i < 2; i++) {
        FT_ULong rl = 0, hl = 0;
        FT_Error re = ref->Load_Sfnt_Table(rf, tags[i], 0, NULL, &rl);
        FT_Error he = hon->Load_Sfnt_Table(hf, tags[i], 0, NULL, &hl);
        CHECK(re == he && rl == hl, "Load_Sfnt_Table size, tag %lx: %d/%lu vs %d/%lu", tags[i], re, rl, he, hl);
        if (re || he || rl != hl) continue;
        FT_Byte *rb = calloc(1, rl), *hb = calloc(1, rl);
        re = ref->Load_Sfnt_Table(rf, tags[i], 0, rb, &rl);
        he = hon->Load_Sfnt_Table(hf, tags[i], 0, hb, &hl);
        CHECK(re == he && rl == hl && !memcmp(rb, hb, rl), "Load_Sfnt_Table bytes, tag %lx", tags[i]);
        free(rb); free(hb);
    }
    /* A referenced face survives one FT_Done_Face. */
    CHECK(hon->Reference_Face(hf) == 0 && hon->Done_Face(hf) == 0 && hon->Get_Char_Index(hf, 'A') == ref->Get_Char_Index(rf, 'A'),
          "Reference_Face keeps the face alive");

    /* Ghostscript / ImageMagick entry points. */
    CHECK((ref->Error_String(6) == NULL) == (hon->Error_String(6) == NULL), "Error_String NULL-ness");
    FT_UInt rlen = 16, hlen = 16;
    FT_Fixed wv[16] = {0};
    /* FreeType 2.14.3 dereferences a NULL service pointer for CFF2 variable fonts (Cantarell-VF),
     * so the reference is only queried on TrueType outlines; Honey must answer Invalid_Argument. */
    if (strcmp(ref->Get_Font_Format(rf), "TrueType") == 0) {
        CHECK(ref->Get_MM_WeightVector(rf, &rlen, wv) == hon->Get_MM_WeightVector(hf, &hlen, wv) && rlen == hlen,
              "Get_MM_WeightVector");
        CHECK(ref->Set_MM_WeightVector(rf, 2, wv) == hon->Set_MM_WeightVector(hf, 2, wv), "Set_MM_WeightVector");
        CHECK(ref->Set_MM_Design_Coordinates(rf, 2, wv) == hon->Set_MM_Design_Coordinates(hf, 2, wv),
              "Set_MM_Design_Coordinates");
    } else {
        CHECK(hon->Get_MM_WeightVector(hf, &hlen, wv) == FT_Err_Invalid_Argument && hlen == 16,
              "Get_MM_WeightVector on CFF");
        CHECK(hon->Set_MM_WeightVector(hf, 2, wv) == FT_Err_Invalid_Argument, "Set_MM_WeightVector on CFF");
    }
    CHECK(ref->Get_CMap_Format(NULL) == hon->Get_CMap_Format(NULL), "Get_CMap_Format(NULL)");
    for (int m = 0; m < rf->num_charmaps; m++) {
        FT_CharMap rc = rf->charmaps[m];
        for (int k = 0; k < hf->num_charmaps; k++) {
            FT_CharMap hc = hf->charmaps[k];
            if (rc->platform_id == hc->platform_id && rc->encoding_id == hc->encoding_id) {
                CHECK(ref->Get_CMap_Format(rc) == hon->Get_CMap_Format(hc), "Get_CMap_Format %d/%d: %ld vs %ld",
                      rc->platform_id, rc->encoding_id, ref->Get_CMap_Format(rc), hon->Get_CMap_Format(hc));
            }
        }
    }
    const char *rfmt = ref->Get_Font_Format(rf), *hfmt = hon->Get_Font_Format(hf);
    CHECK(rfmt && hfmt && strcmp(rfmt, hfmt) == 0, "Get_Font_Format '%s' vs '%s'", rfmt, hfmt);
    ref->Done_Face(rf);
    hon->Done_Face(hf);
}

/* PostScript names of variable faces: named instances and arbitrary coordinates. */
static void compare_ps_names(Engine *ref, Engine *hon, const char *path) {
    FT_Face rf, hf;
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) return;
    FT_MM_Var *mm = NULL;
    ref->Get_MM_Var(rf, &mm);
    unsigned n_inst = mm ? mm->num_namedstyles : 0;
    const char *r = ref->Get_Postscript_Name(rf), *h = hon->Get_Postscript_Name(hf);
    CHECK(r && h && strcmp(r, h) == 0, "%s default PS name '%s' vs '%s'", path, r, h);
    if (mm) {
        FT_Fixed coords[16];
        for (FT_UInt a = 0; a < mm->num_axis && a < 16; a++) {
            coords[a] = mm->axis[a].def;
            if (mm->axis[a].tag == FT_MAKE_TAG('w', 'g', 'h', 't')) coords[a] = 550 << 16;
            if (mm->axis[a].tag == FT_MAKE_TAG('o', 'p', 's', 'z')) coords[a] = (FT_Fixed)(13.5 * 65536);
        }
        ref->Set_Var_Design_Coordinates(rf, mm->num_axis, coords);
        hon->Set_Var_Design_Coordinates(hf, mm->num_axis, coords);
        r = ref->Get_Postscript_Name(rf);
        h = hon->Get_Postscript_Name(hf);
        CHECK(r && h && strcmp(r, h) == 0, "arbitrary coordinates PS name '%s' vs '%s'", r, h);
        ref->Done_MM_Var(ref->lib, mm);
    }
    ref->Done_Face(rf);
    hon->Done_Face(hf);
    int bad = 0;
    for (unsigned i = 1; i <= n_inst; i++) {
        if (ref->New_Face(ref->lib, path, (FT_Long)(i << 16), &rf)) continue;
        if (hon->New_Face(hon->lib, path, (FT_Long)(i << 16), &hf)) { ref->Done_Face(rf); bad++; continue; }
        r = ref->Get_Postscript_Name(rf);
        h = hon->Get_Postscript_Name(hf);
        if (!r || !h || strcmp(r, h) != 0) {
            if (bad++ < 3) printf("  [diff] instance %u PS name '%s' vs '%s'\n", i, r, h);
        }
        ref->Done_Face(rf);
        hon->Done_Face(hf);
    }
    CHECK(bad == 0, "%s: %d of %u named-instance PS names differ", path, bad, n_inst);
}

/* ---- COLR / CPAL ------------------------------------------------------------------------------
 * Each engine's paint graph is serialized to text. Opaque paint pointers point into each engine's
 * own copy of the COLR table, so they are printed relative to the glyph's root paint. */
typedef struct { char *buf; size_t len, cap; } Text;

static void tprintf(Text *t, const char *fmt, ...) __attribute__((format(printf, 2, 3)));
static void tprintf(Text *t, const char *fmt, ...) {
    va_list ap;
    for (;;) {
        va_start(ap, fmt);
        int n = vsnprintf(t->buf ? t->buf + t->len : NULL, t->buf ? t->cap - t->len : 0, fmt, ap);
        va_end(ap);
        if (n < 0) return;
        if (t->buf && t->len + (size_t)n < t->cap) { t->len += (size_t)n; return; }
        t->cap = (t->cap + (size_t)n + 1) * 2;
        t->buf = realloc(t->buf, t->cap);
        if (!t->buf) exit(3);
    }
}

static void dump_stops(Engine *e, FT_Face f, Text *t, FT_ColorLine *cl) {
    FT_ColorStop st;
    tprintf(t, " extend=%d n=%u[", cl->extend, cl->color_stop_iterator.num_color_stops);
    while (e->Get_Colorline_Stops(f, &st, &cl->color_stop_iterator))
        tprintf(t, " %ld:%u/%d", st.stop_offset, st.color.palette_index, st.color.alpha);
    tprintf(t, " ]");
}

static void dump_paint(Engine *e, FT_Face f, Text *t, FT_OpaquePaint op, const FT_Byte *root, int depth) {
    FT_COLR_Paint p;
    memset(&p, 0, sizeof p);
    tprintf(t, "\n%*s@%td r%d ", depth, "", op.p - root, op.insert_root_transform);
    if (depth > 48) { tprintf(t, "depth-limit"); return; }
    if (!e->Get_Paint(f, op, &p)) { tprintf(t, "FAIL"); return; }
    tprintf(t, "fmt=%d", p.format);
    switch (p.format) {
    case FT_COLR_PAINTFORMAT_COLR_LAYERS: {
        FT_OpaquePaint lp = { NULL, 0 };
        tprintf(t, " layers=%u", p.u.colr_layers.layer_iterator.num_layers);
        while (e->Get_Paint_Layers(f, &p.u.colr_layers.layer_iterator, &lp)) dump_paint(e, f, t, lp, root, depth + 1);
        break;
    }
    case FT_COLR_PAINTFORMAT_SOLID:
        tprintf(t, " %u/%d", p.u.solid.color.palette_index, p.u.solid.color.alpha);
        break;
    case FT_COLR_PAINTFORMAT_LINEAR_GRADIENT: {
        FT_PaintLinearGradient *g = &p.u.linear_gradient;
        tprintf(t, " %ld,%ld %ld,%ld %ld,%ld", g->p0.x, g->p0.y, g->p1.x, g->p1.y, g->p2.x, g->p2.y);
        dump_stops(e, f, t, &g->colorline);
        break;
    }
    case FT_COLR_PAINTFORMAT_RADIAL_GRADIENT: {
        FT_PaintRadialGradient *g = &p.u.radial_gradient;
        tprintf(t, " %ld,%ld r%ld %ld,%ld r%ld", g->c0.x, g->c0.y, g->r0, g->c1.x, g->c1.y, g->r1);
        dump_stops(e, f, t, &g->colorline);
        break;
    }
    case FT_COLR_PAINTFORMAT_SWEEP_GRADIENT: {
        FT_PaintSweepGradient *g = &p.u.sweep_gradient;
        tprintf(t, " %ld,%ld a%ld..%ld", g->center.x, g->center.y, g->start_angle, g->end_angle);
        dump_stops(e, f, t, &g->colorline);
        break;
    }
    case FT_COLR_PAINTFORMAT_GLYPH:
        tprintf(t, " gid=%u", p.u.glyph.glyphID);
        dump_paint(e, f, t, p.u.glyph.paint, root, depth + 1);
        break;
    case FT_COLR_PAINTFORMAT_COLR_GLYPH:
        tprintf(t, " colr_gid=%u", p.u.colr_glyph.glyphID);
        break;
    case FT_COLR_PAINTFORMAT_TRANSFORM: {
        FT_Affine23 *a = &p.u.transform.affine;
        tprintf(t, " [%ld %ld %ld %ld %ld %ld]", a->xx, a->xy, a->dx, a->yx, a->yy, a->dy);
        dump_paint(e, f, t, p.u.transform.paint, root, depth + 1);
        break;
    }
    case FT_COLR_PAINTFORMAT_TRANSLATE:
        tprintf(t, " %ld,%ld", p.u.translate.dx, p.u.translate.dy);
        dump_paint(e, f, t, p.u.translate.paint, root, depth + 1);
        break;
    case FT_COLR_PAINTFORMAT_SCALE:
        tprintf(t, " %ld,%ld c%ld,%ld", p.u.scale.scale_x, p.u.scale.scale_y, p.u.scale.center_x, p.u.scale.center_y);
        dump_paint(e, f, t, p.u.scale.paint, root, depth + 1);
        break;
    case FT_COLR_PAINTFORMAT_ROTATE:
        tprintf(t, " %ld c%ld,%ld", p.u.rotate.angle, p.u.rotate.center_x, p.u.rotate.center_y);
        dump_paint(e, f, t, p.u.rotate.paint, root, depth + 1);
        break;
    case FT_COLR_PAINTFORMAT_SKEW:
        tprintf(t, " %ld,%ld c%ld,%ld", p.u.skew.x_skew_angle, p.u.skew.y_skew_angle, p.u.skew.center_x, p.u.skew.center_y);
        dump_paint(e, f, t, p.u.skew.paint, root, depth + 1);
        break;
    case FT_COLR_PAINTFORMAT_COMPOSITE:
        tprintf(t, " mode=%d", p.u.composite.composite_mode);
        dump_paint(e, f, t, p.u.composite.source_paint, root, depth + 1);
        dump_paint(e, f, t, p.u.composite.backdrop_paint, root, depth + 1);
        break;
    default:
        break;
    }
}

/* Serializes everything a COLR client can observe about one glyph. */
static void dump_color_glyph(Engine *e, FT_Face f, FT_UInt gid, Text *t) {
    FT_OpaquePaint op = { NULL, 0 };
    FT_ClipBox cb;
    FT_UInt lg, lc;
    FT_LayerIterator li = { 0, 0, NULL };
    t->len = 0;
    if (t->buf) t->buf[0] = 0;
    while (e->Get_Color_Glyph_Layer(f, gid, &lg, &lc, &li)) tprintf(t, " v0:%u/%u", lg, lc);
    if (e->Get_Color_Glyph_ClipBox(f, gid, &cb))
        tprintf(t, " clip=%ld,%ld %ld,%ld %ld,%ld %ld,%ld", cb.bottom_left.x, cb.bottom_left.y, cb.top_left.x,
                cb.top_left.y, cb.top_right.x, cb.top_right.y, cb.bottom_right.x, cb.bottom_right.y);
    if (!e->Get_Color_Glyph_Paint(f, gid, FT_COLOR_INCLUDE_ROOT_TRANSFORM, &op)) {
        tprintf(t, " nopaint");
        return;
    }
    /* A non-NULL paint pointer must be rejected (callers have to reset it). */
    FT_OpaquePaint again = op;
    tprintf(t, " reuse=%d", e->Get_Color_Glyph_Paint(f, gid, FT_COLOR_NO_ROOT_TRANSFORM, &again));
    dump_paint(e, f, t, op, op.p, 0);
}

static void compare_colr(Engine *ref, Engine *hon, const char *path) {
    FT_Face rf, hf;
    printf("\n== COLR/CPAL %s\n", path);
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) {
        printf("  (skipped: cannot open)\n");
        return;
    }
    CHECK(FT_HAS_COLOR(rf) == FT_HAS_COLOR(hf), "FT_HAS_COLOR %d vs %d", FT_HAS_COLOR(rf) != 0, FT_HAS_COLOR(hf) != 0);

    FT_Palette_Data rp, hp;
    memset(&rp, 0, sizeof rp);
    memset(&hp, 0, sizeof hp);
    FT_Error re = ref->Palette_Data_Get(rf, &rp), he = hon->Palette_Data_Get(hf, &hp);
    CHECK(re == he && rp.num_palettes == hp.num_palettes && rp.num_palette_entries == hp.num_palette_entries,
          "palette data err %d/%d palettes %u/%u entries %u/%u", re, he, rp.num_palettes, hp.num_palettes,
          rp.num_palette_entries, hp.num_palette_entries);
    CHECK(!rp.palette_flags == !hp.palette_flags && !rp.palette_name_ids == !hp.palette_name_ids &&
              !rp.palette_entry_name_ids == !hp.palette_entry_name_ids,
          "palette v1 arrays presence differs");
    for (FT_UShort i = 0; i <= rp.num_palettes && rp.num_palettes == hp.num_palettes; i++) {
        FT_Color *rc = NULL, *hc = NULL;
        re = ref->Palette_Select(rf, i, &rc);
        he = hon->Palette_Select(hf, i, &hc);
        int same = re == he && !rc == !hc;
        if (same && !re && rc)
            same = memcmp(rc, hc, sizeof(FT_Color) * rp.num_palette_entries) == 0;
        if (same && !re && rp.palette_flags) same = rp.palette_flags[i] == hp.palette_flags[i];
        CHECK(same, "palette %u: err %d/%d colors differ", i, re, he);
    }
    ref->Palette_Select(rf, 0, NULL);
    hon->Palette_Select(hf, 0, NULL);

    Text rt = { 0 }, ht = { 0 };
    struct { double px; int transform; } cases[] = { { 32, 0 }, { 109, 0 }, { 32, 1 } };
    for (size_t c = 0; c < sizeof cases / sizeof cases[0]; c++) {
        FT_Matrix m = { 0x10000, 0x4000, -0x2000, 0xE000 };
        FT_Vector d = { 640, -320 };
        ref->Set_Char_Size(rf, 0, (FT_F26Dot6)(cases[c].px * 64), 72, 72);
        hon->Set_Char_Size(hf, 0, (FT_F26Dot6)(cases[c].px * 64), 72, 72);
        ref->Set_Transform(rf, cases[c].transform ? &m : NULL, cases[c].transform ? &d : NULL);
        hon->Set_Transform(hf, cases[c].transform ? &m : NULL, cases[c].transform ? &d : NULL);
        long n = rf->num_glyphs, painted = 0, bad = 0;
        for (FT_UInt g = 0; g < (FT_UInt)n; g++) {
            dump_color_glyph(ref, rf, g, &rt);
            dump_color_glyph(hon, hf, g, &ht);
            if (!strstr(rt.buf, "nopaint")) painted++;
            if (strcmp(rt.buf, ht.buf) != 0 && bad++ < 2) {
                printf("  [diff] %.0fpx transform=%d gid %u\n    ref:%.400s\n    hon:%.400s\n", cases[c].px,
                       cases[c].transform, g, rt.buf, ht.buf);
            }
        }
        CHECK(bad == 0, "%.0fpx transform=%d: %ld of %ld glyphs differ (%ld with paint)", cases[c].px,
              cases[c].transform, bad, n, painted);
        if (c == 0) printf("  %ld glyphs, %ld with a COLR v1 paint graph\n", n, painted);
    }
    ref->Set_Transform(rf, NULL, NULL);
    hon->Set_Transform(hf, NULL, NULL);
    free(rt.buf);
    free(ht.buf);
    ref->Done_Face(rf);
    hon->Done_Face(hf);
}

/* `kern` table: FT_HAS_KERNING and every pair of a sample text in the three kerning modes, at
 * sizes below 25 ppem (FreeType scales kerning down there) and above. */
static void compare_kerning(Engine *ref, Engine *hon, const char *path) {
    FT_Face rf, hf;
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) return;
    static const FT_Long mf[] = { 0, 1, -1, 0x8000, -0x8000, 0x7FFF, -0x7FFF, 0x18000, -0x18000, 123456, -98765,
                                  0x10000, -0x10000, 0x7FFFFFFF, -0x7FFFFFFF, 0x123456789L, -0x123456789L };
    int mbad = 0;
    for (size_t i = 0; i < sizeof mf / sizeof mf[0]; i++)
        for (size_t j = 0; j < sizeof mf / sizeof mf[0]; j++)
            if (ref->MulFix(mf[i], mf[j]) != hon->MulFix(mf[i], mf[j]) && mbad++ < 3)
                printf("  [diff] FT_MulFix(%ld, %ld): %ld vs %ld\n", mf[i], mf[j], ref->MulFix(mf[i], mf[j]),
                       hon->MulFix(mf[i], mf[j]));
    CHECK(mbad == 0, "FT_MulFix: %d of %zu products differ", mbad, (sizeof mf / sizeof mf[0]) * (sizeof mf / sizeof mf[0]));
    CHECK(FT_HAS_KERNING(rf) == FT_HAS_KERNING(hf), "%s FT_HAS_KERNING %d vs %d", path,
          FT_HAS_KERNING(rf) != 0, FT_HAS_KERNING(hf) != 0);
    const char *text = "AVATAR Type LTA Wa Yo P. F, To Tr Ty Vo We Ya AWAY \"quoted\" 7/4 L'Y";
    double sizes[] = { 10, 13.5, 40 };
    int bad = 0, total = 0;
    for (size_t s = 0; s < sizeof sizes / sizeof sizes[0]; s++) {
        ref->Set_Char_Size(rf, 0, (FT_F26Dot6)(sizes[s] * 64), 96, 96);
        hon->Set_Char_Size(hf, 0, (FT_F26Dot6)(sizes[s] * 64), 96, 96);
        for (const char *c = text; c[1]; c++) {
            FT_UInt l = ref->Get_Char_Index(rf, (unsigned char)c[0]), r = ref->Get_Char_Index(rf, (unsigned char)c[1]);
            for (FT_UInt mode = 0; mode <= 2; mode++) {
                FT_Vector a = { 1, 1 }, b = { 2, 2 };
                FT_Error ea = ref->Get_Kerning(rf, l, r, mode, &a), eb = hon->Get_Kerning(hf, l, r, mode, &b);
                total++;
                if (ea != eb || a.x != b.x || a.y != b.y) {
                    if (bad++ < 3)
                        printf("  [diff] %s %.1fpx '%c%c' mode %u: (%ld,%ld) vs (%ld,%ld)\n", path, sizes[s], c[0],
                               c[1], mode, a.x, a.y, b.x, b.y);
                }
            }
        }
    }
    CHECK(bad == 0, "%s: %d of %d kerning queries differ", path, bad, total);
    ref->Done_Face(rf);
    hon->Done_Face(hf);
}

/* Character iteration (fontconfig builds every charset this way): FT_Get_First_Char and
 * FT_Get_Next_Char must visit the same (code point, glyph) pairs in the same order. */
static void compare_char_iteration(Engine *ref, Engine *hon, const char *path) {
    FT_Face rf, hf;
    if (ref->New_Face(ref->lib, path, 0, &rf) || hon->New_Face(hon->lib, path, 0, &hf)) return;
    FT_UInt rg = 0, hg = 0;
    FT_ULong rc = ref->Get_First_Char(rf, &rg), hc = hon->Get_First_Char(hf, &hg);
    long n = 0, bad = 0;
    while (rg != 0 || hg != 0) {
        if (rc != hc || rg != hg) {
            if (bad++ < 3) printf("  [diff] %s char #%ld: U+%04lX/%u vs U+%04lX/%u\n", path, n, rc, rg, hc, hg);
            if (bad > 50) break;
        }
        n++;
        if (rg) rc = ref->Get_Next_Char(rf, rc, &rg);
        if (hg) hc = hon->Get_Next_Char(hf, hc, &hg);
    }
    CHECK(bad == 0, "%s: %ld of %ld mapped characters differ", path, bad, n);
    ref->Done_Face(rf);
    hon->Done_Face(hf);
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s libhoney_shim.so [fonts...]\n", argv[0]);
        return 2;
    }
    Engine ref, hon;
    load_engine(&ref, "freetype", "/usr/lib64/libfreetype.so.6");
    load_engine(&hon, "honey", argv[1]);

    /* KDE (Noto, DejaVu) and GNOME (Adwaita, Cantarell, Inter) defaults; absent files are skipped
     * so the same harness runs on either testbed VM. */
    const char *defaults[] = {
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Italic.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Italic.ttf",
        "/usr/share/fonts/adwaita-mono-fonts/AdwaitaMono-Regular.ttf",
        "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
        "/usr/share/fonts/abattis-cantarell-vf-fonts/Cantarell-VF.otf",
        NULL,
    };
    const char *variable[] = {
        "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
        "/usr/share/fonts/rsms-inter-vf-fonts/InterVariable.ttf",
        "/usr/share/fonts/abattis-cantarell-vf-fonts/Cantarell-VF.otf",
        NULL,
    };
    const char **fonts = argc > 2 ? (const char **)&argv[2] : defaults;
    int tested = 0;
    for (int i = 0; fonts[i]; i++) {
        if (argc <= 2 && access(fonts[i], R_OK) != 0) continue;
        compare_font(&ref, &hon, fonts[i], 10.0);
        compare_font(&ref, &hon, fonts[i], 13.5);
        tested++;
    }
    for (int i = 0; argc <= 2 && variable[i]; i++) {
        if (access(variable[i], R_OK) != 0) continue;
        compare_variable(&ref, &hon, variable[i]);
        tested++;
    }
    CHECK(tested > 0, "no fonts found to compare");
    for (int i = 0; argc <= 2 && defaults[i]; i++) {
        if (access(defaults[i], R_OK) == 0) {
            compare_gnome_api(&ref, &hon, defaults[i]);
            break;
        }
    }
    for (int i = 0; argc <= 2 && defaults[i]; i++) {
        if (access(defaults[i], R_OK) == 0) compare_sizes_and_advances(&ref, &hon, defaults[i]);
    }
    for (int i = 0; argc <= 2 && variable[i]; i++) {
        if (access(variable[i], R_OK) == 0) {
            printf("\n== PostScript names %s\n", variable[i]);
            compare_ps_names(&ref, &hon, variable[i]);
        }
    }

    for (int i = 0; argc <= 2 && defaults[i]; i++)
        if (access(defaults[i], R_OK) == 0) compare_kerning(&ref, &hon, defaults[i]);

    for (int i = 0; argc <= 2 && defaults[i]; i++)
        if (access(defaults[i], R_OK) == 0) compare_char_iteration(&ref, &hon, defaults[i]);

    const char *color_fonts[] = {
        "/usr/share/fonts/google-noto-color-emoji-fonts/Noto-COLRv1.ttf",
        "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf", /* no COLR: flags and empty palette */
        NULL,
    };
    for (int i = 0; argc <= 2 && color_fonts[i]; i++)
        if (access(color_fonts[i], R_OK) == 0) {
            compare_colr(&ref, &hon, color_fonts[i]);
            compare_char_iteration(&ref, &hon, color_fonts[i]);
        }

    printf("\n=================================================================\n");
    printf("  differential parity: %d passed, %d failed\n", g_pass, g_fail);
    printf("=================================================================\n");
    return g_fail ? 1 : 0;
}
