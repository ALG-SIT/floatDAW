#import <AppKit/AppKit.h>
#import <AudioToolbox/AudioToolbox.h>
#import <AudioToolbox/AudioUnitUtilities.h>
#import <CoreFoundation/CoreFoundation.h>
#import <objc/message.h>
#include <algorithm>
#include <atomic>
#include <array>
#include <map>
#include <cstdint>
#include <cstring>
#include <mach/mach_time.h>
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
        std::atomic<uint64_t> expiresAtTicks {0};
        std::atomic<bool> active {false};
    };
    std::array<SuppressedParameter, 32> suppressedParameters;
    std::atomic<uint32_t> nextSuppressedParameter {0};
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

static uint32_t float_au_value_bits(float value) {
    uint32_t bits = 0;
    static_assert(sizeof(bits) == sizeof(value), "Audio Unit parameter float is 32-bit");
    std::memcpy(&bits, &value, sizeof(bits));
    return bits;
}

static uint64_t float_au_monotonic_ticks() {
    return mach_absolute_time();
}

static uint64_t float_au_echo_window_ticks() {
    mach_timebase_info_data_t timebase {};
    if (mach_timebase_info(&timebase) != KERN_SUCCESS || timebase.numer == 0) return 0;
    constexpr uint64_t windowNs = 500'000'000;
    return windowNs * timebase.denom / timebase.numer;
}

static void float_au_mark_suppressed_parameter(FloatAuEditorListener *listener,
                                               uint32_t parameter, float value) {
    FloatAuEditorListener::SuppressedParameter *selected = nullptr;
    const uint64_t now = float_au_monotonic_ticks();
    for (auto &slot : listener->suppressedParameters) {
        bool active = slot.active.load(std::memory_order_acquire);
        if (active && slot.expiresAtTicks.load(std::memory_order_relaxed) <= now) {
            slot.active.store(false, std::memory_order_release);
            active = false;
        }
        if (active && slot.parameter.load(std::memory_order_relaxed) == parameter) {
            selected = &slot;
            break;
        }
        if (!selected && !active) selected = &slot;
    }
    if (!selected) {
        const auto index = listener->nextSuppressedParameter.fetch_add(
            1, std::memory_order_relaxed) % listener->suppressedParameters.size();
        selected = &listener->suppressedParameters[index];
    }
    selected->active.store(false, std::memory_order_release);
    selected->parameter.store(parameter, std::memory_order_relaxed);
    selected->valueBits.store(float_au_value_bits(value), std::memory_order_relaxed);
    selected->expiresAtTicks.store(now + float_au_echo_window_ticks(),
                                   std::memory_order_relaxed);
    selected->active.store(true, std::memory_order_release);
}

static void float_au_editor_listener(void *userData, void *, const AudioUnitEvent *event,
                                     UInt64, AudioUnitParameterValue value) {
    if (!userData || !event || !event->mArgument.mParameter.mAudioUnit) return;
    auto *listener = static_cast<FloatAuEditorListener *>(userData);
    if (!listener->callback) return;
    const uint32_t parameter = event->mArgument.mParameter.mParameterID;
    const uint32_t valueBits = float_au_value_bits(value);
    const uint64_t nowTicks = float_au_monotonic_ticks();
    for (auto &suppressed : listener->suppressedParameters) {
        if (event->mEventType == kAudioUnitEvent_ParameterValueChange &&
            suppressed.active.load(std::memory_order_acquire) &&
            suppressed.parameter.load(std::memory_order_relaxed) == parameter) {
            const uint32_t expected = suppressed.valueBits.load(std::memory_order_relaxed);
            const uint64_t expiresAtTicks = suppressed.expiresAtTicks.load(std::memory_order_relaxed);
            // Repeated bare notifications with the last host value are still
            // echoes, even after the short gesture-matching window. A later
            // explicit gesture may use that value, and a different value
            // invalidates this marker. The worker can still reclaim old slots.
            if (expected == valueBits && (expiresAtTicks > nowTicks ||
                !float_au_gesture_slot(listener, parameter, false))) return;
            suppressed.active.store(false, std::memory_order_release);
            break;
        }
    }
    // Only an exact per-parameter host echo is suppressed. The restore window
    // is global in time, but edits to other parameters remain user-visible.
    uint32_t kind = 0;
    const bool hadSlot = float_au_gesture_slot(listener, parameter, false) != nullptr;
    const bool synthetic = event->mEventType == kAudioUnitEvent_ParameterValueChange && !hadSlot;
    auto *slot = float_au_gesture_slot(listener, parameter, synthetic ||
                                       event->mEventType == kAudioUnitEvent_BeginParameterChangeGesture);
    uint64_t gesture = slot ? slot->gesture : 0;
    // A full fixed slot table must not turn a bare value change into gesture 0.
    // The synthetic triplet is synchronous, so it needs no persistent slot.
    if (synthetic && !slot) gesture = listener->nextGesture++;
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
    if (synthetic) {
        listener->callback(listener->context, 5, parameter, value, gesture);
    }
    listener->callback(listener->context, synthetic ? 6 : kind, parameter, value, gesture);
    if (synthetic) {
        listener->callback(listener->context, 7, parameter, value, gesture);
    }
    // A synthetic value change emitted its own End event above. Release that
    // slot too, or the next bare value change will reuse an already-ended ID.
    if ((kind == 3 || synthetic) && slot) slot->active = false;
}

struct FloatAuGestureProbe {
    struct Event {
        uint32_t kind;
        uint32_t parameter;
        double value;
        uint64_t gesture;
    };
    std::array<Event, 48> events;
    size_t count {0};
};

static void float_au_gesture_probe_callback(void *context, uint32_t kind,
                                           uint32_t parameter, double value,
                                           uint64_t gesture) {
    auto *probe = static_cast<FloatAuGestureProbe *>(context);
    if (probe->count < probe->events.size()) {
        probe->events[probe->count++] = {kind, parameter, value, gesture};
    }
}

// Test-only boundary probe for the production listener's synthetic gesture path.
extern "C" int float_au_test_synthetic_gesture_sequence() {
    FloatAuGestureProbe probe {};
    FloatAuEditorListener listener {};
    listener.context = &probe;
    listener.callback = float_au_gesture_probe_callback;
    listener.suppressed.store(false, std::memory_order_relaxed);
    listener.nextGesture = 1;

    AudioUnitEvent event {};
    event.mEventType = kAudioUnitEvent_ParameterValueChange;
    event.mArgument.mParameter.mAudioUnit = reinterpret_cast<AudioUnit>(uintptr_t(1));
    event.mArgument.mParameter.mParameterID = 77;
    for (AudioUnitParameterValue value : {0.25f, 0.75f}) {
        float_au_editor_listener(&listener, nullptr, &event, 0, value);
    }

    if (probe.count != 6) return 0;
    for (size_t gestureIndex = 0; gestureIndex < 2; ++gestureIndex) {
        const size_t offset = gestureIndex * 3;
        const auto &begin = probe.events[offset];
        const auto &perform = probe.events[offset + 1];
        const auto &end = probe.events[offset + 2];
        if (begin.kind != 5 || perform.kind != 6 || end.kind != 7 ||
            begin.parameter != 77 || perform.parameter != 77 || end.parameter != 77 ||
            begin.gesture == 0 || begin.gesture != perform.gesture ||
            begin.gesture != end.gesture) return 0;
    }
    if (probe.events[0].gesture == probe.events[3].gesture) return 0;

    event.mEventType = kAudioUnitEvent_BeginParameterChangeGesture;
    float_au_editor_listener(&listener, nullptr, &event, 0, 0.0f);
    event.mEventType = kAudioUnitEvent_ParameterValueChange;
    float_au_editor_listener(&listener, nullptr, &event, 0, 0.5f);
    event.mEventType = kAudioUnitEvent_EndParameterChangeGesture;
    float_au_editor_listener(&listener, nullptr, &event, 0, 0.5f);
    if (probe.count != 9 || probe.events[6].kind != 1 || probe.events[7].kind != 2 ||
        probe.events[8].kind != 3 || probe.events[6].gesture == 0 ||
        probe.events[6].gesture != probe.events[7].gesture ||
        probe.events[6].gesture != probe.events[8].gesture) return 0;

    FloatAuGestureProbe full_probe {};
    FloatAuEditorListener full_listener {};
    full_listener.context = &full_probe;
    full_listener.callback = float_au_gesture_probe_callback;
    full_listener.suppressed.store(false, std::memory_order_relaxed);
    full_listener.nextGesture = 1;
    event.mEventType = kAudioUnitEvent_BeginParameterChangeGesture;
    for (uint32_t parameter = 1; parameter <= full_listener.gestures.size(); ++parameter) {
        event.mArgument.mParameter.mParameterID = parameter;
        float_au_editor_listener(&full_listener, nullptr, &event, 0, 0.0f);
    }
    event.mEventType = kAudioUnitEvent_ParameterValueChange;
    event.mArgument.mParameter.mParameterID = 77;
    float_au_editor_listener(&full_listener, nullptr, &event, 0, 0.5f);
    if (full_probe.count != 35) return 0;
    const auto &begin = full_probe.events[32];
    const auto &perform = full_probe.events[33];
    const auto &end = full_probe.events[34];
    if (!(begin.kind == 5 && perform.kind == 6 && end.kind == 7 &&
                   begin.parameter == 77 && perform.parameter == 77 && end.parameter == 77 &&
                   begin.gesture != 0 && begin.gesture == perform.gesture &&
                   begin.gesture == end.gesture)) return 0;

    FloatAuGestureProbe suppressed_probe {};
    FloatAuEditorListener suppressed_listener {};
    suppressed_listener.context = &suppressed_probe;
    suppressed_listener.callback = float_au_gesture_probe_callback;
    suppressed_listener.suppressed.store(true, std::memory_order_relaxed);
    suppressed_listener.nextGesture = 1;
    auto &echo = suppressed_listener.suppressedParameters[0];
    echo.parameter.store(88, std::memory_order_relaxed);
    echo.valueBits.store(float_au_value_bits(0.25f), std::memory_order_relaxed);
    echo.expiresAtTicks.store(float_au_monotonic_ticks() + float_au_echo_window_ticks(),
                           std::memory_order_relaxed);
    echo.active.store(true, std::memory_order_relaxed);
    event.mArgument.mParameter.mParameterID = 88;
    event.mEventType = kAudioUnitEvent_BeginParameterChangeGesture;
    float_au_editor_listener(&suppressed_listener, nullptr, &event, 0, 0.0f);
    event.mEventType = kAudioUnitEvent_ParameterValueChange;
    float_au_editor_listener(&suppressed_listener, nullptr, &event, 0, 0.25f);
    if (!echo.active.load(std::memory_order_relaxed) || suppressed_probe.count != 1) return 0;
    float_au_editor_listener(&suppressed_listener, nullptr, &event, 0, 0.5f);
    event.mArgument.mParameter.mParameterID = 89;
    float_au_editor_listener(&suppressed_listener, nullptr, &event, 0, 0.4f);
    event.mArgument.mParameter.mParameterID = 88;
    event.mEventType = kAudioUnitEvent_EndParameterChangeGesture;
    float_au_editor_listener(&suppressed_listener, nullptr, &event, 0, 0.5f);
    if (suppressed_probe.count != 6 || suppressed_probe.events[0].kind != 1 ||
        suppressed_probe.events[1].kind != 2 || suppressed_probe.events[2].kind != 5 ||
        suppressed_probe.events[2].parameter != 89 || suppressed_probe.events[3].kind != 6 ||
        suppressed_probe.events[4].kind != 7 || suppressed_probe.events[5].kind != 3) return 0;

    // Repeated late bare echoes are not edits, but a real gesture can still
    // return to the same value once the short suppression interval has passed.
    FloatAuGestureProbe expired_probe {};
    FloatAuEditorListener expired_listener {};
    expired_listener.context = &expired_probe;
    expired_listener.callback = float_au_gesture_probe_callback;
    expired_listener.nextGesture = 1;
    auto &expired_echo = expired_listener.suppressedParameters[0];
    expired_echo.parameter.store(88, std::memory_order_relaxed);
    expired_echo.valueBits.store(float_au_value_bits(0.25f), std::memory_order_relaxed);
    expired_echo.expiresAtTicks.store(1, std::memory_order_relaxed);
    expired_echo.active.store(true, std::memory_order_relaxed);
    event.mEventType = kAudioUnitEvent_ParameterValueChange;
    float_au_editor_listener(&expired_listener, nullptr, &event, 0, 0.25f);
    float_au_editor_listener(&expired_listener, nullptr, &event, 0, 0.25f);
    if (expired_probe.count != 0) return 0;
    event.mEventType = kAudioUnitEvent_BeginParameterChangeGesture;
    float_au_editor_listener(&expired_listener, nullptr, &event, 0, 0.0f);
    event.mEventType = kAudioUnitEvent_ParameterValueChange;
    float_au_editor_listener(&expired_listener, nullptr, &event, 0, 0.25f);
    event.mEventType = kAudioUnitEvent_EndParameterChangeGesture;
    float_au_editor_listener(&expired_listener, nullptr, &event, 0, 0.25f);
    if (expired_probe.count != 3 || expired_probe.events[0].kind != 1 ||
        expired_probe.events[1].kind != 2 || expired_probe.events[2].kind != 3) return 0;

    FloatAuGestureProbe reuse_probe {};
    FloatAuEditorListener full_echo_listener {};
    full_echo_listener.context = &reuse_probe;
    full_echo_listener.callback = float_au_gesture_probe_callback;
    const auto live_expiry = float_au_monotonic_ticks() + float_au_echo_window_ticks();
    for (uint32_t index = 0; index < full_echo_listener.suppressedParameters.size(); ++index) {
        auto &slot = full_echo_listener.suppressedParameters[index];
        slot.parameter.store(index, std::memory_order_relaxed);
        slot.expiresAtTicks.store(live_expiry, std::memory_order_relaxed);
        slot.active.store(true, std::memory_order_relaxed);
    }
    // Slot one is expired; a new mark should reclaim it rather than evicting a
    // still-live matcher merely because round-robin points at slot zero.
    full_echo_listener.suppressedParameters[1].expiresAtTicks.store(1,
                                                                    std::memory_order_relaxed);
    float_au_mark_suppressed_parameter(&full_echo_listener, 99, 0.6f);
    const bool bounded_replacement =
        full_echo_listener.suppressedParameters[0].active.load(std::memory_order_relaxed) &&
        full_echo_listener.suppressedParameters[0].parameter.load(std::memory_order_relaxed) == 0 &&
        full_echo_listener.suppressedParameters[1].active.load(std::memory_order_relaxed) &&
        full_echo_listener.suppressedParameters[1].parameter.load(std::memory_order_relaxed) == 99 &&
        full_echo_listener.suppressedParameters[1].expiresAtTicks.load(std::memory_order_relaxed) >
            float_au_monotonic_ticks();
    return bounded_replacement && suppressed_probe.count == 6 &&
                   suppressed_probe.events[0].kind == 1 && suppressed_probe.events[1].kind == 2 &&
                   suppressed_probe.events[2].kind == 5 &&
                   suppressed_probe.events[2].parameter == 89 &&
                   suppressed_probe.events[3].kind == 6 &&
                   suppressed_probe.events[4].kind == 7 &&
                   suppressed_probe.events[5].kind == 3
               ? 1
               : 0;
}

extern "C" void *float_au_editor_listener_install(AudioUnit unit, void *context,
                                                     FloatAuEditorEventCallback callback) {
    UInt32 size = 0;
    auto status = AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_ParameterList,
                                           kAudioUnitScope_Global, 0, &size, nullptr);
    if (status != noErr || size % sizeof(AudioUnitParameterID) != 0) {
        NSLog(@"float-plugin-host: AU editor parameter-list query failed: status=%d bytes=%u",
              status, size);
        return nullptr;
    }
    if (size == 0) return nullptr;
    std::vector<AudioUnitParameterID> ids(size / sizeof(AudioUnitParameterID));
    status = AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global,
                                  0, ids.data(), &size);
    if (status != noErr || size % sizeof(AudioUnitParameterID) != 0 ||
        size / sizeof(AudioUnitParameterID) > ids.size()) {
        NSLog(@"float-plugin-host: AU editor parameter-list read failed: status=%d bytes=%u",
              status, size);
        return nullptr;
    }
    ids.resize(size / sizeof(AudioUnitParameterID));
    std::sort(ids.begin(), ids.end());
    ids.erase(std::unique(ids.begin(), ids.end()), ids.end());

    auto *userData = new FloatAuEditorListener;
    userData->context = context;
    userData->callback = callback;
    userData->suppressed.store(false, std::memory_order_relaxed);
    userData->nextGesture = 1;
    AUEventListenerRef listener = nullptr;
    status = AUEventListenerCreate(float_au_editor_listener, userData, CFRunLoopGetMain(),
                                   kCFRunLoopDefaultMode, 0.0f, 0.0f, &listener);
    if (status != noErr || !listener) {
        NSLog(@"float-plugin-host: AU editor listener creation failed: status=%d", status);
        delete userData;
        return nullptr;
    }
    // AnyParameter is a sending wildcard. Register exact IDs for all events:
    // even a wildcard gesture that registers can report the wildcard as its ID.
    constexpr std::array<AudioUnitEventType, 3> types {
        kAudioUnitEvent_BeginParameterChangeGesture,
        kAudioUnitEvent_EndParameterChangeGesture,
        kAudioUnitEvent_ParameterValueChange,
    };
    std::map<OSStatus, size_t> failures;
    std::map<OSStatus, size_t> rollbackFailures;
    size_t registered = 0;
    for (auto id : ids) {
        AudioUnitEvent event {};
        event.mArgument.mParameter = {unit, id, kAudioUnitScope_Global, 0};
        size_t added = 0;
        for (auto type : types) {
            event.mEventType = type;
            status = AUEventListenerAddEventType(listener, nullptr, &event);
            if (status != noErr) break;
            ++added;
        }
        if (added == types.size()) {
            ++registered;
        } else {
            ++failures[status];
            // No value subscription was made. Do not leave an unmatched Begin
            // in the listener for this ID; keep other IDs unaffected.
            while (added != 0) {
                event.mEventType = types[--added];
                const auto removed = AUEventListenerRemoveEventType(listener, nullptr, &event);
                if (removed != noErr) ++rollbackFailures[removed];
            }
        }
    }
    for (const auto &failure : failures) {
        NSLog(@"float-plugin-host: AU editor parameter registration failed: count=%zu status=%d",
              failure.second, failure.first);
    }
    for (const auto &failure : rollbackFailures) {
        NSLog(@"float-plugin-host: AU editor registration rollback failed: count=%zu status=%d",
              failure.second, failure.first);
    }
    if (registered == 0) {
        AUListenerDispose(listener);
        delete userData;
        return nullptr;
    }
    return new std::pair<AUEventListenerRef, FloatAuEditorListener *>(listener, userData);
}

extern "C" void float_au_editor_listener_mark_suppressed(void *raw, uint32_t parameter,
                                                           float value) {
    if (!raw) return;
    auto *pair = static_cast<std::pair<AUEventListenerRef, FloatAuEditorListener *> *>(raw);
    float_au_mark_suppressed_parameter(pair->second, parameter, value);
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


// SDK-owned layout, queried by the Rust ABI contract regression.
extern "C" size_t float_au_host_callback_offset(uint32_t field) {
    switch (field) {
        case 0: return offsetof(HostCallbackInfo, hostUserData);
        case 1: return offsetof(HostCallbackInfo, beatAndTempoProc);
        case 2: return offsetof(HostCallbackInfo, musicalTimeLocationProc);
        case 3: return offsetof(HostCallbackInfo, transportStateProc);
        case 4: return offsetof(HostCallbackInfo, transportStateProc2);
        default: return sizeof(HostCallbackInfo);
    }
}


// Exercise every callback using the actual SDK types, independent of Rust's declarations.
extern "C" int float_au_test_host_callback_values(const HostCallbackInfo *info) {
    if (!info || !info->hostUserData || !info->beatAndTempoProc ||
        !info->musicalTimeLocationProc || !info->transportStateProc || !info->transportStateProc2) return 0;
    Float64 beat = -1, tempo = -1, downbeat = -1;
    UInt32 delta = UINT32_MAX, denominator = 0;
    Float32 numerator = 0;
    if (info->beatAndTempoProc(info->hostUserData, &beat, &tempo) != noErr ||
        beat != 9.25 || tempo != 120.0) return 0;
    if (info->musicalTimeLocationProc(info->hostUserData, &delta, &numerator, &denominator, &downbeat) != noErr ||
        delta != 18000 || numerator != 3.0 || denominator != 8 || downbeat != 8.0) return 0;
    Boolean playing = 0, recording = 0, changed = 0, cycling = 0;
    Float64 sample = -1, start = -1, end = -1;
    if (info->transportStateProc(info->hostUserData, &playing, &changed, &sample, &cycling, &start, &end) != noErr ||
        playing != 1 || changed != 1 || sample != 12345.0 || cycling != 1 || start != 2.0 || end != 6.0) return 0;
    if (info->transportStateProc2(info->hostUserData, &playing, &recording, &changed, &sample, &cycling, &start, &end) != noErr ||
        playing != 1 || recording != 1 || changed != 0 || sample != 12345.0 || cycling != 1 || start != 2.0 || end != 6.0) return 0;
    // All requested outputs are optional in the SDK.
    if (info->transportStateProc(info->hostUserData, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr) != noErr ||
        info->transportStateProc2(info->hostUserData, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr) != noErr) return 0;
    return 1;
}
