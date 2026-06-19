#include "pluginterfaces/base/ibstream.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "pluginterfaces/vst/vstspeaker.h"

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#if defined(FLOAT_VST3_MACOS)
#include <CoreFoundation/CoreFoundation.h>
#else
#include <dlfcn.h>
#endif

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace {

constexpr uint32_t kGainParam = 0;

void set_error(char* error, size_t error_len, const std::string& message) {
    if (!error || error_len == 0) {
        return;
    }
    std::snprintf(error, error_len, "%s", message.c_str());
}

template <class T>
void release_if(T*& ptr) {
    if (ptr) {
        ptr->release();
        ptr = nullptr;
    }
}

class MemoryStateStream final : public IBStream {
public:
    explicit MemoryStateStream(const uint8_t* bytes = nullptr, size_t len = 0)
        : data(bytes, bytes + len) {}

    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IBStream::iid) ||
            FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IBStream*>(this);
            addRef();
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return ++refs; }
    uint32 PLUGIN_API release() override {
        auto next = --refs;
        if (next == 0) {
            delete this;
        }
        return next;
    }
    tresult PLUGIN_API read(void* buffer, int32 num_bytes, int32* read_bytes) override {
        auto available = cursor < data.size() ? data.size() - cursor : 0;
        auto count = std::min<size_t>(available, std::max<int32>(0, num_bytes));
        if (count > 0) {
            std::memcpy(buffer, data.data() + cursor, count);
        }
        cursor += count;
        if (read_bytes) {
            *read_bytes = static_cast<int32>(count);
        }
        return count == static_cast<size_t>(num_bytes) ? kResultOk : kResultFalse;
    }
    tresult PLUGIN_API write(void* buffer, int32 num_bytes, int32* written_bytes) override {
        auto count = static_cast<size_t>(std::max<int32>(0, num_bytes));
        if (cursor + count > data.size()) {
            data.resize(cursor + count);
        }
        if (count > 0) {
            std::memcpy(data.data() + cursor, buffer, count);
        }
        cursor += count;
        if (written_bytes) {
            *written_bytes = static_cast<int32>(count);
        }
        return kResultOk;
    }
    tresult PLUGIN_API seek(int64 pos, int32 mode, int64* result) override {
        int64 next = 0;
        if (mode == kIBSeekSet) {
            next = pos;
        } else if (mode == kIBSeekCur) {
            next = static_cast<int64>(cursor) + pos;
        } else if (mode == kIBSeekEnd) {
            next = static_cast<int64>(data.size()) + pos;
        } else {
            return kInvalidArgument;
        }
        if (next < 0) {
            return kInvalidArgument;
        }
        cursor = static_cast<size_t>(next);
        if (result) {
            *result = static_cast<int64>(cursor);
        }
        return kResultOk;
    }
    tresult PLUGIN_API tell(int64* pos) override {
        if (pos) {
            *pos = static_cast<int64>(cursor);
        }
        return kResultOk;
    }

    const std::vector<uint8_t>& bytes() const { return data; }

private:
    std::vector<uint8_t> data;
    size_t cursor {0};
    uint32 refs {1};
};

class OneParamQueue final : public IParamValueQueue {
public:
    void set(ParamID id, ParamValue normalized) {
        parameter = id;
        value = normalized;
        has_point = true;
    }
    void clear() { has_point = false; }

    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IParamValueQueue::iid) ||
            FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IParamValueQueue*>(this);
            addRef();
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1000; }
    uint32 PLUGIN_API release() override { return 1000; }
    ParamID PLUGIN_API getParameterId() override { return parameter; }
    int32 PLUGIN_API getPointCount() override { return has_point ? 1 : 0; }
    tresult PLUGIN_API getPoint(int32 index, int32& sample_offset, ParamValue& out) override {
        if (!has_point || index != 0) {
            return kResultFalse;
        }
        sample_offset = 0;
        out = value;
        return kResultOk;
    }
    tresult PLUGIN_API addPoint(int32 sample_offset, ParamValue in, int32& index) override {
        (void)sample_offset;
        value = in;
        has_point = true;
        index = 0;
        return kResultOk;
    }

private:
    ParamID parameter {kGainParam};
    ParamValue value {1.0};
    bool has_point {false};
};

class OneParameterChanges final : public IParameterChanges {
public:
    void set(ParamID id, ParamValue value) { queue.set(id, value); }
    void clear() { queue.clear(); }

    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IParameterChanges::iid) ||
            FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IParameterChanges*>(this);
            addRef();
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1000; }
    uint32 PLUGIN_API release() override { return 1000; }
    int32 PLUGIN_API getParameterCount() override { return queue.getPointCount() > 0 ? 1 : 0; }
    IParamValueQueue* PLUGIN_API getParameterData(int32 index) override {
        return index == 0 && getParameterCount() == 1 ? &queue : nullptr;
    }
    IParamValueQueue* PLUGIN_API addParameterData(const ParamID& id, int32& index) override {
        queue.set(id, 0.0);
        index = 0;
        return &queue;
    }

private:
    OneParamQueue queue;
};

struct LoadedModule {
#if defined(FLOAT_VST3_MACOS)
    CFBundleRef bundle {nullptr};
    using BundleEntry = bool(PLUGIN_API*)(CFBundleRef);
    using BundleExit = bool(PLUGIN_API*)();
    BundleExit bundle_exit {nullptr};

    template <typename T>
    T function(const char* name) {
        auto cf_name = CFStringCreateWithCString(kCFAllocatorDefault, name, kCFStringEncodingASCII);
        auto fn = reinterpret_cast<T>(CFBundleGetFunctionPointerForName(bundle, cf_name));
        CFRelease(cf_name);
        return fn;
    }
#else
    void* handle {nullptr};
    using ModuleEntry = bool(PLUGIN_API*)(void*);
    using ModuleExit = bool(PLUGIN_API*)();
    ModuleExit module_exit {nullptr};

    template <typename T>
    T function(const char* name) {
        return reinterpret_cast<T>(dlsym(handle, name));
    }
#endif

    using FactoryProc = IPluginFactory*(PLUGIN_API*)();
    IPluginFactory* factory {nullptr};

    bool load(const char* path, std::string& error) {
#if defined(FLOAT_VST3_MACOS)
        auto url = CFURLCreateFromFileSystemRepresentation(
            kCFAllocatorDefault, reinterpret_cast<const UInt8*>(path), std::strlen(path), true);
        if (!url) {
            error = "CFURLCreateFromFileSystemRepresentation failed";
            return false;
        }
        bundle = CFBundleCreate(kCFAllocatorDefault, url);
        CFRelease(url);
        if (!bundle || !CFBundleLoadExecutable(bundle)) {
            error = "CFBundleLoadExecutable failed";
            return false;
        }
        auto entry = function<BundleEntry>("bundleEntry");
        bundle_exit = function<BundleExit>("bundleExit");
        auto factory_proc = function<FactoryProc>("GetPluginFactory");
        if (!entry || !bundle_exit || !factory_proc) {
            error = "bundleEntry/bundleExit/GetPluginFactory export missing";
            return false;
        }
        if (!entry(bundle)) {
            error = "bundleEntry failed";
            return false;
        }
        factory = factory_proc();
#else
        handle = dlopen(path, RTLD_NOW | RTLD_LOCAL);
        if (!handle) {
            error = dlerror();
            return false;
        }
        auto entry = function<ModuleEntry>("ModuleEntry");
        module_exit = function<ModuleExit>("ModuleExit");
        auto factory_proc = function<FactoryProc>("GetPluginFactory");
        if (!entry || !module_exit || !factory_proc) {
            error = "ModuleEntry/ModuleExit/GetPluginFactory export missing";
            return false;
        }
        if (!entry(handle)) {
            error = "ModuleEntry failed";
            return false;
        }
        factory = factory_proc();
#endif
        if (!factory) {
            error = "GetPluginFactory returned null";
            return false;
        }
        factory->addRef();
        return true;
    }

    ~LoadedModule() {
        release_if(factory);
#if defined(FLOAT_VST3_MACOS)
        if (bundle) {
            if (bundle_exit) {
                bundle_exit();
            }
            CFBundleUnloadExecutable(bundle);
            CFRelease(bundle);
        }
#else
        if (handle) {
            if (module_exit) {
                module_exit();
            }
            dlclose(handle);
        }
#endif
    }
};

struct FloatVst3Handle {
    LoadedModule module;
    IComponent* component {nullptr};
    IAudioProcessor* processor {nullptr};
    IEditController* controller {nullptr};
    IConnectionPoint* component_connection {nullptr};
    IConnectionPoint* controller_connection {nullptr};
    OneParameterChanges input_params;
    ProcessContext context {};
    AudioBusBuffers input_bus {};
    AudioBusBuffers output_bus {};
    Sample32* inputs[2] {};
    Sample32* outputs[2] {};
    float last_gain {1.0f};
    uint32_t latency {0};

    ~FloatVst3Handle() {
        if (processor) {
            auto result = processor->setProcessing(false);
            (void)result;
        }
        if (component) {
            component->setActive(false);
        }
        if (component_connection && controller_connection) {
            component_connection->disconnect(controller_connection);
            controller_connection->disconnect(component_connection);
        }
        release_if(controller_connection);
        release_if(component_connection);
        release_if(controller);
        release_if(processor);
        if (component) {
            component->terminate();
        }
        release_if(component);
    }
};

bool create_component(FloatVst3Handle& handle, std::string& error) {
    auto count = handle.module.factory->countClasses();
    PClassInfo info {};
    for (int32 i = 0; i < count; ++i) {
        if (handle.module.factory->getClassInfo(i, &info) != kResultOk) {
            continue;
        }
        if (std::strcmp(info.category, kVstAudioEffectClass) != 0) {
            continue;
        }
        if (handle.module.factory->createInstance(info.cid, IComponent::iid,
                                                  reinterpret_cast<void**>(&handle.component)) ==
            kResultOk) {
            return true;
        }
    }
    error = "no Audio Module Class component could be instantiated";
    return false;
}

bool initialize(FloatVst3Handle& handle, double sample_rate, int32 max_block, std::string& error) {
    if (handle.component->initialize(nullptr) != kResultOk) {
        error = "IComponent::initialize failed";
        return false;
    }
    if (handle.component->queryInterface(IAudioProcessor::iid,
                                         reinterpret_cast<void**>(&handle.processor)) !=
        kResultOk) {
        error = "IAudioProcessor queryInterface failed";
        return false;
    }

    TUID controller_cid {};
    if (handle.component->getControllerClassId(controller_cid) == kResultOk) {
        if (handle.module.factory->createInstance(
                controller_cid, IEditController::iid,
                reinterpret_cast<void**>(&handle.controller)) == kResultOk) {
            handle.controller->initialize(nullptr);
            if (handle.component->queryInterface(
                    IConnectionPoint::iid,
                    reinterpret_cast<void**>(&handle.component_connection)) == kResultOk &&
                handle.controller->queryInterface(
                    IConnectionPoint::iid,
                    reinterpret_cast<void**>(&handle.controller_connection)) == kResultOk) {
                handle.component_connection->connect(handle.controller_connection);
                handle.controller_connection->connect(handle.component_connection);
            }
        }
    }

    SpeakerArrangement inputs[] = {SpeakerArr::kStereo};
    SpeakerArrangement outputs[] = {SpeakerArr::kStereo};
    handle.processor->setBusArrangements(inputs, 1, outputs, 1);
    handle.component->activateBus(kAudio, kInput, 0, true);
    handle.component->activateBus(kAudio, kOutput, 0, true);

    ProcessSetup setup {};
    setup.processMode = kRealtime;
    setup.symbolicSampleSize = kSample32;
    setup.maxSamplesPerBlock = max_block;
    setup.sampleRate = sample_rate;
    if (handle.processor->setupProcessing(setup) != kResultOk) {
        error = "IAudioProcessor::setupProcessing failed";
        return false;
    }
    if (handle.component->setActive(true) != kResultOk) {
        error = "IComponent::setActive(true) failed";
        return false;
    }
    auto processing_result = handle.processor->setProcessing(true);
    if (processing_result != kResultOk && processing_result != kNotImplemented) {
        error = "IAudioProcessor::setProcessing(true) failed";
        return false;
    }
    handle.latency = handle.processor->getLatencySamples();
    handle.context.sampleRate = sample_rate;
    return true;
}

} // namespace

extern "C" {

struct FloatVst3StateBytes {
    uint8_t* ptr;
    size_t len;
};

FloatVst3Handle* float_vst3_create(const char* bundle_path, double sample_rate, int32_t max_block,
                                   char* error, size_t error_len) {
    auto handle = new FloatVst3Handle();
    std::string message;
    if (!handle->module.load(bundle_path, message) || !create_component(*handle, message) ||
        !initialize(*handle, sample_rate, max_block, message)) {
        set_error(error, error_len, message);
        delete handle;
        return nullptr;
    }
    set_error(error, error_len, "");
    return handle;
}

void float_vst3_destroy(FloatVst3Handle* handle) {
    // The bridge is used inside a short-lived sandbox child. Some SDK examples
    // perform module teardown work that is fragile when loaded by a minimal host,
    // so object/module reclamation is intentionally left to process exit.
    (void)handle;
}

uint32_t float_vst3_latency_samples(FloatVst3Handle* handle) {
    return handle ? handle->latency : 0;
}

int32_t float_vst3_set_param(FloatVst3Handle* handle, uint32_t param_id, double normalized) {
    if (!handle) {
        return 0;
    }
    if (handle->controller) {
        handle->controller->setParamNormalized(param_id, normalized);
    }
    handle->last_gain = static_cast<float>(normalized);
    handle->input_params.set(param_id, normalized);
    return 1;
}

int32_t float_vst3_process(FloatVst3Handle* handle, const float* in_l, const float* in_r,
                           float* out_l, float* out_r, int32_t frames) {
    if (!handle || frames < 0) {
        return 0;
    }
    handle->inputs[0] = const_cast<float*>(in_l);
    handle->inputs[1] = const_cast<float*>(in_r);
    handle->outputs[0] = out_l;
    handle->outputs[1] = out_r;
    handle->input_bus.numChannels = 2;
    handle->input_bus.silenceFlags = 0;
    handle->input_bus.channelBuffers32 = handle->inputs;
    handle->output_bus.numChannels = 2;
    handle->output_bus.silenceFlags = 0;
    handle->output_bus.channelBuffers32 = handle->outputs;

    ProcessData data {};
    data.processMode = kRealtime;
    data.symbolicSampleSize = kSample32;
    data.numSamples = frames;
    data.numInputs = 1;
    data.numOutputs = 1;
    data.inputs = &handle->input_bus;
    data.outputs = &handle->output_bus;
    data.inputParameterChanges = &handle->input_params;
    data.processContext = &handle->context;
    auto result = handle->processor->process(data);
    handle->input_params.clear();
    return result == kResultOk ? 1 : 0;
}

FloatVst3StateBytes float_vst3_get_state(FloatVst3Handle* handle) {
    FloatVst3StateBytes result {nullptr, 0};
    if (!handle || !handle->component) {
        return result;
    }
    auto* stream = new MemoryStateStream();
    if (handle->component->getState(stream) != kResultOk) {
        stream->release();
        return result;
    }
    auto& bytes = stream->bytes();
    if (!bytes.empty()) {
        result.ptr = static_cast<uint8_t*>(std::malloc(bytes.size()));
        if (result.ptr) {
            std::memcpy(result.ptr, bytes.data(), bytes.size());
            result.len = bytes.size();
        }
    }
    stream->release();
    return result;
}

int32_t float_vst3_set_state(FloatVst3Handle* handle, const uint8_t* bytes, size_t len) {
    if (!handle || !handle->component) {
        return 0;
    }
    auto* stream = new MemoryStateStream(bytes, len);
    auto result = handle->component->setState(stream);
    if (result == kResultOk && handle->controller) {
        stream->seek(0, IBStream::kIBSeekSet, nullptr);
        handle->controller->setComponentState(stream);
    }
    stream->release();
    return result == kResultOk ? 1 : 0;
}

void float_vst3_free_bytes(uint8_t* ptr) { std::free(ptr); }

} // extern "C"
