#import <AppKit/AppKit.h>
#import <mach-o/ldsyms.h>
#include "meter.h"
#ifdef ORBIT_ENTRY
#include "guest/bridge.h"
#endif

static void require(BOOL ok, NSString *message) {
    if (!ok) { NSLog(@"%@", message); exit(1); }
}

@interface MeterView : NSView <NSWindowDelegate> {
@public
    Meter meter;
    unsigned events;
    char input[32];
}
@end

@implementation MeterView
- (BOOL)isFlipped { return YES; }
- (BOOL)isOpaque { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (void)mouseDown:(NSEvent *)event {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    snprintf(input, sizeof(input), "click:%d:%d", (int)p.x, (int)p.y);
#ifdef ORBIT_ENTRY
    raw_pointer((int)p.x, (int)p.y);
#else
    click(&meter, (int)p.x, (int)p.y);
#endif
    events++;
    [self setNeedsDisplay:YES];
}
- (void)keyDown:(NSEvent *)event {
    if (event.characters.length != 1) return;
    snprintf(input, sizeof(input), "key:%u", (unsigned)[event.characters characterAtIndex:0]);
#ifdef ORBIT_ENTRY
    raw_key([event.characters characterAtIndex:0]);
#else
    type_key(&meter, [event.characters characterAtIndex:0]);
#endif
    events++;
    [self setNeedsDisplay:YES];
}
- (void)windowWillClose:(NSNotification *)note {
    meter.focus = NONE;
    strcpy(input, "close");
}
- (void)drawRect:(NSRect)dirty {
    Frame frame;
#ifdef ORBIT_ENTRY
    blit(frame);
#else
    paint(&meter, frame);
#endif
    unsigned char *pixels[5] = {(unsigned char *)frame};
    NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc]
        initWithBitmapDataPlanes:pixels pixelsWide:WIDTH pixelsHigh:HEIGHT bitsPerSample:8
        samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace
        bytesPerRow:WIDTH * 4 bitsPerPixel:32];
    [NSGraphicsContext currentContext].imageInterpolation = NSImageInterpolationNone;
    [bitmap drawInRect:self.bounds fromRect:NSZeroRect operation:NSCompositingOperationCopy
            fraction:1 respectFlipped:YES hints:nil];
}
@end

// Capture AppKit's client view, including the actual draw path. No desktop capture.
static void record(MeterView *view, unsigned index) {
    const char *focus[] = {"none", "field", "increment"};
    printf("%u\t%s\t%s\t%u\t%s\n", index, view->meter.digits, focus[view->meter.focus], view->events, view->input);
    if (!view.window.visible) return;
    [view.window display];
    NSBitmapImageRep *rep = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
    NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    NSString *name = [NSString stringWithFormat:@"evidence/frame-%u.png", index];
    require([png writeToFile:name atomically:YES], @"Unable to save client capture");
}

static void dispatchInput(MeterView *view, NSEvent *event) {
    unsigned before = view->events;
    [NSApp postEvent:event atStart:YES];
    NSEvent *queued = [NSApp nextEventMatchingMask:(1ULL << event.type)
        untilDate:[NSDate dateWithTimeIntervalSinceNow:1] inMode:NSDefaultRunLoopMode dequeue:YES];
    require(queued != nil, @"Native event delivery timed out");
    [NSApp sendEvent:queued];
    require(view->events == before + 1, @"Unexpected responder event count");
}

static void pointer(NSWindow *window, MeterView *view, int x, int y) {
    NSPoint p = [view convertPoint:NSMakePoint(x,y) toView:nil];
    dispatchInput(view, [NSEvent mouseEventWithType:NSEventTypeLeftMouseDown
        location:p modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
        windowNumber:window.windowNumber context:nil eventNumber:1 clickCount:1 pressure:1]);
    [NSApp sendEvent:[NSEvent mouseEventWithType:NSEventTypeLeftMouseUp
        location:p modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
        windowNumber:window.windowNumber context:nil eventNumber:2 clickCount:1 pressure:0]];
}

static NSWindow *window;
static MeterView *view;
static void create_window(void) {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        [NSApp finishLaunching];
        window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,WIDTH,HEIGHT)
            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable
            backing:NSBackingStoreBuffered defer:NO];
        window.releasedWhenClosed = NO;
        window.title = @"Orbit · Counter";
        view = [[MeterView alloc] initWithFrame:NSMakeRect(0,0,WIDTH,HEIGHT)];
        window.contentView = view;
        window.delegate = view;
        strcpy(view->input, "open");
        [window center];
        [window makeKeyAndOrderFront:nil];
        require([window makeFirstResponder:view], @"Missing keyboard responder");
}

#ifdef ORBIT_ENTRY
#include "guest/appkit.inc"
#else
int main(int argc, char **argv) {
    uintptr_t entry = (uintptr_t)&main - (uintptr_t)&_mh_execute_header;
    @autoreleasepool {
        BOOL scripted = argc == 2 && strcmp(argv[1], "--record") == 0;
        require(argc == 1 || scripted, @"Expected no arguments or --record");
        create_window();
        if (!scripted) {
            while (window.visible) {
                @autoreleasepool {
                    NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                        untilDate:[NSDate distantFuture] inMode:NSDefaultRunLoopMode dequeue:YES];
                    if (event) [NSApp sendEvent:event];
                    [NSApp updateWindows];
                }
            }
            return 0;
        }
        printf("entry\t%lu\n", (unsigned long)entry);
        record(view, 0);
        pointer(window, view, 40, 30);
        record(view, 1);
        NSArray *keys = @[@"4", @"2", @"\177", @"3"];
        unsigned short codes[] = {21,19,51,20};
        for (unsigned i = 0; i < 4; i++) {
            dispatchInput(view, [NSEvent keyEventWithType:NSEventTypeKeyDown
                location:NSZeroPoint modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
                windowNumber:window.windowNumber context:nil characters:keys[i]
                charactersIgnoringModifiers:keys[i] isARepeat:NO keyCode:codes[i]]);
            record(view, i+2);
        }
        pointer(window, view, 136, 80);
        record(view, 6);
        strcpy(view->input, "redraw");
        [view setNeedsDisplay:YES];
        record(view, 7);
        [window performClose:nil];
        require(!window.visible, @"Native window did not close");
        record(view, 8);
    }
    return 0;
}
#endif
