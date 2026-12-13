// Emit 1024 deterministic (command, resulting counter) byte pairs on macOS.
#include <stdint.h>
#include <stdio.h>

extern uint32_t orbit_step(uint32_t counter, int32_t delta);

int main(void) {
    const int32_t deltas[] = {1, -1, 10, -10};
    uint32_t seed = 0x54e2b731, state = 0;
    for (unsigned i = 0; i < 1024; i++) {
        seed = seed * 1664525u + 1013904223u;
        unsigned command = seed >> 30;
        state = orbit_step(state, deltas[command]);
        if (state > 255 || putchar(command) == EOF || putchar((int)state) == EOF)
            return 1;
    }
    return fflush(stdout) != 0;
}
