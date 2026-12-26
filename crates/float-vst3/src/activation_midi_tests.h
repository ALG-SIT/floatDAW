#include <memory>

// The factory supplies a separate controller. Like Vital it returns success
// with a placeholder ID until the host connects it to the component.
namespace {
class ActivationMidiInstrument final : public IComponent, public IAudioProcessor,
                                       public IEditController, public IMidiMapping,
                                       public IConnectionPoint {
    bool connected = false;
public:
    bool advertise_program = true;
    bool queried_program = false;
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IAudioProcessor::iid))
            *obj = static_cast<IAudioProcessor*>(this);
        else if (FUnknownPrivate::iidEqual(iid, IConnectionPoint::iid))
            *obj = static_cast<IConnectionPoint*>(this);
        else if (FUnknownPrivate::iidEqual(iid, IMidiMapping::iid))
            *obj = static_cast<IMidiMapping*>(this);
        else {
            *obj = nullptr;
            return kNoInterface;
        }
        return kResultOk;
    }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
    tresult PLUGIN_API initialize(FUnknown*) override { return kResultOk; }
    tresult PLUGIN_API terminate() override { return kResultOk; }
    tresult PLUGIN_API setActive(TBool) override { return kResultOk; }
    tresult PLUGIN_API connect(IConnectionPoint*) override { connected = true; return kResultOk; }
    tresult PLUGIN_API disconnect(IConnectionPoint*) override { connected = false; return kResultOk; }
    tresult PLUGIN_API notify(IMessage*) override { return kResultOk; }
    int32 PLUGIN_API getBusCount(MediaType type, BusDirection dir) override {
        return type == kEvent && dir == kInput ? 1 : 0;
    }
    tresult PLUGIN_API getMidiControllerAssignment(int32 bus, int16 ch, CtrlNumber cc,
                                                   ParamID& id) override {
        if (bus != 0) return kResultFalse;
        if (!connected) {
            id = 0;
            return kResultTrue;
        }
        if (cc == kCtrlProgramChange) {
            queried_program = true;
            // Valid ID zero, adjacent channel's CC0, missing ID, failed lookup.
            id = ch == 1 ? 3000 : ch == 2 ? 9999 : 0;
            return ch < 3 ? kResultTrue : kResultFalse;
        }
        id = 1000 * (ch + 1) + cc;
        if (cc != 0 && cc != 1 && cc != 11 && cc != kAfterTouch && cc != kPitchBend)
            return kResultFalse; // A written output does not imply success.
        return kResultTrue;
    }
    tresult PLUGIN_API process(ProcessData& data) override {
        auto* changes = data.inputParameterChanges;
        if (!changes || changes->getParameterCount() != 5) return kResultFalse;
        const ParamID ids[] = {1001, 3011, 0, 1128, 1129};
        const int32 offsets[] = {0, 7, 10, 13, 63};
        for (int32 i = 0; i < 5; ++i) {
            auto* queue = changes->getParameterData(i);
            int32 offset = -1;
            ParamValue value = 0;
            if (!queue || queue->getParameterId() != ids[i] || queue->getPointCount() != 1 ||
                queue->getPoint(0, offset, value) != kResultOk || offset != offsets[i] || value != 1.0)
                return kResultFalse;
        }
        return kResultOk;
    }
    tresult PLUGIN_API getControllerClassId(TUID cid) override {
        IEditController::iid.toTUID(cid);
        return kResultOk;
    }
    tresult PLUGIN_API setIoMode(IoMode) override { return kNotImplemented; }
    tresult PLUGIN_API getBusInfo(MediaType, BusDirection, int32, BusInfo&) override { return kNotImplemented; }
    tresult PLUGIN_API getRoutingInfo(RoutingInfo&, RoutingInfo&) override { return kNotImplemented; }
    tresult PLUGIN_API activateBus(MediaType, BusDirection, int32, TBool) override { return kResultOk; }
    IComponentHandler* restore_sink = nullptr;
    IComponentHandler* unrelated_sink = nullptr;
    tresult PLUGIN_API setState(IBStream*) override {
        if (!restore_sink || !unrelated_sink) return kNotImplemented;
        restore_sink->performEdit(10, 0.0); // Bare echo, not a user gesture.
        restore_sink->performEdit(11, 0.5); // Already inside a gesture.
        unrelated_sink->performEdit(10, 0.0);
        return kResultOk;
    }
    tresult PLUGIN_API getState(IBStream*) override { return kNotImplemented; }
    tresult PLUGIN_API setBusArrangements(SpeakerArrangement*, int32, SpeakerArrangement*, int32) override { return kResultOk; }
    tresult PLUGIN_API getBusArrangement(BusDirection, int32, SpeakerArrangement&) override { return kNotImplemented; }
    tresult PLUGIN_API canProcessSampleSize(int32) override { return kResultOk; }
    uint32 PLUGIN_API getLatencySamples() override { return 0; }
    tresult PLUGIN_API setupProcessing(ProcessSetup&) override { return kResultOk; }
    tresult PLUGIN_API setProcessing(TBool) override { return kResultOk; }
    uint32 PLUGIN_API getTailSamples() override { return 0; }
    tresult PLUGIN_API setComponentState(IBStream*) override { return kNotImplemented; }
    int32 PLUGIN_API getParameterCount() override { return 2; }
    tresult PLUGIN_API getParameterInfo(int32 index, ParameterInfo& info) override {
        info.id = index == 0 ? 3000 : 0;
        info.flags = advertise_program && index == 1 ? ParameterInfo::kIsProgramChange : 0;
        return kResultOk;
    }
    tresult PLUGIN_API getParamStringByValue(ParamID, ParamValue, String128) override { return kNotImplemented; }
    tresult PLUGIN_API getParamValueByString(ParamID, TChar*, ParamValue&) override { return kNotImplemented; }
    ParamValue PLUGIN_API normalizedParamToPlain(ParamID, ParamValue) override { return 0; }
    ParamValue PLUGIN_API plainParamToNormalized(ParamID, ParamValue) override { return 0; }
    ParamValue PLUGIN_API getParamNormalized(ParamID) override { return 0; }
    tresult PLUGIN_API setParamNormalized(ParamID, ParamValue) override { return kNotImplemented; }
    tresult PLUGIN_API setComponentHandler(IComponentHandler*) override { return kResultOk; }
    IPlugView* PLUGIN_API createView(FIDString) override { return nullptr; }
};

class MidiControllerFactory final : public IPluginFactory {
public:
    ActivationMidiInstrument controller;
    tresult PLUGIN_API queryInterface(const TUID, void**) override { return kNoInterface; }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
    tresult PLUGIN_API getFactoryInfo(PFactoryInfo*) override { return kNotImplemented; }
    int32 PLUGIN_API countClasses() override { return 1; }
    tresult PLUGIN_API getClassInfo(int32, PClassInfo*) override { return kNotImplemented; }
    tresult PLUGIN_API createInstance(FIDString, FIDString iid, void** obj) override {
        if (!FUnknownPrivate::iidEqual(iid, IEditController::iid)) return kNoInterface;
        *obj = static_cast<IEditController*>(&controller);
        return kResultOk;
    }
};

bool component_restore_echo_filter_scope() {
    ActivationMidiInstrument instrument;
    FloatComponentHandler peer;
    FloatVst3GestureProbe restored {}, unrelated {};
    auto handle = std::make_unique<FloatVst3Handle>();
    handle->component = &instrument;
    instrument.restore_sink = &handle->handler;
    instrument.unrelated_sink = &peer;
    handle->handler.set_editor_event_sink(&restored, float_vst3_gesture_probe_callback);
    peer.set_editor_event_sink(&unrelated, float_vst3_gesture_probe_callback);
    handle->handler.suppress_parameter_echo(10, 0.8);
    handle->handler.beginEdit(11);
    const uint8_t state[] = {1};
    if (!float_vst3_set_component_state(handle.get(), state, sizeof(state))) return false;
    handle->handler.endEdit(11);
    if (restored.count != 3 || restored.events[1].kind != 2 || unrelated.count != 3) return false;
    handle->handler.performEdit(10, 0.8);
    return restored.count == 6 && restored.events[4].kind == 6;
}
} // namespace

extern "C" int32_t float_vst3_test_activation_midi_mapping() {
    // Without any program parameter, do not even query index kCountCtrlNumber.
    {
        ActivationMidiInstrument instrument;
        MidiControllerFactory factory;
        factory.controller.advertise_program = false;
        auto handle = std::make_unique<FloatVst3Handle>();
        handle->module.factory = &factory;
        handle->component = &instrument;
        std::string error;
        if (!initialize(*handle, 48000, 64, kRealtime, error) ||
            factory.controller.queried_program) return 0;
    }
    for (auto mode : {kRealtime, kOffline}) {
        ActivationMidiInstrument instrument;
        MidiControllerFactory factory;
        auto handle = std::make_unique<FloatVst3Handle>();
        handle->module.factory = &factory;
        handle->component = &instrument;
        handle->process_mode = mode;
        std::string error;
        if (!initialize(*handle, 48000, 64, mode, error)) return 0;
        if (!float_vst3_add_midi_event(handle.get(), 0, 0xb0, 1, 127) ||
            !float_vst3_add_midi_event(handle.get(), 7, 0xb2, 11, 127) ||
            !float_vst3_add_midi_event(handle.get(), 9, 0xb0, 74, 127) || // unmapped
            !float_vst3_add_midi_event(handle.get(), 10, 0xc0, 127, 0) ||
            !float_vst3_add_midi_event(handle.get(), 11, 0xc1, 127, 0) ||
            !float_vst3_add_midi_event(handle.get(), 12, 0xc2, 127, 0) ||
            !float_vst3_add_midi_event(handle.get(), 12, 0xc3, 127, 0) ||
            !float_vst3_add_midi_event(handle.get(), 13, 0xd0, 127, 0) ||
            !float_vst3_add_midi_event(handle.get(), 63, 0xe0, 127, 127) ||
            !float_vst3_process_buses(handle.get(), nullptr, 0, nullptr, 0, 64)) return 0;
    }
    return 1;
}
