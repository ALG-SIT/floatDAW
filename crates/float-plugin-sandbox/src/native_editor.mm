#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cmath>
#include <sys/sysctl.h>
#include <sys/types.h>
#include <unistd.h>

using FloatNativeResizeCallback = int (*)(void *, int, int);
// (host pid, own pid, foreground pid, foreground parent pid) -> 1 to float. The
// decision lives in Rust (`editor_stacking::should_float`) so it is unit-tested.
using FloatNativeStackingPolicy = int (*)(int, int, int, int);

static bool float_native_diagnostics_enabled() {
    const char *value = std::getenv("FLOAT_SANDBOX_DIAGNOSTICS");
    return value && value[0] == '1' && value[1] == '\0';
}

static double float_native_elapsed_ms(std::chrono::steady_clock::time_point start) {
    return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - start)
        .count();
}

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

static void float_native_finish_launching_for_presentation() {
    // The child services AppKit with a manual event pump instead of NSApplication.run.
    // Finish launching only for explicit editor presentation, so audio-only children
    // and hidden parent views do not trigger application launch notifications.
    // AppKit callers are main-thread owned; reject accidental off-main initialization
    // before touching the process-local guard. Set this before notifying observers:
    // a vendor's synchronous launch callback may re-enter editor presentation.
    if (![NSThread isMainThread]) return;
    static bool finishLaunchingStarted = false;
    if (finishLaunchingStarted) return;
    finishLaunchingStarted = true;
    [[NSApplication sharedApplication] finishLaunching];
}


// ---- Editor stacking -------------------------------------------------------
// These windows live in a sandbox process, so they cannot be child windows of
// the DAW main window. Like other DAWs, they float while the DAW (or a sibling
// sandbox of the same DAW, or this process) is the active application and use
// the normal level otherwise, so they never cover unrelated applications.
static int g_stacking_host_pid = 0;
static FloatNativeStackingPolicy g_stacking_policy = nullptr;
static id g_stacking_observer = nil;

static pid_t float_native_parent_pid(pid_t pid) {
    int mib[4] = {CTL_KERN, KERN_PROC, KERN_PROC_PID, (int)pid};
    struct kinfo_proc info;
    size_t size = sizeof(info);
    std::memset(&info, 0, sizeof(info));
    if (sysctl(mib, 4, &info, &size, nullptr, 0) != 0 || size < sizeof(info)) return 0;
    return info.kp_eproc.e_ppid;
}

static bool float_native_is_editor_window(NSWindow *window);

// Sets the level of every editor window of this process. Main thread only. Never
// activates anything: re-leveling must not steal focus.
static void float_native_apply_stacking(pid_t frontmost) {
    if (![NSThread isMainThread] || !g_stacking_policy) return;
    const bool floating = frontmost > 0 &&
        g_stacking_policy(g_stacking_host_pid, (int)getpid(), (int)frontmost,
                          (int)float_native_parent_pid(frontmost)) != 0;
    const NSWindowLevel level = floating ? NSFloatingWindowLevel : NSNormalWindowLevel;
    for (NSWindow *window in [[NSApplication sharedApplication] windows]) {
        if (!float_native_is_editor_window(window)) continue;
        if ([window level] != level) [window setLevel:level];
    }
}

static void float_native_refresh_stacking(bool throttle) {
    static CFAbsoluteTime last_check = 0;
    const CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
    if (throttle && now - last_check < 0.2) return;
    last_check = now;
    NSRunningApplication *front = [[NSWorkspace sharedWorkspace] frontmostApplication];
    if (front) float_native_apply_stacking([front processIdentifier]);
}

static void float_native_configure_window_stacking(NSWindow *window) {
    [window setHidesOnDeactivate:NO];
    [window setCollectionBehavior:([window collectionBehavior] |
                                   NSWindowCollectionBehaviorFullScreenAuxiliary)];
}

@interface FloatNativeEditorWindowDelegate : NSObject <NSWindowDelegate>
@property(nonatomic, assign) void *context;
@property(nonatomic, assign) FloatNativeResizeCallback callback;
@end

@interface FloatNativeEditorWindow : NSWindow
@property(nonatomic, assign) BOOL closeRequested;
@end

static bool float_native_is_editor_window(NSWindow *window) {
    return [window isKindOfClass:[FloatNativeEditorWindow class]];
}

@implementation FloatNativeEditorWindowDelegate
- (void)windowDidResize:(NSNotification *)notification {
    NSWindow *window = notification.object;
    NSRect bounds = [[window contentView] bounds];
    if (self.callback) {
        self.callback(self.context, (int)NSWidth(bounds), (int)NSHeight(bounds));
    }
}
- (BOOL)windowShouldClose:(NSWindow *)window {
    // VST3 views must receive IPlugView::removed() while this parent still
    // exists. Defer actual window teardown to the Rust child loop, which owns
    // both the view and its AppKit parent on this thread.
    ((FloatNativeEditorWindow *)window).closeRequested = YES;
    return NO;
}
@end

@implementation FloatNativeEditorWindow
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    if ((event.modifierFlags & NSEventModifierFlagCommand) != 0 &&
        [[event.charactersIgnoringModifiers lowercaseString] isEqualToString:@"w"]) {
        [self performClose:self];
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

void float_native_editor_configure_stacking(int host_pid, FloatNativeStackingPolicy policy) {
    // Idempotent; called on the main thread at child entry. A missing policy or
    // host pid leaves the default stacking in place.
    if (![NSThread isMainThread] || g_stacking_observer || !policy || host_pid <= 0) return;
    g_stacking_host_pid = host_pid;
    g_stacking_policy = policy;
    g_stacking_observer = [[[NSWorkspace sharedWorkspace] notificationCenter]
        addObserverForName:NSWorkspaceDidActivateApplicationNotification
                    object:nil
                     queue:[NSOperationQueue mainQueue]
                usingBlock:^(NSNotification *note) {
                    NSRunningApplication *app = note.userInfo[NSWorkspaceApplicationKey];
                    if (app) float_native_apply_stacking([app processIdentifier]);
                }];
}

void float_native_prepare_appkit(void) {
    float_native_apply_accessory_policy(true);
}

int float_native_appkit_activation_policy(void) {
    return (int)[[NSApplication sharedApplication] activationPolicy];
}

void *float_native_editor_open(void *content, int width, int height, const char *title,
                               void *resize_context,
                               FloatNativeResizeCallback resize_callback, int show) {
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
    if (!window) {
        CFBridgingRelease(content);
        return nullptr;
    }
    // Plugin windows are shown/hidden as explicit editor commands. AppKit's
    // inferred default window animation adds a visible ~0.5 s to some order
    // front/out calls, so keep these child-owned windows immediate.
    [window setAnimationBehavior:NSWindowAnimationBehaviorNone];
    [window setReleasedWhenClosed:NO];
    float_native_configure_window_stacking(window);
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
    if (show) {
        float_native_finish_launching_for_presentation();
        float_native_refresh_stacking(false);
        [window makeKeyAndOrderFront:nil];
        [application activateIgnoringOtherApps:YES];
        [[NSRunningApplication currentApplication]
            activateWithOptions:NSApplicationActivateAllWindows];
    }
    return (__bridge_retained void *)window;
}

int float_native_editor_show(void *raw) {
    if (!raw || ![NSThread isMainThread]) return 0;
    float_native_finish_launching_for_presentation();
    NSWindow *window = (__bridge NSWindow *)raw;
    if ([window isKindOfClass:[FloatNativeEditorWindow class]]) {
        ((FloatNativeEditorWindow *)window).closeRequested = NO;
    }
    const auto started = std::chrono::steady_clock::now();
    float_native_refresh_stacking(false);
    [window makeKeyAndOrderFront:nil];
    const double orderFrontMs = float_native_elapsed_ms(started);
    const auto activationStarted = std::chrono::steady_clock::now();
    [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
    const double appActivateMs = float_native_elapsed_ms(activationStarted);
    const auto processActivationStarted = std::chrono::steady_clock::now();
    [[NSRunningApplication currentApplication]
        activateWithOptions:NSApplicationActivateAllWindows];
    const double processActivateMs = float_native_elapsed_ms(processActivationStarted);
    if (float_native_diagnostics_enabled()) {
        std::fprintf(stderr,
                     "float_sandbox_diag op=native_editor_show order_front_ms=%.3f app_activate_ms=%.3f process_activate_ms=%.3f total_ms=%.3f\n",
                     orderFrontMs, appActivateMs, processActivateMs,
                     float_native_elapsed_ms(started));
    }
    return 1;
}

int float_native_editor_hide(void *raw) {
    if (!raw || ![NSThread isMainThread]) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    if ([window isKindOfClass:[FloatNativeEditorWindow class]]) {
        ((FloatNativeEditorWindow *)window).closeRequested = NO;
    }
    const auto started = std::chrono::steady_clock::now();
    [window orderOut:nil];
    if (float_native_diagnostics_enabled()) {
        std::fprintf(stderr, "float_sandbox_diag op=native_editor_hide order_out_ms=%.3f\n",
                     float_native_elapsed_ms(started));
    }
    return 1;
}

int float_native_editor_is_open(void *raw, int *width, int *height) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    NSRect contentBounds = [[window contentView] bounds];
    if (width) *width = (int)NSWidth(contentBounds);
    if (height) *height = (int)NSHeight(contentBounds);
    if (![window isVisible]) return 0;
    if ([window isKindOfClass:[FloatNativeEditorWindow class]] &&
        ((FloatNativeEditorWindow *)window).closeRequested) {
        return 0;
    }
    return 1;
}

int float_native_editor_focus(void *raw) {
    if (!raw) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    float_native_refresh_stacking(false);
    [window makeKeyAndOrderFront:nil];
    [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
    [[NSRunningApplication currentApplication]
        activateWithOptions:NSApplicationActivateAllWindows];
    return 1;
}

int float_native_editor_computer_supported(void) {
    if (@available(macOS 14.4, *)) return 1;
    return 0;
}

// Capture the child's own content view, never the desktop or another application.
int float_native_editor_snapshot(void *raw, const char *path, int *width, int *height) {
    if (!raw || !path || ![NSThread isMainThread] || !float_native_editor_is_open(raw, nullptr, nullptr)) return 0;
    @autoreleasepool {
        @try {
            NSWindow *window = (__bridge NSWindow *)raw;
            NSView *view = window.contentView;
            NSRect bounds = view.bounds;
            double w = NSWidth(bounds), h = NSHeight(bounds), scale = window.backingScaleFactor;
            if (w <= 0 || h <= 0 || w * h * scale * scale > 16000000) return 0;
            // GPU/layer-backed vendor views cannot be captured with cacheDisplay.
            // macOS 14.4 exposes only our process's windows without desktop consent.
            if (@available(macOS 14.4, *)) {
                // Load on demand so macOS 11 can still run the host without this
                // optional framework; there are no statically linked SC classes.
                NSBundle *framework = [NSBundle bundleWithPath:@"/System/Library/Frameworks/ScreenCaptureKit.framework"];
                if (![framework load]) return 0;
                __block SCShareableContent *content = nil;
                __block BOOL ready = NO;
                [NSClassFromString(@"SCShareableContent") getCurrentProcessShareableContentWithCompletionHandler:^(SCShareableContent *value, NSError *) {
                    dispatch_async(dispatch_get_main_queue(), ^{ content = value; ready = YES; });
                }];
                auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
                while (!ready && std::chrono::steady_clock::now() < deadline)
                    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, true);
                if (!ready || !content) return 0;
                SCWindow *own = nil;
                for (SCWindow *candidate in content.windows)
                    if (candidate.windowID == (CGWindowID)window.windowNumber && candidate.owningApplication.processID == getpid()) { own = candidate; break; }
                if (!own) return 0;
                SCContentFilter *filter = [[NSClassFromString(@"SCContentFilter") alloc] initWithDesktopIndependentWindow:own];
                SCStreamConfiguration *config = [[NSClassFromString(@"SCStreamConfiguration") alloc] init];
                NSRect frame = window.frame;
                NSRect client = [window contentRectForFrameRect:frame];
                config.sourceRect = CGRectMake(NSMinX(client)-NSMinX(frame), NSMaxY(frame)-NSMaxY(client), w, h);
                double ratio = MIN(1.0, 1280.0 / MAX(w, h));
                config.width = MAX(1, (NSInteger)std::floor(w * ratio));
                config.height = MAX(1, (NSInteger)std::floor(h * ratio));
                config.showsCursor = NO;
                config.ignoreShadowsSingleWindow = YES;
                __block NSBitmapImageRep *captured = nil;
                __block BOOL capturedReady = NO;
                [NSClassFromString(@"SCScreenshotManager") captureImageWithFilter:filter configuration:config completionHandler:^(CGImageRef image, NSError *) {
                    NSBitmapImageRep *rep = image ? [[NSBitmapImageRep alloc] initWithCGImage:image] : nil;
                    dispatch_async(dispatch_get_main_queue(), ^{ captured = rep; capturedReady = YES; });
                }];
                deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
                while (!capturedReady && std::chrono::steady_clock::now() < deadline)
                    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, true);
                if (!capturedReady || !captured) return 0;
                NSData *png = [captured representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
                NSString *filename = [[NSString alloc] initWithUTF8String:path];
                if (!png || png.length > 512 * 1024 || !filename || ![png writeToFile:filename atomically:YES]) return 0;
                if (width) *width = (int)captured.pixelsWide;
                if (height) *height = (int)captured.pixelsHigh;
                return 1;
            }
            return 0;
        } @catch (NSException *) { return 0; }
    }
}

// Every event is delivered directly to this NSWindow. No global event injection,
// system shortcuts, file paths, arbitrary windows, or screen coordinates are accepted.
int float_native_editor_input(void *raw, int action, double x, double y, double to_x, double to_y, const char *text) {
    if (!raw || ![NSThread isMainThread] || !float_native_editor_is_open(raw, nullptr, nullptr)) return 0;
    @try {
        NSWindow *window = (__bridge NSWindow *)raw;
        NSView *view = window.contentView;
        auto point = [view](double px, double py) {
            NSRect bounds = view.bounds;
            NSPoint local = NSMakePoint(NSMinX(bounds) + px * NSWidth(bounds), NSMinY(bounds) + (view.isFlipped ? py : 1.0 - py) * NSHeight(bounds));
            return [view convertPoint:local toView:nil];
        };
        auto valid = [](double px, double py) { return std::isfinite(px) && std::isfinite(py) && px >= 0 && px < 1 && py >= 0 && py < 1; };
        auto mouse = [window](NSEventType type, NSPoint location) {
            NSEvent *event = [NSEvent mouseEventWithType:type location:location modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:window.windowNumber context:nil eventNumber:1 clickCount:1 pressure:type == NSEventTypeLeftMouseUp ? 0.0 : 1.0];
            [window sendEvent:event];
        };
        if (action == 0 || action == 1) {
            if (!valid(x, y) || (action == 1 && !valid(to_x, to_y))) return 0;
            @try {
            mouse(NSEventTypeLeftMouseDown, point(x, y));
            if (action == 1) for (int step = 1; step <= 8; ++step) {
                double fraction = step / 8.0;
                mouse(NSEventTypeLeftMouseDragged, point(x + (to_x-x)*fraction, y + (to_y-y)*fraction));
            }
            } @finally {
                mouse(NSEventTypeLeftMouseUp, point(action == 1 ? to_x : x, action == 1 ? to_y : y));
            }
        } else if (action == 2) {
            if (!text || std::strlen(text) > 1024) return 0;
            NSString *value = [[NSString alloc] initWithUTF8String:text];
            if (!value || ![window.firstResponder tryToPerform:@selector(insertText:) with:value]) return 0;
        } else if (action == 3) {
            if (!text) return 0;
            NSString *characters = nil;
            unsigned short code = 0;
            if (std::strcmp(text, "enter") == 0) { characters = @"\r"; code = 36; }
            else if (std::strcmp(text, "tab") == 0) { characters = @"\t"; code = 48; }
            else if (std::strcmp(text, "escape") == 0) { characters = @"\x1b"; code = 53; }
            else if (std::strcmp(text, "backspace") == 0) { characters = @"\x7f"; code = 51; }
            else if (std::strcmp(text, "left") == 0) { characters = @"\uf702"; code = 123; }
            else if (std::strcmp(text, "right") == 0) { characters = @"\uf703"; code = 124; }
            else if (std::strcmp(text, "up") == 0) { characters = @"\uf700"; code = 126; }
            else if (std::strcmp(text, "down") == 0) { characters = @"\uf701"; code = 125; }
            else return 0;
            for (NSNumber *down in @[@YES, @NO]) [window sendEvent:[NSEvent keyEventWithType:down.boolValue ? NSEventTypeKeyDown : NSEventTypeKeyUp location:NSZeroPoint modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:window.windowNumber context:nil characters:characters charactersIgnoringModifiers:characters isARepeat:NO keyCode:code]];
        } else return 0;
        [window displayIfNeeded];
        return 1;
    } @catch (NSException *) { return 0; }
}

int float_native_editor_resize(void *raw, int width, int height) {
    if (!raw || ![NSThread isMainThread]) return 0;
    NSWindow *window = (__bridge NSWindow *)raw;
    [window setContentSize:NSMakeSize(MAX(width, 1), MAX(height, 1))];
    return 1;
}

void float_native_editor_pump(void) {
    float_native_apply_accessory_policy(false);
    // Fallback for activation notifications that this manual pump delivers late.
    float_native_refresh_stacking(true);
    NSApplication *application = [NSApplication sharedApplication];
    NSTimeInterval waitSeconds = 0.0;
    for (NSWindow *window in application.windows) {
        if (float_native_is_editor_window(window) && [window isVisible]) {
            // JUCE editors use AppKit run-loop timers to drive OpenGL drawing.
            // An immediate poll starves those callbacks even though the child
            // continues servicing the run loop elsewhere between commands.
            // Bound the wait to the child command poll interval; hidden and
            // audio-only children keep the zero-wait path.
            waitSeconds = 0.01;
            break;
        }
    }
    if (waitSeconds > 0.0) {
        NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:waitSeconds];
        NSEvent *event = [application nextEventMatchingMask:NSEventMaskAny
                                                   untilDate:deadline
                                                      inMode:NSDefaultRunLoopMode
                                                     dequeue:YES];
        if (event) [application sendEvent:event];
    } else {
        NSEvent *event = [application nextEventMatchingMask:NSEventMaskAny
                                                   untilDate:[NSDate dateWithTimeIntervalSinceNow:0.0]
                                                      inMode:NSDefaultRunLoopMode
                                                     dequeue:YES];
        if (event) [application sendEvent:event];
    }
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
