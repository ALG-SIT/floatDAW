#include "connection_proxy.h"

#include <array>

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace {

// Test doubles keep ownership observable without allocating message storage.
class Message final : public IMessage {
public:
    tresult PLUGIN_API queryInterface(const TUID, void**) override { ++touches; return kNoInterface; }
    uint32 PLUGIN_API addRef() override { ++touches; return ++refs; }
    uint32 PLUGIN_API release() override { ++touches; return --refs; }
    FIDString PLUGIN_API getMessageID() override { ++touches; return "probe"; }
    void PLUGIN_API setMessageID(FIDString) override { ++touches; }
    IAttributeList* PLUGIN_API getAttributes() override { ++touches; return nullptr; }
    uint32 refs {1};
    int touches {0};
};

class Endpoint final : public IConnectionPoint {
public:
    tresult PLUGIN_API queryInterface(const TUID, void**) override { return kNoInterface; }
    uint32 PLUGIN_API addRef() override { return ++refs; }
    uint32 PLUGIN_API release() override { return --refs; }
    tresult PLUGIN_API connect(IConnectionPoint* other) override {
        if (peer) return kResultFalse;
        peer = other;
        peer->addRef();
        if (during_connect) connect_notify = peer->notify(during_connect);
        return connect_result;
    }
    tresult PLUGIN_API disconnect(IConnectionPoint* other) override {
        ++disconnects;
        disconnect_thread = std::this_thread::get_id();
        if (!peer || other != peer) return kInvalidArgument;
        if (during_disconnect && opposite && opposite->peer)
            disconnect_notify = opposite->peer->notify(during_disconnect);
        peer->release();
        peer = nullptr;
        return kResultTrue;
    }
    tresult PLUGIN_API notify(IMessage* message) override {
        last_thread = std::this_thread::get_id();
        if (calls < messages.size()) messages[calls] = message;
        ++calls;
        return notify_result;
    }
    uint32 refs {1};
    IConnectionPoint* peer {nullptr};
    Endpoint* opposite {nullptr};
    IMessage* during_connect {nullptr};
    IMessage* during_disconnect {nullptr};
    tresult connect_result {kResultTrue};
    tresult notify_result {kResultTrue};
    tresult connect_notify {kInternalError};
    tresult disconnect_notify {kInternalError};
    int disconnects {0};
    size_t calls {0};
    std::array<IMessage*, 4> messages {};
    std::thread::id last_thread;
    std::thread::id disconnect_thread;
};

bool synchronous_contract() {
    Endpoint component, controller;
    Message first, second;
    component.during_connect = &first;
    auto* proxy = new FloatVst3ConnectionProxy(&component);
    const auto connected = proxy->connect(&controller);
    const auto duplicate = proxy->connect(&controller);
    controller.notify_result = kNotImplemented;
    const auto forwarded = component.peer->notify(&second);
    const auto null_message = proxy->notify(nullptr);
    void* queried = nullptr;
    const auto queried_result = proxy->queryInterface(IConnectionPoint::iid, &queried);
    if (queried) static_cast<IConnectionPoint*>(queried)->release();
    const bool valid = connected == kResultTrue && duplicate == kResultFalse &&
        component.connect_notify == kResultTrue && forwarded == kNotImplemented &&
        null_message == kInvalidArgument && queried_result == kResultTrue &&
        queried == static_cast<IConnectionPoint*>(proxy) && controller.calls == 2 &&
        controller.messages[0] == &first && controller.messages[1] == &second &&
        controller.last_thread == std::this_thread::get_id() &&
        first.touches == 0 && second.touches == 0;
    proxy->disconnect();
    proxy->release();
    return valid && component.refs == 1 && controller.refs == 1 && !component.peer;
}

bool worker_rejection_contract() {
    // Reproduce the original direct connection: notify executes the recipient
    // on the sender's worker. Joining before inspection keeps the probe safe.
    Endpoint direct_component, direct_controller;
    Message direct_message;
    direct_component.connect(&direct_controller);
    std::thread direct_worker([&] { direct_component.peer->notify(&direct_message); });
    const auto wrong_thread = direct_worker.get_id();
    direct_worker.join();
    direct_component.disconnect(&direct_controller);
    if (direct_controller.calls != 1 || direct_controller.last_thread != wrong_thread ||
        wrong_thread == std::this_thread::get_id()) return false;

    Endpoint component, controller;
    Message message;
    auto* proxy = new FloatVst3ConnectionProxy(&component);
    if (proxy->connect(&controller) != kResultTrue) return false;
    std::atomic<bool> valid {true};
    std::atomic<bool> started {false};
    std::atomic<bool> disconnected {false};
    proxy->addRef(); // worker owns a live proxy through concurrent teardown
    std::thread worker([&] {
        if (proxy->connect(&controller) != kResultFalse ||
            proxy->disconnect(&controller) != kResultFalse) valid = false;
        for (int i = 0; i < 10000; ++i)
            if (proxy->notify(&message) != kResultFalse) valid = false;
        started.store(true, std::memory_order_release);
        while (!disconnected.load(std::memory_order_acquire))
            if (proxy->notify(&message) != kResultFalse) valid = false;
        if (proxy->notify(&message) != kResultFalse) valid = false;
        proxy->release();
    });
    while (!started.load(std::memory_order_acquire)) std::this_thread::yield();
    proxy->disconnect();
    disconnected.store(true, std::memory_order_release);
    worker.join();
    proxy->release();
    return valid.load() && controller.calls == 0 && message.touches == 0 &&
        message.refs == 1 && component.refs == 1 && controller.refs == 1;
}

bool teardown_contract() {
    Endpoint component, controller;
    Message message;
    component.opposite = &controller;
    controller.opposite = &component;
    component.during_disconnect = &message;
    controller.during_disconnect = &message;
    auto* to_controller = new FloatVst3ConnectionProxy(&component);
    auto* to_component = new FloatVst3ConnectionProxy(&controller);
    const bool connected = to_controller->connect(&controller) == kResultTrue &&
                           to_component->connect(&component) == kResultTrue;
    to_controller->deactivate();
    to_component->deactivate();
    const auto before_disconnect = to_controller->notify(&message);
    to_controller->disconnect();
    to_component->disconnect();
    const auto after_disconnect = to_controller->notify(&message);
    const auto reverse_after_disconnect = to_component->notify(&message);
    const auto reconnect = to_controller->connect(&controller);
    to_controller->disconnect(); // idempotent host teardown
    to_controller->release();
    to_component->release();
    return connected && before_disconnect == kResultFalse && after_disconnect == kResultFalse &&
        reverse_after_disconnect == kResultFalse &&
        reconnect == kResultFalse && component.disconnect_notify == kResultFalse &&
        component.calls == 0 && controller.calls == 0 && message.touches == 0 &&
        component.disconnects == 1 && controller.disconnects == 1 &&
        component.disconnect_thread == std::this_thread::get_id() &&
        controller.disconnect_thread == std::this_thread::get_id() &&
        component.refs == 1 && controller.refs == 1 && !component.peer && !controller.peer;
}

bool failed_connect_contract() {
    Endpoint component, controller;
    Message message;
    component.connect_result = kResultFalse;
    auto* proxy = new FloatVst3ConnectionProxy(&component);
    const auto result = proxy->connect(&controller);
    const auto notified = proxy->notify(&message);
    proxy->disconnect();
    proxy->release();
    return result == kResultFalse && notified == kResultFalse && !component.peer &&
        component.disconnects == 1 && component.refs == 1 && controller.refs == 1 &&
        controller.calls == 0 && message.touches == 0;
}

} // namespace

// Internal probe follows the bridge's existing SDK-gated C++ boundary tests.
extern "C" int32_t float_vst3_test_connection_proxy(int32_t scenario) {
    switch (scenario) {
        case 0: return synchronous_contract() ? 1 : 0;
        case 1: return worker_rejection_contract() ? 1 : 0;
        case 2: return teardown_contract() ? 1 : 0;
        case 3: return failed_connect_contract() ? 1 : 0;
        default: return 0;
    }
}
