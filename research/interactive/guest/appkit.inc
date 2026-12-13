// The linked entry is in the reviewed ARM64 assembly, never a C replacement.
extern int main(void);
void bridge_create(void) {
    @autoreleasepool {
        printf("entry\t%lu\n", (unsigned long)((uintptr_t)&main - (uintptr_t)&_mh_execute_header));
        create_window();
    }
}
unsigned bridge_receive(void) {
    @autoreleasepool {
        pending = 0;
        switch (event_index) {
            case 0: return 1;
            case 1: pointer(window, view, 40, 30); break;
            case 6: pointer(window, view, 136, 80); break;
            case 7: strcpy(view->input,"redraw"); return 5;
            case 8: return 6;
            default: {
                unsigned i = event_index - 2;
                NSArray *keys = @[@"4", @"2", @"\177", @"3"];
                unsigned short codes[] = {21,19,51,20};
                dispatchInput(view, [NSEvent keyEventWithType:NSEventTypeKeyDown
                    location:NSZeroPoint modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
                    windowNumber:window.windowNumber context:nil characters:keys[i]
                    charactersIgnoringModifiers:keys[i] isARepeat:NO keyCode:codes[i]]);
            }
        }
        return pending;
    }
}
static void commit_frame(unsigned field, unsigned focus) {
    @autoreleasepool {
        observation(&view->meter, field, focus);
        [view setNeedsDisplay:YES];
        record(view, event_index);
    }
}
void bridge_close(void) {
    @autoreleasepool {
        [window performClose:nil];
        require(event_index == 8 && !window.visible, @"Unexpected close");
        record(view, event_index);
    }
}
