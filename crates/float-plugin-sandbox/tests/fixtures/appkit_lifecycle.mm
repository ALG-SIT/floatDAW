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
        return ok ? 0 : 1;
    }
}
