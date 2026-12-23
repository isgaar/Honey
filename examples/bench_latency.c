/*
 * Honey vs FreeType latency benchmark.
 *
 * Loads the reference FreeType and Honey side by side (dlopen, RTLD_LOCAL) and times the calls a
 * text stack makes on its hot path: opening faces (fontconfig, first paint), cmap lookups and
 * advances (HarfBuzz shaping), glyph loading and rendering (Cairo/Qt/Skia glyph caches) and the
 * COLR v1 paint lookup (color emoji). Reports nanoseconds per call and the Honey/FreeType ratio.
 *
 * Build:
 *   gcc -O2 -I/usr/include/freetype2 examples/bench_latency.c -o /tmp/bench_latency -ldl
 * Run:
 *   /tmp/bench_latency target/release/libhoney_shim.so
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_COLOR_H

typedef struct {
    const char *name;
    void *h;
    FT_Error (*Init_FreeType)(FT_Library *);
    FT_Error (*New_Face)(FT_Library, const char *, FT_Long, FT_Face *);
    FT_Error (*Done_Face)(FT_Face);
    FT_Error (*Set_Char_Size)(FT_Face, FT_F26Dot6, FT_F26Dot6, FT_UInt, FT_UInt);
    FT_UInt (*Get_Char_Index)(FT_Face, FT_ULong);
    FT_Error (*Load_Glyph)(FT_Face, FT_UInt, FT_Int32);
    FT_Error (*Render_Glyph)(FT_GlyphSlot, FT_Render_Mode);
    FT_Error (*Get_Advance)(FT_Face, FT_UInt, FT_Int32, FT_Fixed *);
    FT_Error (*Get_Kerning)(FT_Face, FT_UInt, FT_UInt, FT_UInt, FT_Vector *);
    FT_Bool (*Get_Color_Glyph_Paint)(FT_Face, FT_UInt, FT_Color_Root_Transform, FT_OpaquePaint *);
    FT_Library lib;
} Eng;

static void *S(Eng *e, const char *n) {
    void *p = dlsym(e->h, n);
    if (!p) {
        fprintf(stderr, "%s: missing %s\n", e->name, n);
        exit(2);
    }
    return p;
}

static void load(Eng *e, const char *name, const char *path) {
    e->name = name;
    e->h = dlopen(path, RTLD_NOW | RTLD_LOCAL | RTLD_DEEPBIND);
    if (!e->h) {
        fprintf(stderr, "dlopen %s: %s\n", path, dlerror());
        exit(2);
    }
#define L(f) *(void **)(&e->f) = S(e, "FT_" #f)
    L(Init_FreeType); L(New_Face); L(Done_Face); L(Set_Char_Size); L(Get_Char_Index); L(Load_Glyph);
    L(Render_Glyph); L(Get_Advance); L(Get_Kerning); L(Get_Color_Glyph_Paint);
#undef L
    e->Init_FreeType(&e->lib);
}

static double now_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e9 + t.tv_nsec;
}

static const char *TEXT =
    "The quick brown fox jumps over the lazy dog. Sphinx of black quartz, judge my vow. "
    "Pack my box with five dozen liquor jugs 0123456789 ¿Qué tal? ñ á é í ó ú";

/* Decodes TEXT into codepoints once. */
static int codepoints(unsigned *out, int max) {
    const unsigned char *s = (const unsigned char *)TEXT;
    int n = 0;
    while (*s && n < max) {
        unsigned c = *s++;
        if (c >= 0xC0) {
            int extra = c >= 0xF0 ? 3 : c >= 0xE0 ? 2 : 1;
            c &= 0x3F >> extra;
            while (extra-- && *s) c = (c << 6) | (*s++ & 0x3F);
        }
        out[n++] = c;
    }
    return n;
}

typedef double (*bench_fn)(Eng *, const char *);

static double b_open(Eng *e, const char *font) {
    int iters = 200;
    double t0 = now_ns();
    for (int i = 0; i < iters; i++) {
        FT_Face f;
        if (e->New_Face(e->lib, font, 0, &f)) return -1;
        e->Done_Face(f);
    }
    return (now_ns() - t0) / iters;
}

static FT_Face open_sized(Eng *e, const char *font, double px) {
    FT_Face f;
    if (e->New_Face(e->lib, font, 0, &f)) return NULL;
    e->Set_Char_Size(f, 0, (FT_F26Dot6)(px * 64), 96, 96);
    return f;
}

static double b_cmap(Eng *e, const char *font) {
    unsigned cp[256];
    int n = codepoints(cp, 256), iters = 2000;
    FT_Face f = open_sized(e, font, 13);
    if (!f) return -1;
    volatile unsigned sink = 0;
    (void)sink;
    double t0 = now_ns();
    for (int k = 0; k < iters; k++)
        for (int i = 0; i < n; i++) sink += e->Get_Char_Index(f, cp[i]);
    double r = (now_ns() - t0) / ((double)iters * n);
    e->Done_Face(f);
    return r;
}

static double b_advance(Eng *e, const char *font) {
    unsigned cp[256];
    int n = codepoints(cp, 256), iters = 2000;
    FT_Face f = open_sized(e, font, 13);
    if (!f) return -1;
    FT_UInt g[256];
    for (int i = 0; i < n; i++) g[i] = e->Get_Char_Index(f, cp[i]);
    FT_Fixed a;
    double t0 = now_ns();
    for (int k = 0; k < iters; k++)
        for (int i = 0; i < n; i++) e->Get_Advance(f, g[i], FT_LOAD_NO_HINTING, &a);
    double r = (now_ns() - t0) / ((double)iters * n);
    e->Done_Face(f);
    return r;
}

static double b_kerning(Eng *e, const char *font) {
    unsigned cp[256];
    int n = codepoints(cp, 256), iters = 2000;
    FT_Face f = open_sized(e, font, 13);
    if (!f) return -1;
    FT_UInt g[256];
    for (int i = 0; i < n; i++) g[i] = e->Get_Char_Index(f, cp[i]);
    FT_Vector v;
    double t0 = now_ns();
    for (int k = 0; k < iters; k++)
        for (int i = 1; i < n; i++) e->Get_Kerning(f, g[i - 1], g[i], FT_KERNING_DEFAULT, &v);
    double r = (now_ns() - t0) / ((double)iters * (n - 1));
    e->Done_Face(f);
    return r;
}

static double b_load(Eng *e, const char *font, FT_Int32 flags, int render, double px) {
    unsigned cp[256];
    int n = codepoints(cp, 256), iters = 40;
    FT_Face f = open_sized(e, font, px);
    if (!f) return -1;
    FT_UInt g[256];
    for (int i = 0; i < n; i++) g[i] = e->Get_Char_Index(f, cp[i]);
    double t0 = now_ns();
    for (int k = 0; k < iters; k++)
        for (int i = 0; i < n; i++) {
            if (e->Load_Glyph(f, g[i], flags)) continue;
            if (render) e->Render_Glyph(f->glyph, FT_RENDER_MODE_NORMAL);
        }
    double r = (now_ns() - t0) / ((double)iters * n);
    e->Done_Face(f);
    return r;
}

static double b_load_outline(Eng *e, const char *font) { return b_load(e, font, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP, 0, 13); }
static double b_render_13(Eng *e, const char *font) { return b_load(e, font, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP, 1, 13); }
static double b_render_48(Eng *e, const char *font) { return b_load(e, font, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP, 1, 48); }
static double b_render_default(Eng *e, const char *font) { return b_load(e, font, FT_LOAD_DEFAULT, 1, 13); }

static double b_colr(Eng *e, const char *font) {
    FT_Face f = open_sized(e, font, 32);
    if (!f) return -1;
    int iters = 20;
    long n = f->num_glyphs;
    double t0 = now_ns();
    for (int k = 0; k < iters; k++)
        for (FT_UInt g = 0; g < (FT_UInt)n; g++) {
            FT_OpaquePaint p = { NULL, 0 };
            e->Get_Color_Glyph_Paint(f, g, FT_COLOR_INCLUDE_ROOT_TRANSFORM, &p);
        }
    double r = (now_ns() - t0) / ((double)iters * n);
    e->Done_Face(f);
    return r;
}

static void row(Eng *ref, Eng *hon, const char *label, bench_fn fn, const char *font) {
    /* warm-up (page cache, lazy symbol binding) */
    fn(ref, font);
    fn(hon, font);
    /* Best of several alternating runs: scheduler noise only ever adds time. */
    double r = fn(ref, font), h = fn(hon, font);
    for (int i = 1; i < 7; i++) {
        double a = fn(ref, font), b = fn(hon, font);
        if (a < r) r = a;
        if (b < h) h = b;
    }
    if (r < 0 || h < 0) {
        printf("  %-34s (no disponible)\n", label);
        return;
    }
    printf("  %-34s %10.0f ns %10.0f ns   x%.2f\n", label, r, h, h / r);
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s libhoney_shim.so\n", argv[0]);
        return 2;
    }
    Eng ref, hon;
    load(&ref, "freetype", "/usr/lib64/libfreetype.so.6");
    load(&hon, "honey", argv[1]);

    const char *fonts[] = {
        "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
        "/usr/share/fonts/abattis-cantarell-vf-fonts/Cantarell-VF.otf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        NULL,
    };
    printf("%-36s %13s %13s   %s\n", "", "FreeType", "Honey", "Honey/FT");
    for (int i = 0; fonts[i]; i++) {
        if (access(fonts[i], R_OK) != 0) continue;
        printf("\n%s\n", fonts[i]);
        row(&ref, &hon, "FT_New_Face + FT_Done_Face", b_open, fonts[i]);
        row(&ref, &hon, "FT_Get_Char_Index", b_cmap, fonts[i]);
        row(&ref, &hon, "FT_Get_Advance", b_advance, fonts[i]);
        row(&ref, &hon, "FT_Get_Kerning", b_kerning, fonts[i]);
        row(&ref, &hon, "FT_Load_Glyph (contorno)", b_load_outline, fonts[i]);
        row(&ref, &hon, "Load + Render 13 px", b_render_13, fonts[i]);
        row(&ref, &hon, "Load + Render 48 px", b_render_48, fonts[i]);
        row(&ref, &hon, "Load DEFAULT + Render 13 px", b_render_default, fonts[i]);
    }
    const char *emoji = "/usr/share/fonts/google-noto-color-emoji-fonts/Noto-COLRv1.ttf";
    if (access(emoji, R_OK) == 0) {
        printf("\n%s\n", emoji);
        row(&ref, &hon, "FT_New_Face + FT_Done_Face", b_open, emoji);
        row(&ref, &hon, "FT_Get_Color_Glyph_Paint", b_colr, emoji);
    }
    return 0;
}
