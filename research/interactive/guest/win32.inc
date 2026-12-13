static unsigned bridge_receive(void) {
    pending = 0;
    switch (event_index) {
        case 0: return 1;
        case 1:
        case 6: {
            LPARAM point = event_index == 1 ? MAKELPARAM(40,30) : MAKELPARAM(136,80);
            deliver(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, point);
            deliver(hwnd, WM_LBUTTONUP, 0, point);
            break;
        }
        case 7: strcpy(input,"redraw"); return 5;
        case 8: return 6;
        default: {
            unsigned keys[] = {'4','2',VK_BACK,'3'};
            deliver(hwnd, WM_CHAR, keys[event_index-2], 1);
        }
    }
    return pending;
}
static void commit_frame(unsigned field, unsigned focus) {
    observation(&meter, field, focus);
    record(hwnd, event_index);
}
static void bridge_close(void) {
    deliver(hwnd, WM_CLOSE, 0, 0);
    require(event_index == 8 && !IsWindow(hwnd), "Unexpected close");
    record(hwnd, event_index);
}
extern int orbit_entry(void (*create)(void), unsigned (*receive)(void),
    void (*present)(unsigned,unsigned,unsigned,unsigned,unsigned,unsigned,unsigned), void (*close)(void));
int main(void) {
    return orbit_entry(create_window, bridge_receive, bridge_present, bridge_close);
}
