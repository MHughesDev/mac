// Emit 1024 deterministic command, counter and 16 x 16 grayscale frame records on macOS.
#include <stdint.h>
#include <stdio.h>

extern uint32_t orbit_step(uint32_t counter, int32_t delta);

extern uint32_t orbit_pixel(uint32_t counter, uint32_t position);

int main(void) {
    const int32_t deltas[] = {1, -1, 10, -10};
    uint32_t seed = 0x54e2b731, state = 0;
    for (unsigned i = 0; i < 1024; i++) {
        seed = seed * 1664525u + 1013904223u;
        unsigned command = seed >> 30;
        state = orbit_step(state, deltas[command]);
        if (state > 255 || putchar(command) == EOF || putchar((int)state) == EOF)
            return 1;
        for (uint32_t pos = 0; pos < 256; pos++) {
            uint32_t pixel = orbit_pixel(state, pos);
            if (pixel > 255 || putchar((int)pixel) == EOF)
                return 1;
        }
    }
    return fflush(stdout) != 0;
}
