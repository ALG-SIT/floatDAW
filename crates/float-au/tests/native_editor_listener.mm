#import <AudioToolbox/AudioToolbox.h>
#import <AudioToolbox/AudioUnitUtilities.h>
#import <CoreFoundation/CoreFoundation.h>
#include <cstdio>
#include <vector>

using Callback = void (*)(void *, uint32_t, uint32_t, double, uint64_t);
extern "C" void *float_au_editor_listener_install(AudioUnit, void *, Callback);
extern "C" void float_au_editor_listener_remove(void *);

struct Event {
    uint32_t kind;
    uint32_t id;
    double value;
    uint64_t gesture;
};

static void receive(void *context, uint32_t kind, uint32_t id, double value, uint64_t gesture) {
    static_cast<std::vector<Event> *>(context)->push_back({kind, id, value, gesture});
}

static void pump() {
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.06, false);
}

#define REQUIRE(expr) do { \
    if (!(expr)) { std::fprintf(stderr, "line %d: %s\n", __LINE__, #expr); return 1; } \
} while (false)

static bool rejectCutoffValue = false;
static OSStatus addEvent(AUEventListenerRef listener, void *object, const AudioUnitEvent *event) {
    if (rejectCutoffValue && event->mEventType == kAudioUnitEvent_ParameterValueChange &&
        event->mArgument.mParameter.mParameterID == 0) return -50;
    return AUEventListenerAddEventType(listener, object, event);
}

int main(int argc, char **) {
    rejectCutoffValue = argc > 1;
    const AudioComponentDescription description {kAudioUnitType_Effect, 'lpas',
                                                kAudioUnitManufacturer_Apple, 0, 0};
    auto component = AudioComponentFindNext(nullptr, &description);
    REQUIRE(component);
    AudioUnit unit = nullptr;
    REQUIRE(AudioComponentInstanceNew(component, &unit) == noErr);
    std::vector<Event> received;
    auto *listener = float_au_editor_listener_install(unit, &received, receive);
    REQUIRE(listener);
    pump();
    received.clear();

    constexpr AudioUnitParameterID cutoff = 0;
    constexpr AudioUnitParameterID resonance = 1;
    auto notify = [&](AudioUnitParameterID id, AudioUnitEventType type) {
        AudioUnitEvent event {};
        event.mEventType = type;
        event.mArgument.mParameter = {unit, id, kAudioUnitScope_Global, 0};
        return AUEventListenerNotify(nullptr, nullptr, &event);
    };
    REQUIRE(notify(cutoff, kAudioUnitEvent_BeginParameterChangeGesture) == noErr);
    pump();
    for (float value : {1000.f, 2000.f}) {
        REQUIRE(AudioUnitSetParameter(unit, cutoff, kAudioUnitScope_Global, 0, value, 0) == noErr);
        REQUIRE(notify(cutoff, kAudioUnitEvent_ParameterValueChange) == noErr);
        pump();
    }
    REQUIRE(notify(cutoff, kAudioUnitEvent_EndParameterChangeGesture) == noErr);
    pump();
    if (rejectCutoffValue) {
        REQUIRE(received.empty());
    } else {
        REQUIRE(received.size() == 4);
        REQUIRE(received[0].kind == 1 && received[1].kind == 2 && received[2].kind == 2 && received[3].kind == 3);
        REQUIRE(received[1].value == 1000 && received[2].value == 2000);
        REQUIRE(received[0].gesture != 0);
        for (const auto &e : received) REQUIRE(e.id == cutoff && e.gesture == received[0].gesture);
    }

    const uint64_t first = received.empty() ? 0 : received[0].gesture;
    received.clear();
    REQUIRE(AudioUnitSetParameter(unit, resonance, kAudioUnitScope_Global, 0, 6, 0) == noErr);
    REQUIRE(notify(resonance, kAudioUnitEvent_ParameterValueChange) == noErr);
    pump();
    REQUIRE(received.size() == 3);
    REQUIRE(received[0].kind == 5 && received[1].kind == 6 && received[2].kind == 7);
    REQUIRE(received[1].value == 6 && received[0].gesture != 0 && received[0].gesture != first);
    for (const auto &e : received) REQUIRE(e.id == resonance && e.gesture == received[0].gesture);

    float_au_editor_listener_remove(listener);
    received.clear();
    REQUIRE(notify(cutoff, kAudioUnitEvent_BeginParameterChangeGesture) == noErr);
    REQUIRE(notify(cutoff, kAudioUnitEvent_ParameterValueChange) == noErr);
    REQUIRE(notify(cutoff, kAudioUnitEvent_EndParameterChangeGesture) == noErr);
    pump();
    REQUIRE(received.empty());
    REQUIRE(AudioComponentInstanceDispose(unit) == noErr);
    return 0;
}

// Exercise the production source; intercept only one OS call in this test
// executable. Every other registration and all notifications use Core Audio.
#define AUEventListenerAddEventType addEvent
#include "../src/cocoa_view.mm"
#undef AUEventListenerAddEventType
