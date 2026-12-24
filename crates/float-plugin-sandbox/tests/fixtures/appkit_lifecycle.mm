#import <AppKit/AppKit.h>
#include <cstdio>
#include <chrono>
#include <thread>

extern "C" {
void float_native_prepare_appkit(void);
int float_native_appkit_activation_policy(void);
void *float_native_editor_create_content(int, int);
void *float_native_editor_open(void *, int, int, const char *, void *,
                              int (*)(void *, int, int), int);
void float_native_editor_pump(void);
void float_native_main_run_loop_pump(void);
int float_native_editor_show(void *);
int float_native_editor_hide(void *);
int float_native_editor_is_open(void *, int *, int *);
void float_native_editor_close(void *);
void *float_native_editor_retain_au_view(void *);
void *float_native_editor_mount_bar(void *, int);
int float_native_editor_take_vendor_click(void *);
}

static bool require(bool condition, const char *message) {
    if (!condition) std::fprintf(stderr, "%s\n", message);
    return condition;
}

static void *create_content_view() {
    NSView *view = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 320, 200)];
    return (__bridge_retained void *)view;
}

static bool verify_visible_callbacks() {
    NSApplication *app = [NSApplication sharedApplication];
    for (NSUInteger drained = 0; drained < 100; ++drained) {
        NSEvent *event = [app nextEventMatchingMask:NSEventMaskAny
                                         untilDate:[NSDate dateWithTimeIntervalSinceNow:0.0]
                                            inMode:NSDefaultRunLoopMode
                                           dequeue:YES];
        if (!event) break;
        [app sendEvent:event];
    }
    __block int timerCallbacks = 0;
    NSTimer *timer = [NSTimer timerWithTimeInterval:0.005
                                           repeats:NO
                                             block:^(__unused NSTimer *firedTimer) {
        ++timerCallbacks;
    }];
    [[NSRunLoop currentRunLoop] addTimer:timer forMode:NSDefaultRunLoopMode];
    __block int updateCallbacks = 0;
    id observer = [[NSNotificationCenter defaultCenter]
        addObserverForName:NSWindowDidUpdateNotification
                    object:NSApp.keyWindow queue:nil usingBlock:^(NSNotification *) {
        ++updateCallbacks;
    }];
    // The host calls the editor pump once per outer command-loop iteration.
    // AppKit may return early for an already-queued event, so a single call
    // does not promise that a timer whose deadline is still in the future has
    // fired. Exercise the same repeated-pump contract with a bounded deadline.
    const auto deadline = std::chrono::steady_clock::now() +
                          std::chrono::milliseconds(100);
    do {
        float_native_editor_pump();
        if (timerCallbacks == 0) std::this_thread::sleep_for(std::chrono::milliseconds(1));
    } while (timerCallbacks == 0 && std::chrono::steady_clock::now() < deadline);
    float_native_main_run_loop_pump();
    [[NSNotificationCenter defaultCenter] removeObserver:observer];
    return require(timerCallbacks == 1, "visible editor pump did not service AppKit timer") &&
           require(updateCallbacks > 0, "visible editor pump did not service window update");
}

@interface FixtureVendorView : NSView
@property(nonatomic) int clicks;
@end
@implementation FixtureVendorView
// 画面のロック中などは窓がキーになれず、AppKitが最初のクリックを窓の活性化に使う。
// ホストがクリックを一度だけ通すことを見る試験なので、窓の状態に左右されないようにする。
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (void)mouseDown:(NSEvent *)event { self.clicks++; }
@end

// AU側の参照を残したまま、同じビューで窓を作り直す。実製品のGUIは使わない。
static bool verify_borrowed_view() {
    FixtureVendorView *view = [[FixtureVendorView alloc] initWithFrame:NSMakeRect(0, 0, 320, 200)];
    void *borrowed = (__bridge void *)view;
    void *background = nullptr;
    std::thread worker([&] { background = float_native_editor_retain_au_view(borrowed); });
    worker.join();
    if (!require(!background, "メインスレッド外のビュー取得を拒否しなかった")) return false;
    for (int i = 1; i <= 2; ++i) {
        @autoreleasepool {
            void *raw = float_native_editor_open(float_native_editor_retain_au_view(borrowed),
                320, 200, "Float AU fixture", nullptr, nullptr, 0);
            NSWindow *window = (__bridge NSWindow *)raw;
            if (!require(float_native_editor_mount_bar(raw, 80) && !window.visible &&
                         view.window == window && NSHeight(window.contentView.bounds) == 280 &&
                         NSHeight(view.bounds) == 200, "取り付け時に純正ビューの寸法が変化した")) return false;
            if (!float_native_editor_show(raw)) return false;
            [window sendEvent:[NSEvent mouseEventWithType:NSEventTypeLeftMouseDown
                location:NSMakePoint(20, 25) modifierFlags:0 timestamp:0 windowNumber:window.windowNumber
                context:nil eventNumber:1 clickCount:1 pressure:1]];
            int observed = float_native_editor_take_vendor_click(raw);
            bool delivered = view.clicks == i && observed && !float_native_editor_take_vendor_click(raw);
            if (!delivered) std::fprintf(stderr, "期待=%d 到達=%d 検出=%d\n", i, view.clicks, observed);
            float_native_editor_close(raw);
            if (!require(delivered, "純正ビューにクリックが一度だけ届かなかった")) return false;
        }
    }
    return true;
}

int main(int argc, char **) {
    @autoreleasepool {
        const bool showImmediately = argc > 1;
        NSApplication *app = [NSApplication sharedApplication];
        __block int notifications = 0;
        __block void *window = nullptr;
        id observer = [[NSNotificationCenter defaultCenter]
            addObserverForName:NSApplicationWillFinishLaunchingNotification
                        object:nil queue:nil usingBlock:^(NSNotification *) {
                ++notifications;
                // The launch notification may synchronously re-enter presentation.
                if (window) float_native_editor_show(window);
            }];
        float_native_prepare_appkit();
        float_native_prepare_appkit();
        bool ok = require(notifications == 0, "bootstrap finished AppKit launch") &&
                  require(float_native_appkit_activation_policy() ==
                              NSApplicationActivationPolicyAccessory,
                          "bootstrap did not retain accessory policy") &&
                  require(app.windows.count == 0, "bootstrap created a window");
        window = float_native_editor_open(create_content_view(),
                                          320, 200, "Float AppKit lifecycle fixture",
                                          nullptr, nullptr, showImmediately ? 1 : 0);
        ok &= require(window != nullptr, "editor creation failed");
        ok &= require(notifications == (showImmediately ? 1 : 0),
                      "editor creation finished launch at the wrong time");
        int width = 0, height = 0;
        ok &= require((float_native_editor_is_open(window, &width, &height) != 0) == showImmediately,
                      "editor initial visibility is wrong");
        int backgroundShow = -1;
        void *nativeWindow = window;
        std::thread background([&] { backgroundShow = float_native_editor_show(nativeWindow); });
        background.join();
        ok &= require(backgroundShow == 0 && notifications == (showImmediately ? 1 : 0),
                      "background presentation initialized AppKit");
        ok &= require(float_native_editor_show(window) == 1, "editor show failed");
        ok &= require(notifications == 1, "presentation did not finish launch exactly once");
        ok &= require(float_native_editor_is_open(window, &width, &height) == 1,
                      "presented editor is invisible");
        ok &= verify_visible_callbacks();
        ok &= require(float_native_editor_hide(window) == 1, "editor hide failed");
        ok &= require(float_native_editor_show(window) == 1 && notifications == 1,
                      "editor reopen repeated AppKit launch");
        ok &= verify_visible_callbacks();
        ok &= require(float_native_appkit_activation_policy() ==
                          NSApplicationActivationPolicyAccessory,
                      "presentation changed accessory policy");
        float_native_editor_close(window);
        window = nullptr;
        [[NSNotificationCenter defaultCenter] removeObserver:observer];
        if (!showImmediately) ok &= verify_borrowed_view();
        return ok ? 0 : 1;
    }
}
