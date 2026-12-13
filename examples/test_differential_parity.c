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
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_OUTLINE_H
#include FT_GLYPH_H
#include FT_SYNTHESIS_H
#include FT_MULTIPLE_MASTERS_H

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
            CHECK(abs((int)rbm->width - (int)hbm->width) <= 1 && abs((int)rbm->rows - (int)hbm->rows) <= 1,
                  "'%c' q%d bitmap %ux%u vs %ux%u", *c, q, rbm->width, rbm->rows, hbm->width, hbm->rows);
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

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s libhoney_shim.so [fonts...]\n", argv[0]);
        return 2;
    }
    Engine ref, hon;
    load_engine(&ref, "freetype", "/usr/lib64/libfreetype.so.6");
    load_engine(&hon, "honey", argv[1]);

    const char *defaults[] = {
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Italic.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        NULL,
    };
    const char **fonts = argc > 2 ? (const char **)&argv[2] : defaults;
    for (int i = 0; fonts[i]; i++) {
        compare_font(&ref, &hon, fonts[i], 10.0);
        compare_font(&ref, &hon, fonts[i], 13.5);
    }
    compare_variable(&ref, &hon, "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf");

    printf("\n=================================================================\n");
    printf("  differential parity: %d passed, %d failed\n", g_pass, g_fail);
    printf("=================================================================\n");
    return g_fail ? 1 : 0;
}
