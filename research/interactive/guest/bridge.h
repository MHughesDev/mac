// Fixture-only bridge. Rectangles are fully specified by the guest.
static Frame surface;
static unsigned event_index, pending;
static void raw_pointer(int x, int y) {
    pending = 0x10000 | ((unsigned)x << 8) | (unsigned)y;
}
static void raw_key(unsigned key) {
    if (key == 127) pending = 3;
    else if (key >= '0' && key <= '9') pending = 256 + key - '0';
    else abort();
}
static void blit(Frame frame) { memcpy(frame, surface, sizeof(Frame)); }
static void commit_frame(unsigned field, unsigned focus);
void bridge_present(unsigned a, unsigned b, unsigned c, unsigned d, unsigned e, unsigned f, unsigned draw) {
    if (draw == 1) {
        if (c == 0 || d == 0 || c > WIDTH || d > HEIGHT || a > WIDTH-c || b > HEIGHT-d ||
            e > c/2 || e > d/2 || f > 0xffffff) abort();
        rect(surface, a,b,c,d,e,f);
    } else {
        if (draw || a>100 || b>2 || event_index>=8) abort();
        commit_frame(a,b);
        event_index++;
    }
}
static void observation(Meter *state, unsigned value, unsigned focus) {
    if (value == 100) state->digits[0] = 0;
    else snprintf(state->digits, sizeof(state->digits), "%u", value);
    state->focus = (Focus)focus;
}
