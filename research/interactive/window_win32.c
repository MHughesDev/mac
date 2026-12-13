// Source-portability control only. This process is compiled for Windows.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <windowsx.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "meter.h"
#ifdef ORBIT_ENTRY
#include "guest/bridge.h"
#endif

static Meter meter;
static unsigned events, paints;
static char input[32] = "open";
static BITMAPINFO info = {.bmiHeader = {
    .biSize = sizeof(BITMAPINFOHEADER), .biWidth = WIDTH, .biHeight = -HEIGHT,
    .biPlanes = 1, .biBitCount = 32, .biCompression = BI_RGB
}};

static void require(int ok, const char *message) {
    if (!ok) { fprintf(stderr, "%s\n", message); exit(1); }
}

static void render(HDC dc) {
    Frame frame;
#ifdef ORBIT_ENTRY
    blit(frame);
#else
    paint(&meter, frame);
#endif
    for (int y = 0; y < HEIGHT; y++) for (int x = 0; x < WIDTH; x++) {
        Pixel *p = &frame[y][x];
        unsigned char red = p->r;
        p->r = p->b;
        p->b = red;
    }
    require(SetDIBitsToDevice(dc, 0, 0, WIDTH, HEIGHT, 0, 0, 0, HEIGHT,
            frame, &info, DIB_RGB_COLORS) == HEIGHT, "Incomplete DIB");
}

static LRESULT CALLBACK responder(HWND hwnd, UINT message, WPARAM key, LPARAM arg) {
    switch (message) {
        case WM_LBUTTONDOWN: {
            int x = GET_X_LPARAM(arg), y = GET_Y_LPARAM(arg);
            snprintf(input, sizeof(input), "click:%d:%d", x, y);
#ifdef ORBIT_ENTRY
            raw_pointer(x,y);
#else
            click(&meter, x, y);
#endif
            events++;
            InvalidateRect(hwnd, NULL, FALSE);
            return 0;
        }
        case WM_CHAR: {
            unsigned value = key == VK_BACK ? 127 : (unsigned)key;
            snprintf(input, sizeof(input), "key:%u", value);
#ifdef ORBIT_ENTRY
            raw_key(value);
#else
            type_key(&meter, value);
#endif
            events++;
            InvalidateRect(hwnd, NULL, FALSE);
            return 0;
        }
        case WM_PAINT: {
            PAINTSTRUCT ps;
            HDC dc = BeginPaint(hwnd, &ps);
            render(dc);
            EndPaint(hwnd, &ps);
            paints++;
            return 0;
        }
        case WM_PRINTCLIENT:
            render((HDC)key);
            return 0;
        case WM_DESTROY:
            meter.focus = NONE;
            strcpy(input, "close");
            PostQuitMessage(0);
            return 0;
    }
    return DefWindowProcW(hwnd, message, key, arg);
}

// Capture the client view through WM_PRINTCLIENT, never the desktop.
static void record(HWND hwnd, unsigned index) {
    const char *focus[] = {"none", "field", "increment"};
    printf("%u\t%s\t%s\t%u\t%s\n", index, meter.digits, focus[meter.focus], events, input);
    if (!IsWindow(hwnd)) return;
    unsigned before = paints;
    require(RedrawWindow(hwnd, NULL, NULL, RDW_INVALIDATE | RDW_UPDATENOW)
            && paints > before, "Missing WM_PAINT");
    HDC capture = CreateCompatibleDC(NULL);
    void *bits = NULL;
    HBITMAP bitmap = CreateDIBSection(capture, &info, DIB_RGB_COLORS, &bits, NULL, 0);
    require(capture && bitmap && bits, "CreateDIBSection failed");
    HGDIOBJ prior = SelectObject(capture, bitmap);
    SendMessageW(hwnd, WM_PRINTCLIENT, (WPARAM)capture, PRF_CLIENT);
    GdiFlush();
    char path[64];
    snprintf(path, sizeof(path), "windows/frame-%u.bgra", index);
    FILE *file = fopen(path, "wb");
    require(file && fwrite(bits, 1, sizeof(Frame), file) == sizeof(Frame)
            && fclose(file) == 0, "Capture write failed");
    SelectObject(capture, prior);
    DeleteObject(bitmap);
    DeleteDC(capture);
}

static void deliver(HWND hwnd, UINT message, WPARAM key, LPARAM position) {
    MSG msg;
    require(PostMessageW(hwnd, message, key, position), "PostMessage failed");
    require(GetMessageW(&msg, hwnd, message, message) > 0, "Missing native event");
    DispatchMessageW(&msg);
}

static HWND hwnd;
static void create_window(void) {
    SetProcessDPIAware();
    WNDCLASSW wc = {.lpfnWndProc = responder, .hInstance = GetModuleHandleW(NULL),
                    .lpszClassName = L"OrbitMeter"};
    wc.hCursor = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    require(RegisterClassW(&wc) != 0, "Could not register window class");
    DWORD style = WS_CAPTION | WS_SYSMENU;
    RECT bounds = {0, 0, WIDTH, HEIGHT};
    require(AdjustWindowRect(&bounds, style, FALSE), "Sizing failed");
    hwnd = CreateWindowW(wc.lpszClassName, L"Orbit \x00b7 Counter", style,
        CW_USEDEFAULT, CW_USEDEFAULT, bounds.right - bounds.left, bounds.bottom - bounds.top,
        NULL, NULL, wc.hInstance, NULL);
    require(hwnd != NULL, "Window creation failed");
    ShowWindow(hwnd, SW_SHOW);
    RECT client;
    require(GetClientRect(hwnd, &client) && client.right == WIDTH && client.bottom == HEIGHT,
            "Incorrect client dimensions");
}

#ifdef ORBIT_ENTRY
#include "guest/win32.inc"
#else
int main(int argc, char **argv) {
    int scripted = argc == 2 && strcmp(argv[1], "--record") == 0;
    require(argc == 1 || scripted, "Expected no arguments or --record");
    create_window();
    if (!scripted) {
        MSG msg;
        int result;
        while ((result = GetMessageW(&msg, NULL, 0, 0)) > 0) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        return result != 0;
    }
    record(hwnd, 0);
    deliver(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(40,30));
    deliver(hwnd, WM_LBUTTONUP, 0, MAKELPARAM(40,30));
    record(hwnd, 1);
    unsigned keys[] = {'4', '2', VK_BACK, '3'};
    for (unsigned i = 0; i < 4; i++) {
        deliver(hwnd, WM_CHAR, keys[i], 1);
        record(hwnd, i+2);
    }
    deliver(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(136,80));
    deliver(hwnd, WM_LBUTTONUP, 0, MAKELPARAM(136,80));
    record(hwnd, 6);
    strcpy(input, "redraw");
    record(hwnd, 7);
    deliver(hwnd, WM_CLOSE, 0, 0);
    require(!IsWindow(hwnd), "Window survived close");
    record(hwnd, 8);
    return 0;
}
#endif
