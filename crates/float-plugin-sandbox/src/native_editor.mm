#import <AppKit/AppKit.h>

extern "C" {

void *float_native_editor_create_content(int width, int height) {
    NSRect frame = NSMakeRect(0, 0, MAX(width, 1), MAX(height, 1));
    return (__bridge_retained void *)[[NSView alloc] initWithFrame:frame];
}

void *float_native_editor_open(void *content, int width, int height, const char *title) {
    if (!content) return nullptr;
    NSApplication *application = [NSApplication sharedApplication];
    [application setActivationPolicy:NSApplicationActivationPolicyAccessory];
    NSString *windowTitle = title ? [NSString stringWithUTF8String:title] : @"Float Plug-in";
    NSRect frame = NSMakeRect(0, 0, MAX(width, 1), MAX(height, 1));
    NSWindow *window = [[NSWindow alloc] initWithContentRect:frame
                                                   styleMask:(NSWindowStyleMaskTitled |
                                                              NSWindowStyleMaskClosable |
                                                              NSWindowStyleMaskResizable)
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    [window setReleasedWhenClosed:NO];
    [window setTitle:windowTitle ?: @"Float Plug-in"];
    [window setContentView:(__bridge NSView *)content];
    CFBridgingRelease(content);
    [window makeKeyAndOrderFront:nil];
    [application activateIgnoringOtherApps:YES];
    return (__bridge_retained void *)window;
}

void float_native_editor_release_content(void *content) {
    if (content) CFBridgingRelease(content);
}

int float_native_editor_is_open(void *raw, int *width, int *height) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    if (width) *width = (int)NSWidth([window frame]);
    if (height) *height = (int)NSHeight([window frame]);
    return [window isVisible] ? 1 : 0;
}

int float_native_editor_focus(void *raw) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    [window makeKeyAndOrderFront:nil];
    [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
    return 1;
}

int float_native_editor_resize(void *raw, int width, int height) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    NSRect frame = [window frame];
    frame.size = NSMakeSize(MAX(width, 1), MAX(height, 1));
    [window setFrame:frame display:YES];
    return 1;
}

void float_native_editor_pump(void) {
    NSApplication *application = [NSApplication sharedApplication];
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:0.0];
    NSEvent *event = [application nextEventMatchingMask:NSEventMaskAny
                                               untilDate:deadline
                                                  inMode:NSDefaultRunLoopMode
                                                 dequeue:YES];
    if (event) [application sendEvent:event];
    [application updateWindows];
}

void float_native_editor_close(void *raw) {
    if (!raw) return;
    NSWindow *window = (__bridge_transfer NSWindow *)raw;
    [window close];
}

}
