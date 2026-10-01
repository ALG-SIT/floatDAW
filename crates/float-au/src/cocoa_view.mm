#import <AppKit/AppKit.h>
#import <AudioToolbox/AudioToolbox.h>
#import <AudioToolbox/AudioUnitUtilities.h>
#import <CoreFoundation/CoreFoundation.h>
#import <objc/message.h>
#include <atomic>
#include <array>
#include <utility>
#include <vector>

struct FloatAuCocoaView {
    id controller;
    NSView *view;
    AudioUnit unit;
    void *listener;
};

using FloatAuEditorEventCallback = void (*)(void *, uint32_t, uint32_t, double, uint64_t);
struct FloatAuEditorListener {
    void *context;
    FloatAuEditorEventCallback callback;
    std::atomic<bool> suppressed;
    struct SuppressedParameter {
        std::atomic<uint32_t> parameter {UINT32_MAX};
        std::atomic<uint32_t> valueBits {0};
        std::atomic<bool> active {false};
    };
    std::array<SuppressedParameter, 32> suppressedParameters;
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
    const uint32_t parameter = event->mArgument.mParameter.mParameterID;
    const uint32_t valueBits = *reinterpret_cast<const uint32_t *>(&value);
    for (auto &suppressed : listener->suppressedParameters) {
        if (suppressed.active.load(std::memory_order_acquire) &&
            suppressed.parameter.load(std::memory_order_relaxed) == parameter &&
            suppressed.valueBits.load(std::memory_order_relaxed) == valueBits) {
            suppressed.active.store(false, std::memory_order_release);
            return;
        }
    }
    uint32_t kind = 0;
    const bool hadSlot = float_au_gesture_slot(listener, parameter, false) != nullptr;
    const bool synthetic = event->mEventType == kAudioUnitEvent_ParameterValueChange && !hadSlot;
    auto *slot = float_au_gesture_slot(listener, parameter, synthetic ||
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
    if (synthetic && slot && slot->active) {
        listener->callback(listener->context, 1, parameter, value, gesture);
    }
    listener->callback(listener->context, kind, parameter, value, gesture);
    if (synthetic && slot && slot->active) {
        listener->callback(listener->context, 3, parameter, value, gesture);
    }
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
    if (AUEventListenerCreate(float_au_editor_listener, userData, CFRunLoopGetMain(),
                              kCFRunLoopDefaultMode, 0.0f, 0.0f,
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

extern "C" void float_au_editor_listener_mark_suppressed(void *raw, uint32_t parameter,
                                                           float value) {
    if (!raw) return;
    auto *pair = static_cast<std::pair<AUEventListenerRef, FloatAuEditorListener *> *>(raw);
    for (auto &slot : pair->second->suppressedParameters) {
        if (!slot.active.load(std::memory_order_acquire)) {
            slot.parameter.store(parameter, std::memory_order_relaxed);
            slot.valueBits.store(*reinterpret_cast<uint32_t *>(&value), std::memory_order_relaxed);
            slot.active.store(true, std::memory_order_release);
            return;
        }
    }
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

extern "C" FloatAuCocoaView *float_au_cocoa_view_create(AudioUnit unit, void *listener) {
    UInt32 size = 0;
    if (AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_CocoaUI,
                                 kAudioUnitScope_Global, 0, &size, nullptr) != noErr ||
        size < sizeof(AudioUnitCocoaViewInfo)) return nullptr;
    // The property is variable length: one bundle URL followed by one class
    // name per view factory, so it cannot be read into a single struct.
    std::vector<uint8_t> storage(size);
    auto &info = *reinterpret_cast<AudioUnitCocoaViewInfo *>(storage.data());
    if (AudioUnitGetProperty(unit, kAudioUnitProperty_CocoaUI,
                             kAudioUnitScope_Global, 0, storage.data(), &size) != noErr) return nullptr;
    const UInt32 classCount = (size - sizeof(CFURLRef)) / sizeof(CFStringRef);
    if (!info.mCocoaAUViewBundleLocation || classCount == 0 || !info.mCocoaAUViewClass[0]) {
        if (info.mCocoaAUViewBundleLocation) CFRelease(info.mCocoaAUViewBundleLocation);
        for (UInt32 index = 0; index < classCount; ++index) {
            if (info.mCocoaAUViewClass[index]) CFRelease(info.mCocoaAUViewClass[index]);
        }
        return nullptr;
    }
    // The property hands us retained references (AudioUnitProperties.h).
    NSURL *bundleURL = (__bridge_transfer NSURL *)info.mCocoaAUViewBundleLocation;
    NSString *className = (__bridge_transfer NSString *)info.mCocoaAUViewClass[0];
    for (UInt32 index = 1; index < classCount; ++index) {
        if (info.mCocoaAUViewClass[index]) CFRelease(info.mCocoaAUViewClass[index]);
    }
    NSBundle *bundle = [NSBundle bundleWithURL:bundleURL];
    if (!bundle) return nullptr;
    Class factoryClass = [bundle classNamed:className];
    if (!factoryClass) factoryClass = NSClassFromString(className);
    if (!factoryClass) return nullptr;
    id controller = nil;
    NSView *view = nil;
    @try {
        // AUv2 Cocoa UI contract: the class is a view factory conforming to
        // AUCocoaUIBase; it is created with -init and asked for a view. Calling
        // any other initializer (for example -initWithAudioUnit:) raises an
        // unrecognized-selector exception inside plug-ins such as Kontakt 8.
        if ([factoryClass instancesRespondToSelector:@selector(uiViewForAudioUnit:withSize:)]) {
            controller = [[factoryClass alloc] init];
            using UiView = NSView *(*)(id, SEL, AudioUnit, NSSize);
            view = reinterpret_cast<UiView>(objc_msgSend)(
                controller, @selector(uiViewForAudioUnit:withSize:), unit, NSZeroSize);
        } else if ([factoryClass instancesRespondToSelector:sel_registerName("initWithAudioUnit:")]) {
            using InitWithAudioUnit = id (*)(id, SEL, AudioUnit);
            controller = reinterpret_cast<InitWithAudioUnit>(objc_msgSend)(
                [factoryClass alloc], sel_registerName("initWithAudioUnit:"), unit);
            if ([controller respondsToSelector:@selector(view)]) view = [controller view];
        }
    } @catch (NSException *exception) {
        NSLog(@"float-plugin-host: AU Cocoa view creation raised %@", exception.name);
        return nullptr;
    }
    if (!controller || !view) return nullptr;
    FloatAuCocoaView *result = new FloatAuCocoaView;
    result->controller = controller;
    result->view = view;
    result->unit = unit;
    result->listener = listener;
    return result;
}

extern "C" int float_au_cocoa_view_restore_parameter(FloatAuCocoaView *view, uint32_t parameter,
                                                       float value) {
    if (!view || !view->unit) return 0;
    if (view->listener) {
        float_au_editor_listener_mark_suppressed(view->listener, parameter, value);
        float_au_editor_listener_set_suppressed(view->listener, true);
    }
    const bool success = AudioUnitSetParameter(view->unit, parameter, kAudioUnitScope_Global, 0,
                                               value, 0) == noErr;
    if (view->listener) float_au_editor_listener_set_suppressed(view->listener, false);
    return success;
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
