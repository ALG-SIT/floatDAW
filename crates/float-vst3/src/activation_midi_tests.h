#include <memory>

// Single-component test instrument. Like Vital, it reports success
// with a placeholder ID before activation. Only the processor sees the queues.
namespace {
class ActivationMidiInstrument final : public IComponent, public IAudioProcessor,
                                       public IEditController, public IMidiMapping {
    bool active = false;
public:
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IAudioProcessor::iid))
            *obj = static_cast<IAudioProcessor*>(this);
        else if (FUnknownPrivate::iidEqual(iid, IEditController::iid))
            *obj = static_cast<IEditController*>(this);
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
    tresult PLUGIN_API setActive(TBool state) override { active = state; return kResultOk; }
    int32 PLUGIN_API getBusCount(MediaType type, BusDirection dir) override {
        return type == kEvent && dir == kInput ? 1 : 0;
    }
    tresult PLUGIN_API getMidiControllerAssignment(int32 bus, int16 ch, CtrlNumber cc,
                                                   ParamID& id) override {
        if (bus != 0 || (cc != 1 && cc != 11 && cc != kAfterTouch && cc != kPitchBend))
            return kResultFalse;
        id = active ? 1000 * (ch + 1) + cc : 0;
        return kResultTrue;
    }
    tresult PLUGIN_API process(ProcessData& data) override {
        auto* changes = data.inputParameterChanges;
        if (!changes || changes->getParameterCount() != 4) return kResultFalse;
        const ParamID ids[] = {1001, 3011, 1128, 1129};
        const int32 offsets[] = {0, 7, 13, 63};
        for (int32 i = 0; i < 4; ++i) {
            auto* queue = changes->getParameterData(i);
            int32 offset = -1;
            ParamValue value = 0;
            if (!queue || queue->getParameterId() != ids[i] || queue->getPointCount() != 1 ||
                queue->getPoint(0, offset, value) != kResultOk || offset != offsets[i] || value != 1.0)
                return kResultFalse;
        }
        return kResultOk;
    }
    tresult PLUGIN_API getControllerClassId(TUID) override { return kNotImplemented; }
    tresult PLUGIN_API setIoMode(IoMode) override { return kNotImplemented; }
    tresult PLUGIN_API getBusInfo(MediaType, BusDirection, int32, BusInfo&) override { return kNotImplemented; }
    tresult PLUGIN_API getRoutingInfo(RoutingInfo&, RoutingInfo&) override { return kNotImplemented; }
    tresult PLUGIN_API activateBus(MediaType, BusDirection, int32, TBool) override { return kResultOk; }
    tresult PLUGIN_API setState(IBStream*) override { return kNotImplemented; }
    tresult PLUGIN_API getState(IBStream*) override { return kNotImplemented; }
    tresult PLUGIN_API setBusArrangements(SpeakerArrangement*, int32, SpeakerArrangement*, int32) override { return kResultOk; }
    tresult PLUGIN_API getBusArrangement(BusDirection, int32, SpeakerArrangement&) override { return kNotImplemented; }
    tresult PLUGIN_API canProcessSampleSize(int32) override { return kResultOk; }
    uint32 PLUGIN_API getLatencySamples() override { return 0; }
    tresult PLUGIN_API setupProcessing(ProcessSetup&) override { return kResultOk; }
    tresult PLUGIN_API setProcessing(TBool) override { return kResultOk; }
    uint32 PLUGIN_API getTailSamples() override { return 0; }
    tresult PLUGIN_API setComponentState(IBStream*) override { return kNotImplemented; }
    int32 PLUGIN_API getParameterCount() override { return 0; }
    tresult PLUGIN_API getParameterInfo(int32, ParameterInfo&) override { return kNotImplemented; }
    tresult PLUGIN_API getParamStringByValue(ParamID, ParamValue, String128) override { return kNotImplemented; }
    tresult PLUGIN_API getParamValueByString(ParamID, TChar*, ParamValue&) override { return kNotImplemented; }
    ParamValue PLUGIN_API normalizedParamToPlain(ParamID, ParamValue) override { return 0; }
    ParamValue PLUGIN_API plainParamToNormalized(ParamID, ParamValue) override { return 0; }
    ParamValue PLUGIN_API getParamNormalized(ParamID) override { return 0; }
    tresult PLUGIN_API setParamNormalized(ParamID, ParamValue) override { return kNotImplemented; }
    tresult PLUGIN_API setComponentHandler(IComponentHandler*) override { return kResultOk; }
    IPlugView* PLUGIN_API createView(FIDString) override { return nullptr; }
};
} // namespace

extern "C" int32_t float_vst3_test_activation_midi_mapping() {
    for (auto mode : {kRealtime, kOffline}) {
        ActivationMidiInstrument instrument;
        auto handle = std::make_unique<FloatVst3Handle>();
        handle->component = &instrument;
        handle->process_mode = mode;
        std::string error;
        if (!initialize(*handle, 48000, 64, mode, error)) return 0;
        if (!float_vst3_add_midi_event(handle.get(), 0, 0xb0, 1, 127) ||
            !float_vst3_add_midi_event(handle.get(), 7, 0xb2, 11, 127) ||
            !float_vst3_add_midi_event(handle.get(), 9, 0xb0, 74, 127) || // unmapped
            !float_vst3_add_midi_event(handle.get(), 13, 0xd0, 127, 0) ||
            !float_vst3_add_midi_event(handle.get(), 63, 0xe0, 127, 127) ||
            !float_vst3_process_buses(handle.get(), nullptr, 0, nullptr, 0, 64)) return 0;
    }
    return 1;
}
