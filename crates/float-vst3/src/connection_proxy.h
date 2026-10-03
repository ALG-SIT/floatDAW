#pragma once

#include "pluginterfaces/vst/ivstmessage.h"

#include <atomic>
#include <thread>

// SDK-compatible synchronous connection, bound to its creating UI thread.
// Unlike the SDK helper, the thread check precedes all mutable connection
// state reads, so off-thread notify cannot race main-thread disconnect.
class FloatVst3ConnectionProxy final : public Steinberg::Vst::IConnectionPoint {
public:
    explicit FloatVst3ConnectionProxy(Steinberg::Vst::IConnectionPoint* source)
        : ui_thread_(std::this_thread::get_id()), source_(source) {}

    Steinberg::tresult PLUGIN_API queryInterface(const Steinberg::TUID iid, void** obj) override {
        using namespace Steinberg;
        if (!obj) return kInvalidArgument;
        *obj = nullptr;
        if (!FUnknownPrivate::iidEqual(iid, Vst::IConnectionPoint::iid) &&
            !FUnknownPrivate::iidEqual(iid, FUnknown::iid)) return kNoInterface;
        *obj = static_cast<Vst::IConnectionPoint*>(this);
        addRef();
        return kResultOk;
    }
    Steinberg::uint32 PLUGIN_API addRef() override { return ++refs_; }
    Steinberg::uint32 PLUGIN_API release() override {
        const auto refs = --refs_;
        if (!refs) delete this;
        return refs;
    }

    Steinberg::tresult PLUGIN_API connect(Steinberg::Vst::IConnectionPoint* other) override {
        using namespace Steinberg;
        if (!on_ui_thread()) return kResultFalse;
        if (!other) return kInvalidArgument;
        if (!source_ || destination_ || disabled_) return kResultFalse;
        destination_ = other;
        // Publish the destination first: a vendor may notify during connect.
        const auto result = source_->connect(this);
        if (result != kResultTrue) {
            // Roll back even a vendor that retained us before returning false.
            deactivate();
            auto source = source_;
            source_ = nullptr;
            source->disconnect(this);
            destination_ = nullptr;
        }
        return result;
    }

    Steinberg::tresult PLUGIN_API disconnect(Steinberg::Vst::IConnectionPoint* other) override {
        using namespace Steinberg;
        if (!on_ui_thread()) return kResultFalse;
        if (!other || other != destination_) return kInvalidArgument;
        deactivate();
        // Clear the destination before entering vendor code (including any
        // reentrant notify). Keep the source alive through its disconnect call.
        destination_ = nullptr;
        auto source = source_;
        source_ = nullptr;
        return source ? source->disconnect(this) : kResultFalse;
    }

    Steinberg::tresult PLUGIN_API notify(Steinberg::Vst::IMessage* message) override {
        using namespace Steinberg;
        // RT rejection performs only an immutable thread-id comparison. It
        // does not access/addRef/release the message, allocate, lock, log, wait,
        // or call vendor code. No asynchronous IMessage lifetime is introduced.
        if (!on_ui_thread()) return kResultFalse;
        if (disabled_ || !destination_) return kResultFalse;
        if (!message) return kInvalidArgument;
        return destination_->notify(message);
    }

    // Main-thread only. Disable BOTH directions before either vendor is
    // disconnected, so a disconnect callback cannot send to the other side.
    void deactivate() { disabled_ = true; }
    void disconnect() {
        if (!on_ui_thread()) return;
        if (destination_) (void)disconnect(destination_);
    }

private:
    bool on_ui_thread() const { return std::this_thread::get_id() == ui_thread_; }

    std::atomic<Steinberg::uint32> refs_ {1};
    const std::thread::id ui_thread_;
    Steinberg::IPtr<Steinberg::Vst::IConnectionPoint> source_;
    Steinberg::IPtr<Steinberg::Vst::IConnectionPoint> destination_;
    bool disabled_ {false};
};
