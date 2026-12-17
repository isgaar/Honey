/*
 * sweep_all_fonts.c - Exhaustive glyph-by-glyph comparison of Honey against the
 * reference FreeType over every face of every font file passed on the command
 * line (or read from stdin, one path per line).
 *
 * Both engines are loaded in the same process with dlopen. For every face, every
 * glyph (sampled when a face has more than HONEY_SWEEP_MAX glyphs) is loaded
 * unhinted at several pixel sizes and the following must match exactly:
 *   advance, linearHoriAdvance, glyph metrics, outline contours, points and tags.
 * Bitmap rendering is exercised for crash/size sanity only (Honey dilates on
 * purpose, so coverage differs by design and is checked by the parity harness).
 *
 * Build:  gcc -O2 -I/usr/include/freetype2 examples/sweep_all_fonts.c -o /tmp/sweep -ldl
 * Run:    fc-list -f '%{file}\n' | sort -u | /tmp/sweep /usr/lib64/libfreetype.so.6.* \
 *             target/release/libhoney_shim.so
 */
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <ft2build.h>
#include FT_FREETYPE_H

typedef struct {
    const char *name;
    void *lib;
    FT_Library ft;
    FT_Error (*Init_FreeType)(FT_Library *);
    FT_Error (*Done_FreeType)(FT_Library);
    FT_Error (*New_Face)(FT_Library, const char *, FT_Long, FT_Face *);
    FT_Error (*Done_Face)(FT_Face);
    FT_Error (*Set_Pixel_Sizes)(FT_Face, FT_UInt, FT_UInt);
    FT_Error (*Load_Glyph)(FT_Face, FT_UInt, FT_Int32);
    FT_Error (*Render_Glyph)(FT_GlyphSlot, FT_Render_Mode);
    FT_Error (*Get_Advance)(FT_Face, FT_UInt, FT_Int32, FT_Fixed *);
    double load_ns, render_ns, open_ns;
} Engine;

static double now_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e9 + t.tv_nsec;
}

static int load_engine(Engine *e, const char *path) {
    e->lib = dlopen(path, RTLD_NOW | RTLD_LOCAL | RTLD_DEEPBIND);
    if (!e->lib) {
        fprintf(stderr, "dlopen %s: %s\n", path, dlerror());
        return 0;
    }
#define SYM(n) *(void **)&e->n = dlsym(e->lib, "FT_" #n); if (!e->n) { fprintf(stderr, "missing FT_" #n "\n"); return 0; }
    SYM(Init_FreeType) SYM(Done_FreeType) SYM(New_Face) SYM(Done_Face)
    SYM(Set_Pixel_Sizes) SYM(Load_Glyph) SYM(Render_Glyph) SYM(Get_Advance)
#undef SYM
    return e->Init_FreeType(&e->ft) == 0;
}

static long n_checks, n_fail, n_faces, n_glyphs, n_skipped;
static int verbose_per_cat = 6;
static int shown[16];

/* Per-file failure counters by category, printed after each file that fails. */
enum { C_OPEN, C_FACE, C_LOAD, C_FORMAT, C_ADVANCE, C_METRICS, C_POINTS, C_COORDS, C_RENDER, C_BITMAP, C_GETADV, C_UNSCALED, C_N };
static const char *cat_names[C_N] = {"open", "face", "load", "format", "advance", "metrics", "points", "coords", "render", "bitmap", "get_advance", "unscaled"};
static long cat_file[C_N], cat_total[C_N];
static int cur_cat;

#define FAIL(...) do { n_fail++; cat_file[cur_cat]++; cat_total[cur_cat]++; if (shown[cur_cat]++ < verbose_per_cat) { fprintf(stderr, "  FAIL "); fprintf(stderr, __VA_ARGS__); fputc('\n', stderr); } } while (0)
#define CAT(c) (cur_cat = (c))
#define FAILC(c, ...) do { CAT(c); FAIL(__VA_ARGS__); } while (0)

/* FT_LOAD_NO_SCALE: outline in font units and unscaled advance. */
static void compare_unscaled(Engine *a, Engine *b, FT_Face fa, FT_Face fb, const char *file, long fi, FT_UInt gid) {
    FT_Error ea = a->Load_Glyph(fa, gid, FT_LOAD_NO_SCALE);
    FT_Error eb = b->Load_Glyph(fb, gid, FT_LOAD_NO_SCALE);
    n_checks++;
    if ((ea == 0) != (eb == 0)) {
        FAILC(C_UNSCALED, "%s#%ld gid %u unscaled: load error ft=%d honey=%d", file, fi, gid, ea, eb);
        return;
    }
    if (ea) return;
    FT_Outline *oa = &fa->glyph->outline, *ob = &fb->glyph->outline;
    if (fa->glyph->advance.x != fb->glyph->advance.x || oa->n_points != ob->n_points ||
        oa->n_contours != ob->n_contours) {
        FAILC(C_UNSCALED, "%s#%ld gid %u unscaled: adv %ld/%ld points %d/%d contours %d/%d", file, fi, gid,
              fa->glyph->advance.x, fb->glyph->advance.x, oa->n_points, ob->n_points, oa->n_contours, ob->n_contours);
        return;
    }
    for (int i = 0; i < oa->n_points; i++)
        if (oa->points[i].x != ob->points[i].x || oa->points[i].y != ob->points[i].y) {
            FAILC(C_UNSCALED, "%s#%ld gid %u unscaled: point %d (%ld,%ld) vs (%ld,%ld)", file, fi, gid, i,
                  oa->points[i].x, oa->points[i].y, ob->points[i].x, ob->points[i].y);
            return;
        }
}

static void compare_glyph(Engine *a, Engine *b, FT_Face fa, FT_Face fb, const char *file,
                          long fi, FT_UInt gid, int px) {
    static const FT_Int32 adv_flags[] = {FT_LOAD_NO_HINTING, FT_LOAD_NO_SCALE, FT_LOAD_DEFAULT | FT_LOAD_TARGET_LIGHT};
    /* FT_LOAD_TARGET_LIGHT on a named instance or variation falls back to a hinted load in
     * FreeType (pixel-rounded advance); Honey never hints, so only the fast path is compared. */
    int blended = (fi >> 16) != 0 || (fa->face_flags & FT_FACE_FLAG_VARIATION);
    for (int k = 0; k < (blended ? 2 : 3); k++) {
        FT_Fixed va = 0, vb = 0;
        FT_Error ga = a->Get_Advance(fa, gid, adv_flags[k], &va);
        FT_Error gb = b->Get_Advance(fb, gid, adv_flags[k], &vb);
        n_checks++;
        if ((ga == 0) != (gb == 0) || va != vb)
            FAILC(C_GETADV, "%s#%ld gid %u %dpx: FT_Get_Advance flags %x: %ld/%ld (err %d/%d)", file, fi, gid, px,
                  (unsigned)adv_flags[k], va, vb, ga, gb);
    }
    double t0 = now_ns();
    FT_Error ea = a->Load_Glyph(fa, gid, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
    double t1 = now_ns();
    FT_Error eb = b->Load_Glyph(fb, gid, FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
    double t2 = now_ns();
    a->load_ns += t1 - t0;
    b->load_ns += t2 - t1;
    n_checks++;
    if ((ea == 0) != (eb == 0)) {
        FAILC(C_LOAD, "%s#%ld gid %u %dpx: load error ft=%d honey=%d", file, fi, gid, px, ea, eb);
        return;
    }
    if (ea) return;
    FT_GlyphSlot sa = fa->glyph, sb = fb->glyph;
    if (sa->format != sb->format) {
        FAILC(C_FORMAT, "%s#%ld gid %u %dpx: format %x vs %x", file, fi, gid, px, (unsigned)sa->format, (unsigned)sb->format);
        return;
    }
    n_checks++;
    if (sa->advance.x != sb->advance.x || sa->advance.y != sb->advance.y ||
        sa->linearHoriAdvance != sb->linearHoriAdvance || sa->metrics.horiAdvance != sb->metrics.horiAdvance) {
        FAILC(C_ADVANCE, "%s#%ld gid %u %dpx: advance %ld/%ld lin %ld/%ld hadv %ld/%ld", file, fi, gid, px,
             sa->advance.x, sb->advance.x, sa->linearHoriAdvance, sb->linearHoriAdvance,
             sa->metrics.horiAdvance, sb->metrics.horiAdvance);
    }
    CAT(C_METRICS);
    if (sa->metrics.width != sb->metrics.width || sa->metrics.height != sb->metrics.height ||
        sa->metrics.horiBearingX != sb->metrics.horiBearingX ||
        sa->metrics.horiBearingY != sb->metrics.horiBearingY) {
        FAIL("%s#%ld gid %u %dpx: metrics adv %ld/%ld lin %ld/%ld w %ld/%ld h %ld/%ld bx %ld/%ld by %ld/%ld",
             file, fi, gid, px, sa->advance.x, sb->advance.x, sa->linearHoriAdvance, sb->linearHoriAdvance,
             sa->metrics.width, sb->metrics.width, sa->metrics.height, sb->metrics.height,
             sa->metrics.horiBearingX, sb->metrics.horiBearingX, sa->metrics.horiBearingY, sb->metrics.horiBearingY);
    }
    if (sa->format == FT_GLYPH_FORMAT_OUTLINE) {
        FT_Outline *oa = &sa->outline, *ob = &sb->outline;
        n_checks++;
        if (oa->n_points != ob->n_points || oa->n_contours != ob->n_contours) {
            FAILC(C_POINTS, "%s#%ld gid %u %dpx: outline points %d/%d contours %d/%d", file, fi, gid, px,
                 oa->n_points, ob->n_points, oa->n_contours, ob->n_contours);
        } else {
            int bad = 0;
            for (int i = 0; i < oa->n_points && !bad; i++)
                if (oa->points[i].x != ob->points[i].x || oa->points[i].y != ob->points[i].y ||
                    (oa->tags[i] & 3) != (ob->tags[i] & 3)) {
                    FAILC(C_COORDS, "%s#%ld gid %u %dpx: point %d (%ld,%ld,%d) vs (%ld,%ld,%d)", file, fi, gid, px, i,
                         oa->points[i].x, oa->points[i].y, oa->tags[i] & 3,
                         ob->points[i].x, ob->points[i].y, ob->tags[i] & 3);
                    bad = 1;
                }
            for (int i = 0; i < oa->n_contours && !bad; i++)
                if (oa->contours[i] != ob->contours[i]) {
                    FAILC(C_COORDS, "%s#%ld gid %u %dpx: contour end %d: %d vs %d", file, fi, gid, px, i,
                         oa->contours[i], ob->contours[i]);
                    bad = 1;
                }
        }
        t0 = now_ns();
        FT_Error ra = a->Render_Glyph(sa, FT_RENDER_MODE_NORMAL);
        t1 = now_ns();
        FT_Error rb = b->Render_Glyph(sb, FT_RENDER_MODE_NORMAL);
        t2 = now_ns();
        a->render_ns += t1 - t0;
        b->render_ns += t2 - t1;
        n_checks++;
        if ((ra == 0) != (rb == 0)) {
            FAILC(C_RENDER, "%s#%ld gid %u %dpx: render error ft=%d honey=%d", file, fi, gid, px, ra, rb);
        } else if (ra == 0) {
            /* Dilation may grow the box by at most one pixel on each side. */
            int dw = (int)sb->bitmap.width - (int)sa->bitmap.width;
            int dh = (int)sb->bitmap.rows - (int)sa->bitmap.rows;
            if (dw < -1 || dw > 2 || dh < -1 || dh > 2) {
                FAILC(C_BITMAP, "%s#%ld gid %u %dpx: bitmap %ux%u vs %ux%u", file, fi, gid, px,
                     sa->bitmap.width, sa->bitmap.rows, sb->bitmap.width, sb->bitmap.rows);
            }
        }
    }
}

static void report_file(const char *file) {
    int any = 0;
    for (int c = 0; c < C_N; c++) any |= cat_file[c] != 0;
    if (any) {
        printf("FILE %s:", file);
        for (int c = 0; c < C_N; c++)
            if (cat_file[c]) printf(" %s=%ld", cat_names[c], cat_file[c]);
        putchar('\n');
    }
    memset(cat_file, 0, sizeof cat_file);
}

static long sweep_face(Engine *a, Engine *b, const char *file, long fi, long max_glyphs);

static void sweep_file(Engine *a, Engine *b, const char *file, long max_glyphs) {
    long num_faces = 1;
    for (long fi = 0; fi < num_faces; fi++) {
        long info = sweep_face(a, b, file, fi, max_glyphs);
        if (info < 0) return;
        if (fi == 0) num_faces = info & 0xFFFF;
        /* Named instances of variable fonts (gvar, avar and IUP paths), up to 4 of them. */
        long instances = info >> 16;
        for (long k = 1; k <= instances && k <= 4; k++)
            sweep_face(a, b, file, fi | (k << 16), max_glyphs / 2 + 1);
    }
}

/* Returns num_faces | (named instances << 16), or -1 when the face cannot be opened. */
static long sweep_face(Engine *a, Engine *b, const char *file, long fi, long max_glyphs) {
    static const int sizes[] = {9, 13, 24};
    {
        FT_Face fa = NULL, fb = NULL;
        double t0 = now_ns();
        FT_Error ea = a->New_Face(a->ft, file, fi, &fa);
        double t1 = now_ns();
        FT_Error eb = b->New_Face(b->ft, file, fi, &fb);
        double t2 = now_ns();
        a->open_ns += t1 - t0;
        b->open_ns += t2 - t1;
        n_checks++;
        if ((ea == 0) != (eb == 0)) {
            FAILC(C_OPEN, "%s#%ld: open error ft=%d honey=%d", file, fi, ea, eb);
            if (!ea) a->Done_Face(fa);
            if (!eb) b->Done_Face(fb);
            return -1;
        }
        if (ea) return -1;
        long info = (fa->num_faces & 0xFFFF) | ((fa->style_flags >> 16) << 16);
        n_faces++;
        n_checks++;
        if (fa->num_glyphs != fb->num_glyphs || fa->num_faces != fb->num_faces ||
            fa->units_per_EM != fb->units_per_EM || fa->face_flags != fb->face_flags ||
            fa->style_flags != fb->style_flags || fa->num_fixed_sizes != fb->num_fixed_sizes)
            FAILC(C_FACE, "%s#%ld: face glyphs %ld/%ld faces %ld/%ld upem %u/%u flags %lx/%lx style %lx/%lx",
                 file, fi, fa->num_glyphs, fb->num_glyphs, fa->num_faces, fb->num_faces,
                 fa->units_per_EM, fb->units_per_EM, fa->face_flags, fb->face_flags,
                 fa->style_flags, fb->style_flags);
        if (!FT_IS_SCALABLE(fa)) {
            n_skipped++;
            a->Done_Face(fa);
            b->Done_Face(fb);
            return info;
        }
        long step = fa->num_glyphs > max_glyphs ? fa->num_glyphs / max_glyphs + 1 : 1;
        for (size_t s = 0; s < sizeof sizes / sizeof *sizes; s++) {
            a->Set_Pixel_Sizes(fa, 0, sizes[s]);
            b->Set_Pixel_Sizes(fb, 0, sizes[s]);
            for (long g = 0; g < fa->num_glyphs; g += step) {
                compare_glyph(a, b, fa, fb, file, fi, (FT_UInt)g, sizes[s]);
                if (s == 0) compare_unscaled(a, b, fa, fb, file, fi, (FT_UInt)g);
                n_glyphs++;
            }
        }
        a->Done_Face(fa);
        b->Done_Face(fb);
        return info;
    }
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <freetype.so> <honey.so> [font files...]\n", argv[0]);
        return 2;
    }
    Engine a = {.name = "FreeType"}, b = {.name = "Honey"};
    if (!load_engine(&a, argv[1]) || !load_engine(&b, argv[2])) return 2;
    long max_glyphs = getenv("HONEY_SWEEP_MAX") ? atol(getenv("HONEY_SWEEP_MAX")) : 4000;
    long files = 0;
    if (argc > 3) {
        for (int i = 3; i < argc; i++, files++) { sweep_file(&a, &b, argv[i], max_glyphs); report_file(argv[i]); }
    } else {
        char line[4096];
        while (fgets(line, sizeof line, stdin)) {
            line[strcspn(line, "\n")] = 0;
            if (*line) { sweep_file(&a, &b, line, max_glyphs); report_file(line); files++; }
        }
    }
    printf("files %ld, faces %ld (bitmap-only skipped %ld), glyph loads %ld\n", files, n_faces, n_skipped, n_glyphs);
    printf("checks %ld, failures %ld\n", n_checks, n_fail);
    for (int c = 0; c < C_N; c++)
        if (cat_total[c]) printf("  %-8s %ld\n", cat_names[c], cat_total[c]);
    printf("time   open: FT %.1f ms, Honey %.1f ms (x%.2f)\n", a.open_ns / 1e6, b.open_ns / 1e6, b.open_ns / a.open_ns);
    printf("       load: FT %.1f ms, Honey %.1f ms (x%.2f)\n", a.load_ns / 1e6, b.load_ns / 1e6, b.load_ns / a.load_ns);
    printf("     render: FT %.1f ms, Honey %.1f ms (x%.2f)\n", a.render_ns / 1e6, b.render_ns / 1e6, b.render_ns / a.render_ns);
    a.Done_FreeType(a.ft);
    b.Done_FreeType(b.ft);
    return n_fail != 0;
}
