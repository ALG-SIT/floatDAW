#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#include <unistd.h>

using FloatNativeResizeCallback = int (*)(void *, int, int);

static void float_native_apply_accessory_policy(bool force) {
    static CFAbsoluteTime last_check = 0;
    const CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
    if (!force && now - last_check < 0.25) return;
    last_check = now;
    NSApplication *application = [NSApplication sharedApplication];
    if ([application activationPolicy] != NSApplicationActivationPolicyAccessory) {
        [application setActivationPolicy:NSApplicationActivationPolicyAccessory];
    }
}

@interface FloatNativeEditorWindowDelegate : NSObject <NSWindowDelegate>
@property(nonatomic, assign) void *context;
@property(nonatomic, assign) FloatNativeResizeCallback callback;
@end

@implementation FloatNativeEditorWindowDelegate
- (void)windowDidResize:(NSNotification *)notification {
    NSWindow *window = notification.object;
    NSRect bounds = [[window contentView] bounds];
    if (self.callback) {
        self.callback(self.context, (int)NSWidth(bounds), (int)NSHeight(bounds));
    }
}
@end

@interface FloatNativeEditorWindow : NSWindow
@end

@implementation FloatNativeEditorWindow
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    if ((event.modifierFlags & NSEventModifierFlagCommand) != 0 &&
        [[event.charactersIgnoringModifiers lowercaseString] isEqualToString:@"w"]) {
        [self close];
        return YES;
    }
    return [super performKeyEquivalent:event];
}
@end

extern "C" {

void *float_native_editor_create_content(int width, int height) {
    NSRect frame = NSMakeRect(0, 0, MAX(width, 1), MAX(height, 1));
    return (__bridge_retained void *)[[NSView alloc] initWithFrame:frame];
}

void float_native_prepare_appkit(void) {
    float_native_apply_accessory_policy(true);
}

int float_native_appkit_activation_policy(void) {
    return (int)[[NSApplication sharedApplication] activationPolicy];
}

void *float_native_editor_open(void *content, int width, int height, const char *title,
                               void *resize_context,
                               FloatNativeResizeCallback resize_callback) {
    if (!content) return nullptr;
    // Keep helper processes out of the Dock while still allowing their own
    // editor windows to become key and frontmost.
    float_native_apply_accessory_policy(true);
    NSApplication *application = [NSApplication sharedApplication];
    NSString *windowTitle = title ? [NSString stringWithUTF8String:title] : @"Float Plug-in";
    NSRect frame = NSMakeRect(0, 0, MAX(width, 1), MAX(height, 1));
    NSWindow *window = [[FloatNativeEditorWindow alloc] initWithContentRect:frame
                                                   styleMask:(NSWindowStyleMaskTitled |
                                                              NSWindowStyleMaskClosable |
                                                              NSWindowStyleMaskResizable)
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    [window setReleasedWhenClosed:NO];
    [window setTitle:windowTitle ?: @"Float Plug-in"];
    NSView *contentView = (__bridge NSView *)content;
    [contentView setAutoresizingMask:(NSViewWidthSizable | NSViewHeightSizable)];
    [window setContentView:contentView];
    CFBridgingRelease(content);
    if (resize_callback) {
        FloatNativeEditorWindowDelegate *delegate =
            [[FloatNativeEditorWindowDelegate alloc] init];
        delegate.context = resize_context;
        delegate.callback = resize_callback;
        [window setDelegate:delegate];
        objc_setAssociatedObject(window, @selector(windowDidResize:), delegate,
                                 OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    [window makeKeyAndOrderFront:nil];
    [application activateIgnoringOtherApps:YES];
    [[NSRunningApplication currentApplication]
        activateWithOptions:NSApplicationActivateAllWindows];
    return (__bridge_retained void *)window;
}

void float_native_editor_release_content(void *content) {
    if (content) CFBridgingRelease(content);
}

int float_native_editor_is_open(void *raw, int *width, int *height) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    NSRect contentBounds = [[window contentView] bounds];
    if (width) *width = (int)NSWidth(contentBounds);
    if (height) *height = (int)NSHeight(contentBounds);
    return [window isVisible] ? 1 : 0;
}

int float_native_editor_focus(void *raw) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    [window makeKeyAndOrderFront:nil];
    [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
    [[NSRunningApplication currentApplication]
        activateWithOptions:NSApplicationActivateAllWindows];
    return 1;
}

int float_native_editor_resize(void *raw, int width, int height) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    [window setContentSize:NSMakeSize(MAX(width, 1), MAX(height, 1))];
    return 1;
}

void float_native_editor_pump(void) {
    float_native_apply_accessory_policy(false);
    NSApplication *application = [NSApplication sharedApplication];
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:0.0];
    NSEvent *event = [application nextEventMatchingMask:NSEventMaskAny
                                               untilDate:deadline
                                                  inMode:NSDefaultRunLoopMode
                                                 dequeue:YES];
    if (event) [application sendEvent:event];
    [application updateWindows];
}

void float_native_fast_exit(int code) {
    // Skip atexit handlers and C++ static destructors. Vendor frameworks loaded
    // into this child (NI's Qt module in Kontakt 8) crash or wait forever in
    // their destructors once the host has already torn the plug-in down.
    _exit(code);
}

void float_native_main_run_loop_pump(void) {
    // Services main-queue work (dispatch_async/sync to the main queue, main
    // run-loop timers) that plug-ins schedule from their worker threads while
    // the child's main thread waits for that worker.
    float_native_apply_accessory_policy(false);
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.002, true);
}

void float_native_editor_close(void *raw) {
    if (!raw) return;
    NSWindow *window = (__bridge_transfer NSWindow *)raw;
    [window setDelegate:nil];
    [window close];
}

}
