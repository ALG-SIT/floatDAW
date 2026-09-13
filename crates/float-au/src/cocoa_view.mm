#import <AppKit/AppKit.h>
#import <AudioToolbox/AudioToolbox.h>
#import <AudioToolbox/AudioUnitUtilities.h>
#import <objc/message.h>
#include <atomic>
#include <array>
#include <utility>

struct FloatAuCocoaView {
    id controller;
    NSView *view;
};

using FloatAuEditorEventCallback = void (*)(void *, uint32_t, uint32_t, double, uint64_t);
struct FloatAuEditorListener {
    void *context;
    FloatAuEditorEventCallback callback;
    std::atomic<bool> suppressed;
    struct GestureSlot {
        uint32_t parameter {UINT32_MAX};
        uint64_t gesture {0};
        bool active {false};
    };
    std::array<GestureSlot, 32> gestures;
    uint64_t nextGesture;
};

static FloatAuEditorListener::GestureSlot *float_au_gesture_slot(
    FloatAuEditorListener *listener, uint32_t parameter, bool activate) {
    for (auto &slot : listener->gestures) {
        if (slot.active && slot.parameter == parameter) return &slot;
    }
    if (!activate) return nullptr;
    for (auto &slot : listener->gestures) {
        if (!slot.active) {
            slot.parameter = parameter;
            slot.gesture = listener->nextGesture++;
            slot.active = true;
            return &slot;
        }
    }
    return nullptr;
}

static void float_au_editor_listener(void *userData, void *, const AudioUnitEvent *event,
                                     UInt64, AudioUnitParameterValue value) {
    if (!userData || !event || !event->mArgument.mParameter.mAudioUnit) return;
    auto *listener = static_cast<FloatAuEditorListener *>(userData);
    if (!listener->callback || listener->suppressed.load(std::memory_order_acquire)) return;
    uint32_t kind = 0;
    auto *slot = float_au_gesture_slot(
        listener, event->mArgument.mParameter.mParameterID,
        event->mEventType == kAudioUnitEvent_BeginParameterChangeGesture);
    uint64_t gesture = slot ? slot->gesture : 0;
    switch (event->mEventType) {
        case kAudioUnitEvent_BeginParameterChangeGesture:
            kind = 1;
            break;
        case kAudioUnitEvent_ParameterValueChange:
            kind = 2;
            break;
        case kAudioUnitEvent_EndParameterChangeGesture:
            kind = 3;
            break;
        default:
            return;
    }
    listener->callback(listener->context, kind,
                       event->mArgument.mParameter.mParameterID, value, gesture);
    if (kind == 3 && slot) slot->active = false;
}

extern "C" void *float_au_editor_listener_install(AudioUnit unit, void *context,
                                                     FloatAuEditorEventCallback callback) {
    auto *userData = new FloatAuEditorListener;
    userData->context = context;
    userData->callback = callback;
    userData->suppressed.store(false, std::memory_order_relaxed);
    userData->nextGesture = 1;
    AUEventListenerRef listener = nullptr;
    if (AUEventListenerCreate(float_au_editor_listener, userData, nullptr, nullptr, 0.0f, 0.0f,
                              &listener) != noErr || !listener) {
        delete userData;
        return nullptr;
    }
    for (AudioUnitEventType type : {kAudioUnitEvent_BeginParameterChangeGesture,
                                    kAudioUnitEvent_ParameterValueChange,
                                    kAudioUnitEvent_EndParameterChangeGesture}) {
        AudioUnitEvent event {};
        event.mEventType = type;
        event.mArgument.mParameter.mAudioUnit = unit;
        event.mArgument.mParameter.mScope = kAudioUnitScope_Global;
        event.mArgument.mParameter.mElement = 0;
        event.mArgument.mParameter.mParameterID = kAUParameterListener_AnyParameter;
        if (AUEventListenerAddEventType(listener, nullptr, &event) != noErr) {
            AUListenerDispose(listener);
            delete userData;
            return nullptr;
        }
    }
    return new std::pair<AUEventListenerRef, FloatAuEditorListener *>(listener, userData);
}

extern "C" void float_au_editor_listener_set_suppressed(void *raw, bool suppressed) {
    if (!raw) return;
    auto *pair = static_cast<std::pair<AUEventListenerRef, FloatAuEditorListener *> *>(raw);
    pair->second->suppressed.store(suppressed, std::memory_order_release);
}

extern "C" void float_au_editor_listener_remove(void *raw) {
    if (!raw) return;
    auto *pair = static_cast<std::pair<AUEventListenerRef, FloatAuEditorListener *> *>(raw);
    AUListenerDispose(pair->first);
    delete pair->second;
    delete pair;
}

extern "C" FloatAuCocoaView *float_au_cocoa_view_create(AudioUnit unit) {
    UInt32 size = 0;
    if (AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_CocoaUI,
                                 kAudioUnitScope_Global, 0, &size, nullptr) != noErr ||
        size < sizeof(AudioUnitCocoaViewInfo)) return nullptr;
    AudioUnitCocoaViewInfo info {};
    if (AudioUnitGetProperty(unit, kAudioUnitProperty_CocoaUI,
                             kAudioUnitScope_Global, 0, &info, &size) != noErr ||
        !info.mCocoaAUViewBundleLocation || !info.mCocoaAUViewClass[0]) return nullptr;
    NSBundle *bundle = [NSBundle bundleWithURL:(__bridge NSURL *)info.mCocoaAUViewBundleLocation];
    if (!bundle) return nullptr;
    NSString *className = (__bridge NSString *)info.mCocoaAUViewClass[0];
    Class viewControllerClass = [bundle classNamed:className];
    if (!viewControllerClass) viewControllerClass = NSClassFromString(className);
    if (!viewControllerClass) return nullptr;
    id controller = [viewControllerClass alloc];
    if (controller) {
        using InitWithAudioUnit = id (*)(id, SEL, AudioUnit);
        controller = reinterpret_cast<InitWithAudioUnit>(objc_msgSend)(
            controller, sel_registerName("initWithAudioUnit:"), unit);
    }
    if (!controller || ![controller respondsToSelector:@selector(view)]) return nullptr;
    NSView *view = [controller view];
    if (!view) return nullptr;
    FloatAuCocoaView *result = new FloatAuCocoaView;
    result->controller = controller;
    result->view = view;
    return result;
}

extern "C" void *float_au_cocoa_view_native_view(FloatAuCocoaView *view) {
    return view ? (__bridge void *)view->view : nullptr;
}

extern "C" int float_au_cocoa_view_size(FloatAuCocoaView *view, int *width, int *height) {
    if (!view || !view->view) return 0;
    NSRect frame = [view->view frame];
    if (width) *width = (int)NSWidth(frame);
    if (height) *height = (int)NSHeight(frame);
    return 1;
}

extern "C" void float_au_cocoa_view_destroy(FloatAuCocoaView *view) {
    if (!view) return;
    delete view;
}
