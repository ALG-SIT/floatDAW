#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cmath>
#include <vector>
#include <atomic>
#import <CoreGraphics/CoreGraphics.h>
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

// ---- Initial placement ------------------------------------------------------
// AppKit's NSWindow origin is the bottom-left of the *global* screen space, so a window created with
// NSMakeRect(0, 0, ...) lands in the bottom-left corner of the primary screen every time. Placement
// is therefore decided explicitly: a remembered user position (clamped to the screens that exist now)
// wins, otherwise the editor is centered over the DAW window's own screen, otherwise over the main
// screen. All rectangles are AppKit coordinates (x, y, w, h); screens are their *visible* frames.
static double float_native_clamp(double value, double low, double high) {
    return high < low ? low : (value < low ? low : (value > high ? high : value));
}

static double float_native_overlap(double ax, double ay, double aw, double ah,
                                   double bx, double by, double bw, double bh) {
    const double w = std::fmin(ax + aw, bx + bw) - std::fmax(ax, bx);
    const double h = std::fmin(ay + ah, by + bh) - std::fmax(ay, by);
    return (w > 0 && h > 0) ? w * h : 0.0;
}

static int float_native_pick_screen(const double *screens, int count, double x, double y, double w, double h) {
    int best = 0;
    double best_overlap = -1.0, best_distance = 1e300;
    for (int i = 0; i < count; ++i) {
        const double *sc = screens + i * 4;
        const double overlap = float_native_overlap(x, y, w, h, sc[0], sc[1], sc[2], sc[3]);
        const double dx = (x + w / 2) - (sc[0] + sc[2] / 2), dy = (y + h / 2) - (sc[1] + sc[3] / 2);
        const double distance = dx * dx + dy * dy;
        if (overlap > best_overlap || (overlap == best_overlap && overlap == 0.0 && distance < best_distance)) {
            best = i; best_overlap = overlap; best_distance = distance;
        }
    }
    return best;
}

// Pure geometry (no AppKit): returns 1 and the window origin, or 0 when there is no screen.
// `saved` / `host` are optional (NULL). The result always keeps the window inside one visible frame
// (a window larger than the screen is top-left aligned so its title bar stays reachable).
extern "C" int float_native_place_frame(double width, double height, const double *screens, int screen_count,
                             const double *host, const double *saved, double *out_x, double *out_y) {
    if (!screens || screen_count <= 0 || !out_x || !out_y) return 0;
    double x, y;
    int index;
    if (saved) {
        index = float_native_pick_screen(screens, screen_count, saved[0], saved[1], width, height);
        x = saved[0]; y = saved[1];
    } else if (host) {
        index = float_native_pick_screen(screens, screen_count, host[0], host[1], host[2], host[3]);
        x = host[0] + (host[2] - width) / 2; y = host[1] + (host[3] - height) / 2;
    } else {
        index = 0;
        x = screens[0] + (screens[2] - width) / 2; y = screens[1] + (screens[3] - height) / 2;
    }
    const double *sc = screens + index * 4;
    *out_x = float_native_clamp(x, sc[0], sc[0] + sc[2] - width);
    *out_y = float_native_clamp(y, sc[1], sc[1] + sc[3] - height);
    if (height > sc[3]) *out_y = sc[1] + sc[3] - height;
    return 1;
}

static NSMutableDictionary<NSString *, NSValue *> *float_native_saved_frames() {
    static NSMutableDictionary<NSString *, NSValue *> *frames = nil;
    if (!frames) frames = [NSMutableDictionary dictionary];
    return frames;
}

// The DAW (host) main window rectangle in AppKit coordinates, via the window server's public,
// permission-free metadata (owner pid + bounds only). NO when the host has no suitable window.
static bool float_native_host_window_frame(double out[4]);
static int g_placement_host_pid = 0;
static char g_placement_key_tag;
static std::atomic<int> g_live_move_observers{0};

// Smallest ordinal not used by a live editor window with the same title, so two plug-in instances
// with one title keep separate remembered positions (within this process only).
static NSString *float_native_placement_key(NSString *title) {
    for (int ordinal = 0;; ++ordinal) {
        NSString *candidate = [NSString stringWithFormat:@"%@#%d", title, ordinal];
        bool used = false;
        for (NSWindow *other in [[NSApplication sharedApplication] windows]) {
            if (!float_native_is_editor_window(other)) continue;
            if ([objc_getAssociatedObject(other, &g_placement_key_tag) isEqualToString:candidate]) { used = true; break; }
        }
        if (!used) return candidate;
    }
}

static void float_native_place_window(NSWindow *window, NSString *key) {
    NSArray<NSScreen *> *screens = [NSScreen screens];
    if (screens.count == 0) return;
    std::vector<double> rects;
    for (NSScreen *screen in screens) {
        const NSRect v = [screen visibleFrame];
        rects.insert(rects.end(), {v.origin.x, v.origin.y, v.size.width, v.size.height});
    }
    const NSRect frame = [window frame];
    NSValue *remembered = key ? float_native_saved_frames()[key] : nil;
    double saved[4], host[4];
    const bool has_saved = remembered != nil;
    if (has_saved) { const NSRect r = [remembered rectValue]; saved[0] = r.origin.x; saved[1] = r.origin.y; saved[2] = r.size.width; saved[3] = r.size.height; }
    const bool has_host = !has_saved && float_native_host_window_frame(host);
    double x = 0, y = 0;
    if (!float_native_place_frame(frame.size.width, frame.size.height, rects.data(), (int)screens.count,
                                  has_host ? host : nullptr, has_saved ? saved : nullptr, &x, &y)) return;
    [window setFrameOrigin:NSMakePoint(x, y)];
}

static bool float_native_host_window_frame(double out[4]) {
    if (g_placement_host_pid <= 0) return false;
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID);
    if (!list) return false;
    bool found = false;
    const double primary_height = [[NSScreen screens] firstObject].frame.size.height;
    for (NSDictionary *info in (__bridge NSArray *)list) {
        if ([info[(id)kCGWindowOwnerPID] intValue] != g_placement_host_pid) continue;
        if ([info[(id)kCGWindowLayer] intValue] != 0) continue;
        CGRect bounds;
        if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)info[(id)kCGWindowBounds], &bounds)) continue;
        if (bounds.size.width < 200 || bounds.size.height < 150) continue;
        out[0] = bounds.origin.x; out[1] = primary_height - (bounds.origin.y + bounds.size.height);
        out[2] = bounds.size.width; out[3] = bounds.size.height;
        found = true;
        break;
    }
    CFRelease(list);
    return found;
}

static void float_native_remember_window(NSWindow *window) {
    NSString *key = objc_getAssociatedObject(window, &g_placement_key_tag);
    if (key) float_native_saved_frames()[key] = [NSValue valueWithRect:[window frame]];
}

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
// The original NSView stays the IPlugView parent and the computer-use surface.
@property(nonatomic, strong) NSView *vendorView;
@property(nonatomic, assign) CGFloat barHeight;
@property(nonatomic, assign) BOOL vendorClicked;
@property(nonatomic, assign) BOOL ownedSpaceDown;
@property(nonatomic, strong) id moveObserver;
@end

static bool float_native_is_editor_window(NSWindow *window) {
    return [window isKindOfClass:[FloatNativeEditorWindow class]];
}

@implementation FloatNativeEditorWindowDelegate
- (void)windowDidResize:(NSNotification *)notification {
    NSWindow *window = notification.object;
    NSRect bounds = ((FloatNativeEditorWindow *)window).vendorView.bounds;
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

// Space presses CAPTURED by the editor window before any view could consume them (never a text
// editor, modifier press or repeat). Counted once per physical press and then drained by the child.
static std::atomic<unsigned long long> g_captured_space_presses{0};

// True when the first responder is a text editor, where Space must stay a character: a field
// editor (NSText) or ANY native text-input client. Vendor text editors implement the
// NSTextInputClient protocol (not NSTextView's optional isEditable) and may not be composing yet,
// so conformance alone marks a text editor. Plain views that merely consume keys are not clients.
static bool float_native_responder_is_text_input(id responder) {
    return [responder isKindOfClass:[NSText class]] ||
           [responder conformsToProtocol:@protocol(NSTextInputClient)];
}
@implementation FloatNativeEditorWindow
// Only this window class sees the hook, so other windows and other applications are untouched.
// A Space press that is not text input is taken here, before any plug-in view can consume it as
// its own shortcut, and counted once; the matching repeats and key-up are swallowed too.
// Ownership of a captured press ends at its key-up, and is dropped on every boundary where that
// key-up could be lost (focus leaving the window, hiding, becoming key again) or a fresh,
// non-repeat key-down starts a new sequence. A lost key-up can therefore never swallow later events.
- (void)resignKeyWindow { self.ownedSpaceDown = NO; [super resignKeyWindow]; }
- (void)becomeKeyWindow { self.ownedSpaceDown = NO; [super becomeKeyWindow]; }
- (void)orderOut:(id)sender { self.ownedSpaceDown = NO; [super orderOut:sender]; }
- (void)close { self.ownedSpaceDown = NO; [super close]; }

- (void)sendEvent:(NSEvent *)event {
    const NSEventType type = event.type;
    // フォーカスを移さないノブも対象にする。イベントは消費しない。
    if (self.barHeight && (type == NSEventTypeLeftMouseDown || type == NSEventTypeRightMouseDown || type == NSEventTypeOtherMouseDown)) {
        NSView *hit = [self.contentView hitTest:event.locationInWindow];
        if ([hit isDescendantOf:self.vendorView]) self.vendorClicked = YES;
    }
    if (type == NSEventTypeKeyDown && !event.isARepeat) self.ownedSpaceDown = NO;  // fresh sequence
    if ((type == NSEventTypeKeyDown || type == NSEventTypeKeyUp) && event.keyCode == 49 /* kVK_Space */) {
        const NSEventModifierFlags blocked = NSEventModifierFlagCommand | NSEventModifierFlagControl |
                                             NSEventModifierFlagOption | NSEventModifierFlagShift;
        if (type == NSEventTypeKeyUp) {
            if (self.ownedSpaceDown) { self.ownedSpaceDown = NO; return; }
        } else if (event.isARepeat) {
            // Repeats and key-up of a captured press stay ours even if modifiers changed meanwhile;
            // the modifier test below only decides whether a NEW press may be captured.
            if (self.ownedSpaceDown) return;
        } else if ((event.modifierFlags & blocked) == 0 &&
                   !float_native_responder_is_text_input(self.firstResponder) &&
                   !(self.barHeight && [self.firstResponder isKindOfClass:[NSView class]] &&
                     ![(NSView *)self.firstResponder isDescendantOf:self.vendorView])) {
            self.ownedSpaceDown = YES;
            g_captured_space_presses.fetch_add(1);
            return;
        }
    }
    [super sendEvent:event];
}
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

// Test support only (no production caller): injects one Space key event through -sendEvent:, the
// same entry point real key events use. `repeat` marks auto-repeat; `flags` are NSEventModifierFlags.
int float_native_test_inject_space(void *raw, int key_up, int repeat, unsigned long flags) {
    if (!raw || ![NSThread isMainThread]) return 0;
    NSWindow *w = (__bridge NSWindow *)raw;
    [w sendEvent:[NSEvent keyEventWithType:key_up ? NSEventTypeKeyUp : NSEventTypeKeyDown location:NSZeroPoint modifierFlags:(NSEventModifierFlags)flags
                  timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:w.windowNumber context:nil characters:@" "
                  charactersIgnoringModifiers:@" " isARepeat:repeat != 0 keyCode:49]];
    return 1;
}

// Diagnostics for the placement probe: move observers currently registered by editor windows.
int float_native_debug_move_observer_count(void) { return g_live_move_observers.load(); }

// Takes at most `max` captured presses; the remainder stays for the next call (no loss).
unsigned long long float_native_take_transport_toggles(unsigned long long max) {
    unsigned long long pending = g_captured_space_presses.load();
    while (pending != 0) {
        const unsigned long long take = pending < max ? pending : max;
        if (g_captured_space_presses.compare_exchange_weak(pending, pending - take)) return take;
    }
    return 0;
}

void *float_native_editor_create_content(int width, int height) {
    NSRect frame = NSMakeRect(0, 0, MAX(width, 1), MAX(height, 1));
    return (__bridge_retained void *)[[NSView alloc] initWithFrame:frame];
}

void float_native_editor_configure_stacking(int host_pid, FloatNativeStackingPolicy policy) {
    // Idempotent; called on the main thread at child entry. A missing policy or
    // host pid leaves the default stacking in place.
    if (![NSThread isMainThread] || g_stacking_observer || !policy || host_pid <= 0) return;
    g_stacking_host_pid = host_pid;
    g_placement_host_pid = host_pid;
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
    // Same-title editor windows (two instances of one plug-in) must never merge into tabs: AppKit
    // would also move the later window onto the earlier one's position.
    [window setTabbingMode:NSWindowTabbingModeDisallowed];
    float_native_configure_window_stacking(window);
    [window setTitle:windowTitle ?: @"Float Plug-in"];
    NSView *contentView = (__bridge NSView *)content;
    [contentView setAutoresizingMask:(NSViewWidthSizable | NSViewHeightSizable)];
    [window setContentView:contentView];
    ((FloatNativeEditorWindow *)window).vendorView = contentView;
    CFBridgingRelease(content);
    // Place before anything is shown: a remembered position, else centered on the DAW's screen.
    NSString *placementKey = float_native_placement_key(windowTitle);
    float_native_place_window(window, placementKey);
    objc_setAssociatedObject(window, &g_placement_key_tag, placementKey, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    ((FloatNativeEditorWindow *)window).moveObserver =
        [[NSNotificationCenter defaultCenter] addObserverForName:NSWindowDidMoveNotification object:window queue:nil
            usingBlock:^(NSNotification *note) { float_native_remember_window((NSWindow *)note.object); }];
    g_live_move_observers.fetch_add(1);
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

// AUは借用、VST3は所有権移動。窓生成側が解放する参照をここで揃える。
void *float_native_editor_retain_au_view(void *view) {
    if (!view || ![NSThread isMainThread]) return nullptr;
    return (__bridge_retained void *)(__bridge NSView *)view;
}

int float_native_editor_take_vendor_click(void *raw) {
    if (!raw || ![NSThread isMainThread]) return 0;
    FloatNativeEditorWindow *window = (__bridge FloatNativeEditorWindow *)raw;
    BOOL clicked = window.vendorClicked;
    window.vendorClicked = NO;
    return clicked;
}

// Called before IPlugView::attached, while the window is hidden. The top sibling is
// installed by wry in this process only. AppKit owns both subviews until teardown.
void *float_native_editor_mount_bar(void *raw, int height) {
    if (!raw || ![NSThread isMainThread] || height <= 0) return nullptr;
    FloatNativeEditorWindow *window = (__bridge FloatNativeEditorWindow *)raw;
    if (window.barHeight || window.visible) return nullptr;
    float_native_finish_launching_for_presentation();
    NSView *vendor = window.vendorView;
    NSRect original = vendor.bounds;
    NSView *root = [[NSView alloc] initWithFrame:original];
    id<NSWindowDelegate> delegate = window.delegate;
    window.delegate = nil; // Do not call IPlugView::onSize before attached.
    window.contentView = root;
    window.barHeight = height;
    window.contentMinSize = NSMakeSize(1, height + 1);
    [window setContentSize:NSMakeSize(NSWidth(original), NSHeight(original) + height)];
    vendor.frame = original;
    vendor.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [root addSubview:vendor];
    window.delegate = delegate;
    float_native_place_window(window, objc_getAssociatedObject(window, &g_placement_key_tag));
    return (__bridge void *)root;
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
    NSRect contentBounds = ((FloatNativeEditorWindow *)window).vendorView.bounds;
    if (width) *width = (int)NSWidth(contentBounds);
    if (height) *height = (int)NSHeight(contentBounds);
    if (![window isVisible]) return 0;
    if ([window isKindOfClass:[FloatNativeEditorWindow class]] &&
        ((FloatNativeEditorWindow *)window).closeRequested) {
        return 0;
    }
    return 1;
}

// Window frame in AppKit coordinates, for diagnostics and the placement probe.
int float_native_editor_frame(void *raw, double *out) {
    if (!raw || !out) return 0;
    const NSRect f = [(__bridge NSWindow *)raw frame];
    out[0] = f.origin.x; out[1] = f.origin.y; out[2] = f.size.width; out[3] = f.size.height;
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
            NSView *view = ((FloatNativeEditorWindow *)window).vendorView;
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
                NSRect client = [window convertRectToScreen:[view convertRect:bounds toView:nil]];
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
                // Detailed editors (e.g. Kontakt browsers) can exceed the 512 KiB PNG budget at full
                // size. Coordinates are normalized, so shrink the image instead of failing the snapshot.
                for (int attempt = 0; png && png.length > 512 * 1024 && attempt < 6; ++attempt) {
                    NSInteger nw = MAX(1, (NSInteger)std::floor(captured.pixelsWide * 0.85));
                    NSInteger nh = MAX(1, (NSInteger)std::floor(captured.pixelsHigh * 0.85));
                    NSBitmapImageRep *smaller = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:nw pixelsHigh:nh bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
                    if (!smaller) break;
                    smaller.size = NSMakeSize(nw, nh);
                    [NSGraphicsContext saveGraphicsState];
                    NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:smaller];
                    [NSGraphicsContext setCurrentContext:ctx];
                    ctx.imageInterpolation = NSImageInterpolationHigh;
                    [captured drawInRect:NSMakeRect(0, 0, nw, nh) fromRect:NSZeroRect operation:NSCompositingOperationCopy fraction:1.0 respectFlipped:NO hints:nil];
                    [NSGraphicsContext restoreGraphicsState];
                    captured = smaller;
                    png = [captured representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
                }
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
        NSView *view = ((FloatNativeEditorWindow *)window).vendorView;
        // Never type into, or use keyboard navigation in, the Float settings surface.
        if (action >= 2 && ((FloatNativeEditorWindow *)window).barHeight &&
            (![window.firstResponder isKindOfClass:[NSView class]] ||
             ![(NSView *)window.firstResponder isDescendantOf:view])) return 0;
        auto point = [view](double px, double py) {
            NSRect bounds = view.bounds;
            NSPoint local = NSMakePoint(NSMinX(bounds) + px * NSWidth(bounds), NSMinY(bounds) + (view.isFlipped ? py : 1.0 - py) * NSHeight(bounds));
            // The point at normalized y=0 must be inside the vendor view, not
            // on its exclusive upper edge, which belongs to the settings strip.
            local.y = std::min(local.y, std::nextafter(NSMaxY(bounds), NSMinY(bounds)));
            return [view convertPoint:local toView:nil];
        };
        auto valid = [](double px, double py) { return std::isfinite(px) && std::isfinite(py) && px >= 0 && px < 1 && py >= 0 && py < 1; };
        auto mouse = [window](NSEventType type, NSPoint location) {
            NSEvent *event = [NSEvent mouseEventWithType:type location:location modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:window.windowNumber context:nil eventNumber:1 clickCount:1 pressure:type == NSEventTypeLeftMouseUp ? 0.0 : 1.0];
            [window sendEvent:event];
        };
        if (action == 0 || action == 1) {
            if (!valid(x, y) || (action == 1 && !valid(to_x, to_y))) return 0;
            if (((FloatNativeEditorWindow *)window).barHeight) {
                NSView *root = window.contentView;
                NSView *hit = [root hitTest:[root.superview convertPoint:point(x, y) fromView:nil]];
                if (hit != view && ![hit isDescendantOf:view]) return 0;
            }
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
    [window setContentSize:NSMakeSize(MAX(width, 1), MAX(height, 1) + ((FloatNativeEditorWindow *)window).barHeight)];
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
    float_native_remember_window(window);
    if ([window isKindOfClass:[FloatNativeEditorWindow class]]) {
        FloatNativeEditorWindow *editor = (FloatNativeEditorWindow *)window;
        if (editor.moveObserver) {
            [[NSNotificationCenter defaultCenter] removeObserver:editor.moveObserver];
            editor.moveObserver = nil;
            g_live_move_observers.fetch_sub(1);
        }
        objc_setAssociatedObject(window, &g_placement_key_tag, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    [window setDelegate:nil];
    [window close];
}

}
