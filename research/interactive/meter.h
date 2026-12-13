// Original, fixed-size software surface. No external fonts or image resources.
#ifndef ORBIT_METER_H
#define ORBIT_METER_H

#include <stdbool.h>
#include <stdint.h>

enum { WIDTH = 192, HEIGHT = 112 };
typedef enum { NONE, FIELD, INCREMENT } Focus;
typedef struct {
    char digits[3];
    unsigned length;
    Focus focus;
} Meter;
typedef struct { uint8_t r, g, b, a; } Pixel;
typedef Pixel Frame[HEIGHT][WIDTH];

#ifndef ORBIT_ENTRY
static void click(Meter *m, int x, int y) {
    if (x >= 12 && x < 180 && y >= 12 && y < 54) {
        m->focus = FIELD;
    } else if (x >= 108 && x < 180 && y >= 62 && y < 100) {
        unsigned value = 0;
        for (unsigned i = 0; i < m->length; i++)
            value = value * 10 + (unsigned)(m->digits[i] - '0');
        value = (value + 1) % 100;
        m->length = 0;
        if (value >= 10) m->digits[m->length++] = '0' + value / 10;
        m->digits[m->length++] = '0' + value % 10;
        m->digits[m->length] = 0;
        m->focus = INCREMENT;
    } else {
        m->focus = NONE;
    }
}

static void type_key(Meter *m, unsigned key) {
    if (m->focus != FIELD) return;
    if (key == 127 && m->length) m->length--;
    else if (key >= '0' && key <= '9' && m->length < 2) m->digits[m->length++] = (char)key;
    m->digits[m->length] = 0;
}

#endif

static void rect(Frame frame, int x, int y, int w, int h, int radius, unsigned color) {
    const Pixel pixel = {(color >> 16) & 255, (color >> 8) & 255, color & 255, 255};
    for (int v = 0; v < h; v++) for (int u = 0; u < w; u++) {
        int dx = u < radius ? radius - u : u >= w - radius ? u - w + radius + 1 : 0;
        int dy = v < radius ? radius - v : v >= h - radius ? v - h + radius + 1 : 0;
        if (dx * dx + dy * dy <= radius * radius) frame[y + v][x + u] = pixel;
    }
}

#ifndef ORBIT_ENTRY
static void paint(const Meter *m, Frame frame) {
    const unsigned digits[10] = { 0x7b6f, 0x2c97, 0x73e7, 0x73cf, 0x5bc9,
                                  0x79cf, 0x79ef, 0x7249, 0x7bef, 0x7bcf };
    rect(frame, 0, 0, WIDTH, HEIGHT, 0, 0x151731);
    rect(frame, 12, 12, 168, 42, 10, m->focus == FIELD ? 0x8cfbd9 : 0x485077);
    rect(frame, 14, 14, 164, 38, 8, 0x222647);
    for (unsigned d = 0; d < m->length; d++) {
        unsigned glyph = digits[m->digits[d] - '0'];
        for (int bit = 0; bit < 15; bit++) if (glyph & (1u << (14-bit)))
            rect(frame, 25 + d*20 + (bit%3)*5, 20 + (bit/3)*5, 5, 5, 0, 0xf8f8ff);
    }
    if (m->focus == FIELD) rect(frame, 25 + m->length*20, 20, 2, 25, 0, 0x8cfbd9);
    for (int i = 0; i < 5; i++)
        rect(frame, 112 + i*11, 29, 6, 6, 3, i < 3 ? 0xb39bff : 0x58608b);
    rect(frame, 108, 62, 72, 38, 11, m->focus == INCREMENT ? 0xffffff : 0x60eaca);
    rect(frame, 110, 64, 68, 34, 9, 0x60eaca);
    rect(frame, 142, 72, 4, 18, 0, 0x152841);
    rect(frame, 135, 79, 18, 4, 0, 0x152841);
    // Three adjacent strokes mark the native experiment.
    for (int i = 0; i < 3; i++) rect(frame, 16+i*10, 78-i*5, 7, 12+i*5, 3, 0xb39bff);
}
#endif
#endif
