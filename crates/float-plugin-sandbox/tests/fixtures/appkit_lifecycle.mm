#import <AppKit/AppKit.h>
#include <cstdio>
#include <thread>

extern "C" {
void float_native_prepare_appkit(void);
int float_native_appkit_activation_policy(void);
void *float_native_editor_create_content(int, int);
void *float_native_editor_open(void *, int, int, const char *, void *,
                              int (*)(void *, int, int), int);
int float_native_editor_show(void *);
int float_native_editor_hide(void *);
int float_native_editor_is_open(void *, int *, int *);
void float_native_editor_close(void *);
}

static bool require(bool condition, const char *message) {
    if (!condition) std::fprintf(stderr, "%s\n", message);
    return condition;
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
        window = float_native_editor_open(float_native_editor_create_content(320, 200),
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
        ok &= require(float_native_editor_hide(window) == 1, "editor hide failed");
        ok &= require(float_native_editor_show(window) == 1 && notifications == 1,
                      "editor reopen repeated AppKit launch");
        ok &= require(float_native_appkit_activation_policy() ==
                          NSApplicationActivationPolicyAccessory,
                      "presentation changed accessory policy");
        float_native_editor_close(window);
        window = nullptr;
        [[NSNotificationCenter defaultCenter] removeObserver:observer];
        return ok ? 0 : 1;
    }
}
