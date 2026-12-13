/*
 * Quartz ink probe: prints a glyph's pixel matrix in the quartzFree notation (doc 12: brightness of
 * black text on white, ".." = untouched pixel) and its ink energy sum(255 - brightness), so the
 * output can be compared directly with the CoreGraphics measurements taken on macOS Sequoia.
 *
 * Build:  gcc -O2 -I/usr/include/freetype2 examples/quartz_ink_probe.c -o /tmp/ink_probe -ldl
 * Usage:  /tmp/ink_probe <libfreetype.so|libhoney_shim.so> <font> <char> <pixel_size> [x_offset]
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_OUTLINE_H

int main(int argc, char **argv) {
    if (argc < 5) {
        fprintf(stderr, "usage: %s lib font char pixel_size [x_offset]\n", argv[0]);
        return 2;
    }
    void *h = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL | RTLD_DEEPBIND);
    if (!h) {
        fprintf(stderr, "%s\n", dlerror());
        return 2;
    }
    FT_Error (*init)(FT_Library *) = dlsym(h, "FT_Init_FreeType");
    FT_Error (*new_face)(FT_Library, const char *, FT_Long, FT_Face *) = dlsym(h, "FT_New_Face");
    FT_Error (*set_px)(FT_Face, FT_UInt, FT_UInt) = dlsym(h, "FT_Set_Pixel_Sizes");
    FT_UInt (*char_index)(FT_Face, FT_ULong) = dlsym(h, "FT_Get_Char_Index");
    FT_Error (*load)(FT_Face, FT_UInt, FT_Int32) = dlsym(h, "FT_Load_Glyph");
    FT_Error (*render)(FT_GlyphSlot, FT_Render_Mode) = dlsym(h, "FT_Render_Glyph");
    void (*translate)(const FT_Outline *, FT_Pos, FT_Pos) = dlsym(h, "FT_Outline_Translate");

    FT_Library lib;
    FT_Face face;
    if (init(&lib) || new_face(lib, argv[2], 0, &face)) {
        fprintf(stderr, "cannot open %s\n", argv[2]);
        return 1;
    }
    set_px(face, 0, (FT_UInt)atoi(argv[4]));
    load(face, char_index(face, (unsigned char)argv[3][0]), FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP);
    if (argc > 5) translate(&face->glyph->outline, (FT_Pos)(atof(argv[5]) * 64), 0);
    render(face->glyph, FT_RENDER_MODE_NORMAL);

    const FT_Bitmap *b = &face->glyph->bitmap;
    long energy = 0;
    for (unsigned y = 0; y < b->rows; y++) {
        const unsigned char *row = b->buffer + (long)y * b->pitch;
        printf("  ");
        for (unsigned x = 0; x < b->width; x++) {
            unsigned brightness = 255u - row[x];
            energy += row[x];
            if (brightness == 255) printf(".. ");
            else printf("%02X ", brightness);
        }
        printf("\n");
    }
    printf("ink_energy=%ld  (%ux%u px, left=%d top=%d)\n", energy, b->width, b->rows,
           face->glyph->bitmap_left, face->glyph->bitmap_top);
    return 0;
}
