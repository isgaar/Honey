/*
 * render_hash.c - Hash of everything Honey renders, to prove an optimization changes no pixel.
 *
 * Loads one engine and prints one FNV-1a hash per font covering glyph indices, advances, unhinted
 * outlines and bitmaps (gray, mono, LCD, LCD_V, subpixel shifts, emboldening, FT_Glyph_To_Bitmap
 * and FT_Outline_Get_Bitmap). Run it on two builds and diff the output.
 *
 * Build:  gcc -O2 -I/usr/include/freetype2 examples/render_hash.c -o /tmp/render_hash -ldl
 * Run:    fc-list -f '%{file}\n' | sort -u | /tmp/render_hash target/release/libhoney_shim.so
 */
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_ADVANCES_H
#include FT_GLYPH_H
#include FT_OUTLINE_H

static uint64_t hash;
static long bitmaps;

static void mix(const void *p, size_t n) {
    const unsigned char *b = p;
    for (size_t i = 0; i < n; i++) hash = (hash ^ b[i]) * 0x100000001b3ull;
}

static void mix_long(long v) { mix(&v, sizeof v); }

static void mix_bitmap(const FT_Bitmap *b, int left, int top) {
    mix_long(b->width); mix_long(b->rows); mix_long(b->pitch); mix_long(b->pixel_mode);
    mix_long(left); mix_long(top);
    if (b->buffer) mix(b->buffer, (size_t)abs(b->pitch) * b->rows);
    bitmaps++;
}

#define FN(n) __typeof__(&FT_##n) n = (__typeof__(&FT_##n))dlsym(lib, "FT_" #n); \
    if (!n) { fprintf(stderr, "missing FT_" #n "\n"); return 2; }

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s libhoney_shim.so < font-list\n", argv[0]);
        return 2;
    }
    void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL | RTLD_DEEPBIND);
    if (!lib) {
        fprintf(stderr, "%s\n", dlerror());
        return 2;
    }
    FN(Init_FreeType) FN(New_Face) FN(Done_Face) FN(Set_Char_Size) FN(Get_Char_Index) FN(Load_Glyph)
    FN(Render_Glyph) FN(Get_Advance) FN(Outline_Translate) FN(Outline_Embolden) FN(Outline_Get_Bitmap)
    FN(Get_Glyph) FN(Glyph_To_Bitmap) FN(Done_Glyph)
    long max_glyphs = getenv("HONEY_HASH_MAX") ? atol(getenv("HONEY_HASH_MAX")) : 60;
    static const int sizes[] = {9 * 64, 13 * 64 + 32, 24 * 64, 72 * 64, 200 * 64};
    static const FT_Render_Mode modes[] = {FT_RENDER_MODE_NORMAL, FT_RENDER_MODE_MONO, FT_RENDER_MODE_LCD, FT_RENDER_MODE_LCD_V};
    static unsigned char canvas[96 * 96];
    FT_Library ft;
    if (Init_FreeType(&ft)) return 2;
    char line[4096];
    while (fgets(line, sizeof line, stdin)) {
        line[strcspn(line, "\n")] = 0;
        long instances = 0;
        for (long inst = 0; inst <= instances && inst <= 2; inst++) {
            FT_Face f;
            hash = 0xcbf29ce484222325ull;
            if (New_Face(ft, line, inst << 16, &f)) break;
            if (!inst) instances = f->style_flags >> 16;
            /* Twice, interleaved with a far stride, so a lookup cache cannot hide a wrong entry. */
            for (int pass = 0; pass < 2; pass++)
                for (FT_ULong c = 0; c < 0x3000; c++) {
                    mix_long(Get_Char_Index(f, c));
                    mix_long(Get_Char_Index(f, c * 257 % 0x20000));
                }
            long step = f->num_glyphs / max_glyphs + 1;
            for (size_t s = 0; s < sizeof sizes / sizeof *sizes; s++) {
                Set_Char_Size(f, 0, sizes[s], 72, 72);
                for (long g = 0; g < f->num_glyphs; g += step) {
                    FT_Fixed adv = 0;
                    mix_long(Get_Advance(f, g, FT_LOAD_NO_HINTING, &adv));
                    mix_long(adv);
                    for (int m = 0; m < 7; m++) {
                        /* 0-3 render modes with a quarter-pixel shift each, 4 bold, 5 FT_Glyph, 6 canvas */
                        if (s == 4 && m) break;
                        if (Load_Glyph(f, g, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP)) break;
                        FT_GlyphSlot sl = f->glyph;
                        if (sl->format != FT_GLYPH_FORMAT_OUTLINE) break;
                        if (m == 0) {
                            mix(&sl->metrics, sizeof sl->metrics);
                            mix_long(sl->linearHoriAdvance); mix_long(sl->advance.x);
                            mix(sl->outline.points, sl->outline.n_points * sizeof(FT_Vector));
                            mix(sl->outline.tags, sl->outline.n_points);
                        }
                        if (m < 4) {
                            Outline_Translate(&sl->outline, m * 16, 0);
                            mix_long(Render_Glyph(sl, modes[m]));
                            mix_bitmap(&sl->bitmap, sl->bitmap_left, sl->bitmap_top);
                        } else if (m == 4) {
                            Outline_Embolden(&sl->outline, 40);
                            mix(sl->outline.points, sl->outline.n_points * sizeof(FT_Vector));
                            mix_long(Render_Glyph(sl, FT_RENDER_MODE_NORMAL));
                            mix_bitmap(&sl->bitmap, sl->bitmap_left, sl->bitmap_top);
                        } else if (m == 5) {
                            FT_Glyph gl;
                            if (Get_Glyph(sl, &gl)) break;
                            if (!Glyph_To_Bitmap(&gl, FT_RENDER_MODE_NORMAL, NULL, 1)) {
                                FT_BitmapGlyph bg = (FT_BitmapGlyph)gl;
                                mix_bitmap(&bg->bitmap, bg->left, bg->top);
                            }
                            Done_Glyph(gl);
                        } else {
                            /* Glyphs larger than the canvas exercise clipping on every side. */
                            FT_Bitmap b = {.rows = 96, .width = 96, .pitch = 96, .buffer = canvas, .num_grays = 256, .pixel_mode = FT_PIXEL_MODE_GRAY};
                            memset(canvas, 0, sizeof canvas);
                            Outline_Translate(&sl->outline, -300, -200);
                            mix_long(Outline_Get_Bitmap(ft, &sl->outline, &b));
                            mix_bitmap(&b, 0, 0);
                        }
                    }
                }
            }
            printf("%016llx %s#%ld\n", (unsigned long long)hash, line, inst);
            Done_Face(f);
        }
    }
    fprintf(stderr, "bitmaps %ld\n", bitmaps);
    return 0;
}
