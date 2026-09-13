#import <AppKit/AppKit.h>
#import <AudioToolbox/AudioToolbox.h>
#import <AudioToolbox/AudioUnitUtilities.h>
#import <objc/message.h>
#include <utility>

struct FloatAuCocoaView {
    id controller;
    NSView *view;
};

using FloatAuEditorEventCallback = void (*)(void *, uint32_t, uint32_t, double, uint64_t);
struct FloatAuEditorListener {
    void *context;
    FloatAuEditorEventCallback callback;
    uint64_t nextGesture;
    uint64_t activeGesture;
};

static void float_au_editor_listener(void *userData, void *, const AudioUnitEvent *event,
                                     UInt64, AudioUnitParameterValue value) {
    if (!userData || !event || !event->mArgument.mParameter.mAudioUnit) return;
    auto *listener = static_cast<FloatAuEditorListener *>(userData);
    if (!listener->callback) return;
    uint32_t kind = 0;
    uint64_t gesture = listener->activeGesture;
    switch (event->mEventType) {
        case kAudioUnitEvent_BeginParameterChangeGesture:
            kind = 1;
            listener->activeGesture = listener->nextGesture++;
            gesture = listener->activeGesture;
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
    if (kind == 3) listener->activeGesture = 0;
}

extern "C" void *float_au_editor_listener_install(AudioUnit unit, void *context,
                                                     FloatAuEditorEventCallback callback) {
    auto *userData = new FloatAuEditorListener {context, callback, 1, 0};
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
