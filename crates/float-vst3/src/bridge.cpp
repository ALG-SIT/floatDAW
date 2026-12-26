#include "pluginterfaces/base/ibstream.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/gui/iplugview.h"
#include "pluginterfaces/gui/iplugviewcontentscalesupport.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstmidicontrollers.h"
#include "pluginterfaces/vst/ivstevents.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "pluginterfaces/vst/ivsthostapplication.h"
#include "pluginterfaces/vst/vstspeaker.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"
#include "connection_proxy.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <array>
#include <limits>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#if defined(FLOAT_VST3_MACOS)
#include <CoreFoundation/CoreFoundation.h>
#elif defined(FLOAT_VST3_WINDOWS)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#else
#include <dlfcn.h>
#endif

using namespace Steinberg;
using namespace Steinberg::Vst;

static constexpr int32_t kMaxAudioBuses = 16;
using FloatVst3ResizeViewCallback = int32_t (*)(void*, int32_t, int32_t);
// AppKit view dimensions are UI points. Reject malformed/unbounded plug-in
// requests before they reach NSWindow allocation or signed arithmetic.
static constexpr int64_t kMaxNativeEditorDimension = 16384;

class FloatVst3EditorFrame final : public IPlugFrame {
public:
    FloatVst3EditorFrame(void* context, IPlugView* view,
                         FloatVst3ResizeViewCallback callback)
        : context_(context), view_(view), callback_(callback) {}

    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (!obj) return kInvalidArgument;
        if (FUnknownPrivate::iidEqual(iid, IPlugFrame_iid) ||
            FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IPlugFrame*>(this);
            addRef();
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return ++refs_; }
    uint32 PLUGIN_API release() override {
        const auto refs = --refs_;
        if (refs == 0) delete this;
        return refs;
    }
    tresult PLUGIN_API resizeView(IPlugView* view, ViewRect* new_size) override {
        if (!view || !new_size || view != view_) return kInvalidArgument;
        const auto width = static_cast<int64_t>(new_size->right) - new_size->left;
        const auto height = static_cast<int64_t>(new_size->bottom) - new_size->top;
        if (width <= 0 || height <= 0 || width > kMaxNativeEditorDimension ||
            height > kMaxNativeEditorDimension) {
            return kInvalidArgument;
        }
        const auto callback = callback_.load(std::memory_order_acquire);
        void* const context = context_.load(std::memory_order_acquire);
        if (!callback || !context) return kResultFalse;
        return callback(context, static_cast<int32_t>(width), static_cast<int32_t>(height)) != 0
                   ? kResultTrue
                   : kResultFalse;
    }

    void deactivate() {
        callback_.store(nullptr, std::memory_order_release);
        context_.store(nullptr, std::memory_order_release);
    }

private:
    std::atomic<uint32> refs_ {1};
    std::atomic<void*> context_;
    IPlugView* const view_;
    std::atomic<FloatVst3ResizeViewCallback> callback_;
};

struct FloatVst3BusInfo {
    int32_t index;
    char name[128];
    int32_t channels;
    int32_t role;
    int32_t is_main;
    int32_t is_sidechain;
    int32_t active;
    int32_t supports_mono;
    int32_t supports_stereo;
};

struct FloatVst3InputBus {
    int32_t channels;
    const float* left;
    const float* right;
};

struct FloatVst3OutputBus {
    int32_t channels;
    float* left;
    float* right;
};

struct FloatVst3TransportContext {
    double sample_rate;
    double tempo;
    int64_t project_time_samples;
    double project_time_music;
    double bar_position_music;
    double cycle_start_music;
    double cycle_end_music;
    int32_t time_sig_numerator;
    int32_t time_sig_denominator;
    uint32_t flags;
};

extern "C" void copy_tchar_to_utf8(const TChar* src, char* dst, size_t dst_len);

namespace {

class FloatHostApplication final : public HostApplication {
public:
    tresult PLUGIN_API getName(String128 name) override {
        constexpr char host_name[] = "Float DAW";
        for (size_t index = 0; index < sizeof(host_name); ++index) {
            name[index] = static_cast<TChar>(host_name[index]);
        }
        return kResultTrue;
    }
};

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
    {
        if (bytes && len > 0) data.assign(bytes, bytes + len);
    }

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
        if (read_bytes) *read_bytes = 0;
        if (num_bytes < 0 || (!buffer && num_bytes > 0)) return kInvalidArgument;
        auto available = cursor < data.size() ? data.size() - cursor : 0;
        auto count = std::min<size_t>(available, std::max<int32>(0, num_bytes));
        if (count > 0) {
            std::memcpy(buffer, data.data() + cursor, count);
        }
        cursor += count;
        if (read_bytes) {
            *read_bytes = static_cast<int32>(count);
        }
        // IBStream reports a successful short read using numBytesRead, as the
        // SDK MemoryStream does. Returning false discards the final partial
        // chunk in JUCE's stream reader and corrupts otherwise valid presets.
        return kResultOk;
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

class ParamPoint {
public:
    int32_t sample_offset;
    ParamValue value;
};

static constexpr int32_t kMaxParameterQueues = 256;
static constexpr int32_t kMaxParameterPoints = 256;

class ParamValueQueue final : public IParamValueQueue {
public:
    ParamID parameter_id {0};
    ParamPoint points[kMaxParameterPoints] {};
    int32_t point_count {0};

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
    ParamID PLUGIN_API getParameterId() override { return parameter_id; }
    int32 PLUGIN_API getPointCount() override { return point_count; }
    tresult PLUGIN_API getPoint(int32 index, int32& sample_offset, ParamValue& out) override {
        if (index < 0 || index >= point_count) {
            return kResultFalse;
        }
        sample_offset = points[index].sample_offset;
        out = points[index].value;
        return kResultOk;
    }
    tresult PLUGIN_API addPoint(int32 sample_offset, ParamValue in, int32& index) override {
        if (point_count >= kMaxParameterPoints) {
            return kOutOfMemory;
        }
        points[point_count] = ParamPoint {sample_offset, in};
        index = point_count++;
        return kResultOk;
    }
};

class ParameterChanges final : public IParameterChanges {
public:
    std::array<ParamValueQueue, kMaxParameterQueues> queues {};
    int32_t queue_count {0};

    void clear() {
        queue_count = 0;
    }

    void add_change(ParamID id, int32_t sample_offset, ParamValue value) {
        int32 index = -1;
        auto* queue = addParameterData(id, index);
        if (!queue) {
            return;
        }
        int32 point_index = -1;
        (void)queue->addPoint(sample_offset, value, point_index);
    }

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
    int32 PLUGIN_API getParameterCount() override { return queue_count; }
    IParamValueQueue* PLUGIN_API getParameterData(int32 index) override {
        if (index < 0 || index >= queue_count) {
            return nullptr;
        }
        return &queues[index];
    }
    IParamValueQueue* PLUGIN_API addParameterData(const ParamID& id, int32& index) override {
        for (int32 queue_index = 0; queue_index < queue_count; ++queue_index) {
            auto& q = queues[queue_index];
            if (q.parameter_id == id) {
                index = queue_index;
                return &q;
            }
        }
        if (queue_count >= kMaxParameterQueues) {
            index = -1;
            return nullptr;
        }
        auto& queue = queues[queue_count];
        queue.parameter_id = id;
        queue.point_count = 0;
        index = queue_count++;
        return &queue;
    }
};

static constexpr uint32_t kOutputParameterQueueCapacity = 256;

struct OutputParameterSlot {
    std::atomic<uint64_t> sequence {0};
    std::atomic<uint32_t> parameter_id {0};
    std::atomic<uint64_t> value_bits {0};
};

struct LoadedModule {
#if defined(FLOAT_VST3_MACOS)
    CFBundleRef bundle {nullptr};
    using BundleEntry = bool(PLUGIN_API*)(CFBundleRef);
    using BundleExit = bool(PLUGIN_API*)();
    BundleExit bundle_exit {nullptr};
    bool bundle_entered {false};

    template <typename T>
    T function(const char* name) {
        auto cf_name = CFStringCreateWithCString(kCFAllocatorDefault, name, kCFStringEncodingASCII);
        auto fn = reinterpret_cast<T>(CFBundleGetFunctionPointerForName(bundle, cf_name));
        CFRelease(cf_name);
        return fn;
    }
#elif defined(FLOAT_VST3_WINDOWS)
    HMODULE handle {nullptr};
    using ModuleEntry = bool(PLUGIN_API*)();
    using ModuleExit = bool(PLUGIN_API*)();
    ModuleExit module_exit {nullptr};

    template <typename T>
    T function(const char* name) {
        return reinterpret_cast<T>(reinterpret_cast<void*>(GetProcAddress(handle, name)));
    }

    static std::wstring widen(const std::string& utf8) {
        if (utf8.empty()) return {};
        const int length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(),
                                               static_cast<int>(utf8.size()), nullptr, 0);
        if (length <= 0) return {};
        std::wstring wide(static_cast<size_t>(length), L'\0');
        MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(),
                            static_cast<int>(utf8.size()), wide.data(), length);
        return wide;
    }

    // A VST3 on Windows is either a bundle directory whose binary lives at
    // `<name>.vst3/Contents/x86_64-win/<name>.vst3`, or the pre-3.6.10 layout
    // where the `.vst3` file itself is the DLL. The SDK's own Win32Module
    // accepts both, and installed vendors (iZotope, Yamaha) still ship both.
    static std::wstring module_binary_path(const std::wstring& path) {
        const DWORD attributes = GetFileAttributesW(path.c_str());
        if (attributes == INVALID_FILE_ATTRIBUTES ||
            (attributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
            return path;
        }
        std::wstring trimmed = path;
        while (!trimmed.empty() && (trimmed.back() == L'\\' || trimmed.back() == L'/')) {
            trimmed.pop_back();
        }
        const auto separator = trimmed.find_last_of(L"\\/");
        const std::wstring filename =
            separator == std::wstring::npos ? trimmed : trimmed.substr(separator + 1);
        return trimmed + L"\\Contents\\x86_64-win\\" + filename;
    }

    static std::string last_error_message(const char* operation) {
        const DWORD code = GetLastError();
        char* buffer = nullptr;
        const DWORD written = FormatMessageA(
            FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM |
                FORMAT_MESSAGE_IGNORE_INSERTS,
            nullptr, code, MAKELANGID(LANG_NEUTRAL, SUBLANG_DEFAULT),
            reinterpret_cast<LPSTR>(&buffer), 0, nullptr);
        std::string message = std::string(operation) + " failed (error " + std::to_string(code) + ")";
        if (written > 0 && buffer) {
            std::string detail(buffer, written);
            while (!detail.empty() && (detail.back() == '\r' || detail.back() == '\n' ||
                                       detail.back() == ' ' || detail.back() == '.')) {
                detail.pop_back();
            }
            if (!detail.empty()) message += ": " + detail;
        }
        if (buffer) LocalFree(buffer);
        return message;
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
        CFErrorRef cf_error = nullptr;
        if (!bundle || !CFBundleLoadExecutableAndReturnError(bundle, &cf_error)) {
            if (cf_error) {
                auto desc = CFErrorCopyDescription(cf_error);
                if (desc) {
                    char buf[256] = {};
                    CFStringGetCString(desc, buf, sizeof(buf), kCFStringEncodingUTF8);
                    error = std::string("CFBundleLoadExecutable failed: ") + buf;
                    CFRelease(desc);
                } else {
                    error = "CFBundleLoadExecutable failed";
                }
                CFRelease(cf_error);
            } else {
                error = "CFBundleLoadExecutable failed";
            }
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
        bundle_entered = true;
        factory = factory_proc();
#elif defined(FLOAT_VST3_WINDOWS)
        const std::wstring wide_path = widen(path ? std::string(path) : std::string());
        if (wide_path.empty()) {
            error = "VST3 path is not valid UTF-8";
            return false;
        }
        const std::wstring binary = module_binary_path(wide_path);
        // LOAD_WITH_ALTERED_SEARCH_PATH resolves the plug-in's own dependent
        // DLLs from its directory instead of the host's, which vendors rely on.
        // Suppress the "missing DLL" system dialog so a broken install fails
        // the child cleanly instead of blocking it on a modal box.
        const UINT previous_mode =
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
        handle = LoadLibraryExW(binary.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
        if (!handle) {
            error = last_error_message("LoadLibraryExW");
            SetErrorMode(previous_mode);
            return false;
        }
        SetErrorMode(previous_mode);
        auto factory_proc = function<FactoryProc>("GetPluginFactory");
        if (!factory_proc) {
            error = "GetPluginFactory export missing";
            return false;
        }
        // InitDll and ExitDll are optional on Windows (VST3 module spec).
        auto entry = function<ModuleEntry>("InitDll");
        module_exit = function<ModuleExit>("ExitDll");
        if (entry && !entry()) {
            error = "InitDll failed";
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
        // CFBundleUnloadExecutable or dlclose is intentionally omitted here to prevent
        // POSIX static state corruption when same plug-in is loaded/unloaded multiple times
        // within a single child process.
#if defined(FLOAT_VST3_MACOS)
        // Pair only a successful bundleEntry after all factory owners are gone.
        // Failed entry/export validation must not call vendor cleanup.
        if (bundle_entered && bundle_exit) bundle_exit();
#elif defined(FLOAT_VST3_WINDOWS)
        // The module stays mapped (no FreeLibrary, same reason as above), but
        // ExitDll must still pair every successful InitDll: vendors such as
        // Native Instruments stop their worker threads there, and skipping it
        // crashes the process at exit with those threads still running.
        if (handle && module_exit) module_exit();
#endif
    }
};

using EditorEventCallback = void (*)(void*, uint32_t, uint32_t, double, uint64_t);

// Only the child UI message pump enters these scopes. A preset restart marks
// the current input as a vendor transition; callbacks from that same browser
// click must not acquire user-gesture ownership of Animator's permanent stream.
static std::atomic<uint64_t> editor_input_sequence {0};
static thread_local uint32_t editor_input_depth = 0;
extern "C" void float_vst3_editor_input_begin() {
    editor_input_sequence.fetch_add(1, std::memory_order_relaxed);
    ++editor_input_depth;
}
extern "C" void float_vst3_editor_input_end() { if (editor_input_depth) --editor_input_depth; }

class FloatComponentHandler final : public IComponentHandler {
public:
    explicit FloatComponentHandler(std::atomic<uint32_t>* restart_flags = nullptr)
        : restart_flags(restart_flags) {}

    tresult restore_component(IComponent* component, IBStream* stream) {
        struct Scope {
            FloatComponentHandler* previous;
            ~Scope() { restoring_component = previous; }
        } scope {restoring_component};
        restoring_component = this;
        return component->setState(stream);
    }

    template<class Controller>
    tresult restore_controller(Controller* controller, IBStream* stream) {
        // Only a synchronous notification from this controller is a host echo.
        // Preserve the previous scope across nested calls and failed restores.
        struct Scope {
            FloatComponentHandler* previous;
            ~Scope() { syncing_controller = previous; }
        } scope {syncing_controller};
        syncing_controller = this;
        return controller->setComponentState(stream);
    }

    void set_restart_flags(std::atomic<uint32_t>* flags) {
        restart_flags = flags;
    }

    void set_editor_event_sink(void* context, EditorEventCallback callback) {
        editor_context = context;
        editor_callback = callback;
    }

    void enable_native_input_attribution() { attribute_native_input = true; }

#if defined(FLOAT_VST3_WINDOWS)
    static bool physical_input_active() {
        DWORD foreground_process = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), &foreground_process);
        if (foreground_process != GetCurrentProcessId()) return false;
        // Only documented keys; reserved OEM codes can have a permanent high
        // bit. A held drag remains user input if Qt defers its Begin callback
        // until after DispatchMessage has returned.
        constexpr int keys[] = {VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1,
            VK_XBUTTON2, VK_SHIFT, VK_CONTROL, VK_MENU, VK_RETURN, VK_SPACE,
            VK_TAB, VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN, VK_HOME, VK_END,
            VK_PRIOR, VK_NEXT, VK_DELETE, VK_BACK, VK_ESCAPE};
        for (int key : keys) if ((GetAsyncKeyState(key) & 0x8000) != 0) return true;
        for (int key = '0'; key <= '9'; ++key) if ((GetAsyncKeyState(key) & 0x8000) != 0) return true;
        for (int key = 'A'; key <= 'Z'; ++key) if ((GetAsyncKeyState(key) & 0x8000) != 0) return true;
        return false;
    }
#endif

    bool user_input_active() const {
#if defined(FLOAT_VST3_WINDOWS)
        if (attribute_native_input) {
            return std::this_thread::get_id() == ui_thread &&
                (editor_input_depth != 0 || physical_input_active()) &&
                (!vendor_transition.load(std::memory_order_acquire) ||
                 editor_input_sequence.load(std::memory_order_relaxed) >
                    vendor_transition_input.load(std::memory_order_acquire));
        }
#endif
        return true;
    }

    void suppress_parameter_echo(ParamID parameter, ParamValue value) {
        const auto now = std::chrono::steady_clock::now();
        const auto bits = value_bits(value);
        std::lock_guard lock(echo_mutex);
        EchoSlot* available = nullptr;
        EchoSlot* oldest = &echoes.front();
        for (auto& slot : echoes) {
            if (slot.active && slot.expires <= now) slot.active = false;
            if (slot.active && slot.parameter == parameter) {
                // Only one host-originated echo is meaningful per parameter.
                // A later restore supersedes any older expected value.
                slot.value_bits = bits;
                slot.expires = now + kEchoLifetime;
                return;
            }
            if (!slot.active && !available) available = &slot;
            if (slot.expires < oldest->expires) oldest = &slot;
        }
        EchoSlot& slot = available ? *available : *oldest;
        slot.parameter = parameter;
        slot.value_bits = bits;
        slot.expires = now + kEchoLifetime;
        slot.active = true;
    }

    bool consume_parameter_echo(ParamID parameter, ParamValue value) {
        const auto now = std::chrono::steady_clock::now();
        const auto bits = value_bits(value);
        std::lock_guard lock(echo_mutex);
        for (auto& slot : echoes) {
            if (slot.active && slot.expires <= now) slot.active = false;
            if (slot.active && slot.parameter == parameter) {
                const bool exact_echo = slot.value_bits == bits;
                // The first non-matching user edit supersedes a restore echo.
                // Clear it immediately so a quick V→other→V sequence cannot
                // swallow the final genuine return to V.
                slot.active = false;
                if (exact_echo) return true;
            }
        }
        return false;
    }

    void discard_parameter_echo(ParamID parameter, ParamValue value) {
        const auto bits = value_bits(value);
        std::lock_guard lock(echo_mutex);
        for (auto& slot : echoes) {
            if (slot.active && slot.parameter == parameter && slot.value_bits == bits) {
                slot.active = false;
            }
        }
    }

    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IComponentHandler::iid) ||
            FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IComponentHandler*>(this);
            addRef();
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1000; }
    uint32 PLUGIN_API release() override { return 1000; }

    tresult PLUGIN_API beginEdit(ParamID parameter) override {
        return begin_edit(parameter, user_input_active());
    }

    tresult begin_edit(ParamID parameter, bool user_input) {
        if (editor_callback) {
            // Repeated BeginEdit for an already-open parameter is a duplicate
            // notification, not a replacement gesture. Keep the original ID so
            // the eventual PerformEdit/EndEdit still closes the decoder's slot.
            if (auto* old = gesture_slot(parameter, false)) {
                if (!old->external || !user_input) return kResultOk;
                old->active = false;
            }
            auto *slot = gesture_slot(parameter, true);
            const uint64_t gesture = slot ? (slot->gesture = allocate_gesture()) : 0;
            if (slot) slot->external = !user_input;
            editor_callback(editor_context, user_input ? 1 : 8, static_cast<uint32_t>(parameter), 0.0,
                            gesture);
        }
        return kResultOk;
    }
    tresult PLUGIN_API performEdit(ParamID parameter, ParamValue value) override {
        if (editor_callback) {
            if (consume_parameter_echo(parameter, value)) return kResultOk;
            const auto *slot = gesture_slot(parameter, false);
            // A component can echo parameter values from setState. Do not turn
            // bare echoes into edits that discard the project's overrides.
            if (restoring_component == this && !slot) return kResultOk;
            if (slot) {
                editor_callback(editor_context, slot->external ? 8 : 2, static_cast<uint32_t>(parameter), value,
                                slot->gesture);
            } else {
#if defined(FLOAT_VST3_WINDOWS)
                if (attribute_native_input && !user_input_active()) {
                    editor_callback(editor_context, 8, static_cast<uint32_t>(parameter), value, 0);
                    return kResultOk;
                }
#endif
                // Some controllers report a value without beginEdit/endEdit.
                // Give each such edit a complete, nonzero gesture so the host can
                // commit it without leaving a gesture slot active.
                const uint64_t gesture = allocate_gesture();
                editor_callback(editor_context, 5, static_cast<uint32_t>(parameter), 0.0,
                                gesture);
                editor_callback(editor_context, 6, static_cast<uint32_t>(parameter), value,
                                gesture);
                editor_callback(editor_context, 7, static_cast<uint32_t>(parameter), 0.0,
                                gesture);
            }
        }
        return kResultOk;
    }
    tresult PLUGIN_API endEdit(ParamID parameter) override {
        if (editor_callback) {
            const auto *slot = gesture_slot(parameter, false);
            const bool external = slot ? slot->external : attribute_native_input && !user_input_active();
            editor_callback(editor_context, external ? 8 : 3, static_cast<uint32_t>(parameter), 0.0,
                            slot ? slot->gesture : 0);
        }
        if (auto *slot = gesture_slot(parameter, false)) {
            slot->active = false;
            slot->gesture = 0;
        }
        return kResultOk;
    }
    tresult PLUGIN_API restartComponent(int32 flags) override {
        if (flags & (kParamValuesChanged | kReloadComponent)) {
            // restartComponent may originate on a vendor worker. Publish a
            // fence without racing the controller's UI input classification.
            vendor_transition_input.store(editor_input_sequence.load(std::memory_order_relaxed),
                                          std::memory_order_release);
            vendor_transition.store(true, std::memory_order_release);
        }
        // Keep the restart bits and transition fence even for a restore echo.
        const bool restore_echo = syncing_controller == this && !(flags & kReloadComponent);
        if (editor_callback && !restore_echo && (flags & (kParamValuesChanged | kReloadComponent))) {
            editor_callback(editor_context, 8, 0, 0.0, 0);
        }
        if (restart_flags) {
            // Only the SDK-defined restart bits; the host keeps its own
            // control bits (worker pause handshake) in the upper half.
            constexpr uint32_t kPluginRestartMask = 0xffffu;
            restart_flags->fetch_or(static_cast<uint32_t>(flags) & kPluginRestartMask);
        }
        return kResultOk;
    }

private:
    inline static thread_local FloatComponentHandler* restoring_component = nullptr;
    inline static thread_local FloatComponentHandler* syncing_controller = nullptr;

    // Match the maximum controller-drain batch so every distinct queued value
    // can carry its own narrow echo filter without an unbounded side queue.
    static constexpr size_t kSuppressedEchoCapacity = kOutputParameterQueueCapacity;
    static constexpr auto kEchoLifetime = std::chrono::milliseconds(500);

    struct GestureSlot {
        ParamID parameter {kNoParamId};
        uint64_t gesture {0};
        bool active {false};
        bool external {false};
    };

    struct EchoSlot {
        ParamID parameter {kNoParamId};
        uint64_t value_bits {0};
        std::chrono::steady_clock::time_point expires {};
        bool active {false};
    };

    static uint64_t value_bits(ParamValue value) {
        static_assert(sizeof(value) == sizeof(uint64_t));
        uint64_t bits = 0;
        std::memcpy(&bits, &value, sizeof(bits));
        return bits;
    }

    GestureSlot* gesture_slot(ParamID parameter, bool activate) {
        for (auto &slot : gestures) {
            if (slot.active && slot.parameter == parameter) return &slot;
        }
        if (!activate) return nullptr;
        for (auto &slot : gestures) {
            if (!slot.active) {
                slot.parameter = parameter;
                slot.active = true;
                return &slot;
            }
        }
        return nullptr;
    }

    uint64_t allocate_gesture() {
        uint64_t gesture = next_gesture++;
        if (gesture == 0) gesture = next_gesture++;
        return gesture;
    }

    const GestureSlot* gesture_slot(ParamID parameter, bool activate) const {
        return const_cast<FloatComponentHandler *>(this)->gesture_slot(parameter, activate);
    }

    std::atomic<uint32_t>* restart_flags {nullptr};
    void* editor_context {nullptr};
    EditorEventCallback editor_callback {nullptr};
    uint64_t next_gesture {1};
    std::array<GestureSlot, 32> gestures {};
    bool attribute_native_input {false};
    std::atomic<bool> vendor_transition {false};
    std::atomic<uint64_t> vendor_transition_input {0};
    const std::thread::id ui_thread {std::this_thread::get_id()};
    std::mutex echo_mutex;
    std::array<EchoSlot, kSuppressedEchoCapacity> echoes {};
};

struct FloatVst3Handle {
    LoadedModule module;
    FloatHostApplication host_application;
    int32 process_mode {kRealtime};
    IComponent* component {nullptr};
    IAudioProcessor* processor {nullptr};
    IEditController* controller {nullptr};
    bool single_component_controller {false};
    bool component_initialized {false};
    bool controller_initialized {false};
    bool component_active {false};
    bool processor_processing {false};
    IConnectionPoint* component_connection {nullptr};
    IConnectionPoint* controller_connection {nullptr};
    FloatVst3ConnectionProxy* component_proxy {nullptr};
    FloatVst3ConnectionProxy* controller_proxy {nullptr};
    ParameterChanges input_params;
    ParameterChanges output_params;
    std::array<OutputParameterSlot, kOutputParameterQueueCapacity> output_parameter_queue {};
    std::atomic<uint64_t> output_parameter_write_sequence {0};
    std::atomic<uint64_t> output_parameter_read_sequence {0};
    std::atomic<uint64_t> output_parameter_overflow_count {0};
    ParamID midi_mapping[16][kCountCtrlNumber + 1] {};
    class InputEvents final : public IEventList {
    public:
        tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
            if (FUnknownPrivate::iidEqual(iid, IEventList::iid) ||
                FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
                *obj = static_cast<IEventList*>(this);
                return kResultOk;
            }
            *obj = nullptr;
            return kNoInterface;
        }
        uint32 PLUGIN_API addRef() override { return 1000; }
        uint32 PLUGIN_API release() override { return 1000; }
        int32 PLUGIN_API getEventCount() override { return count; }
        tresult PLUGIN_API getEvent(int32 index, Event& event) override {
            if (index < 0 || index >= count) return kInvalidArgument;
            event = events[index];
            return kResultOk;
        }
        tresult PLUGIN_API addEvent(Event& event) override {
            if (count >= capacity) return kOutOfMemory;
            events[count++] = event;
            return kResultOk;
        }
        void clear() { count = 0; }
    private:
        static constexpr int32 capacity = 256;
        Event events[capacity] {};
        int32 count {0};
    } input_events;
    // Reuse the active ID until release. The next attack must not address
    // a voice still processing its note-off, even at the same sample.
    struct NoteIdentity {
        uint32_t generation {0};
        bool released {false};
    } note_ids[16][128] {};
    ProcessContext context {};
    AudioBusBuffers input_buses[kMaxAudioBuses] {};
    AudioBusBuffers output_buses[kMaxAudioBuses] {};
    Sample32* input_channels[kMaxAudioBuses][2] {};
    Sample32* output_channels[kMaxAudioBuses][2] {};
    float last_gain {1.0f};
    uint32_t latency {0};
    int32 audio_input_buses {0};
    int32 audio_output_buses {0};
    // Bus counts the component declares. Sample players such as Kontakt 8
    // declare dozens of optional output buses; only the first kMaxAudioBuses
    // are hosted and the remainder stay inactive.
    int32 declared_input_buses {0};
    int32 declared_output_buses {0};
    FloatVst3BusInfo input_bus_info[kMaxAudioBuses] {};
    FloatVst3BusInfo output_bus_info[kMaxAudioBuses] {};
    std::atomic<uint32_t>* restart_flags {nullptr};
    FloatComponentHandler handler;

    ~FloatVst3Handle() {
        if (processor && processor_processing) {
            auto result = processor->setProcessing(false);
            (void)result;
        }
        if (component && component_active) {
            component->setActive(false);
        }
        if (component_proxy) component_proxy->deactivate();
        if (controller_proxy) controller_proxy->deactivate();
        if (component_proxy) component_proxy->disconnect();
        if (controller_proxy) controller_proxy->disconnect();
        release_if(controller_proxy);
        release_if(component_proxy);
        release_if(controller_connection);
        release_if(component_connection);
        if (controller && !single_component_controller && controller_initialized) {
            controller->terminate();
        }
        release_if(controller);
        release_if(processor);
        if (component && component_initialized) {
            component->terminate();
        }
        release_if(component);
    }
};

bool publish_output_parameter_change(FloatVst3Handle& handle, ParamID parameter_id,
                                     ParamValue value) {
    if (!std::isfinite(value)) {
        return false;
    }
    uint64_t value_bits = 0;
    static_assert(sizeof(value_bits) == sizeof(value));
    std::memcpy(&value_bits, &value, sizeof(value_bits));
    // The processing callback is the sole producer. Reserve only when the
    // consumer has released space; an unread slot is never overwritten.
    const uint64_t previous =
        handle.output_parameter_write_sequence.load(std::memory_order_relaxed);
    const uint64_t read =
        handle.output_parameter_read_sequence.load(std::memory_order_acquire);
    if (previous - read >= kOutputParameterQueueCapacity) {
        handle.output_parameter_overflow_count.fetch_add(1, std::memory_order_relaxed);
        return false;
    }
    const uint64_t sequence = previous + 1;
    auto& slot = handle.output_parameter_queue[sequence % kOutputParameterQueueCapacity];
    // The write-sequence release publishes the slot contents to the child
    // main-thread consumer. The slot sequence is a second integrity check.
    slot.parameter_id.store(parameter_id, std::memory_order_relaxed);
    slot.value_bits.store(value_bits, std::memory_order_relaxed);
    slot.sequence.store(sequence, std::memory_order_release);
    handle.output_parameter_write_sequence.store(sequence, std::memory_order_release);
    return true;
}

void publish_output_parameter_changes(FloatVst3Handle& handle) {
    const int32 count = handle.output_params.getParameterCount();
    for (int32 index = 0; index < count; ++index) {
        auto* queue = handle.output_params.getParameterData(index);
        if (!queue) {
            continue;
        }
        const int32 point_count = queue->getPointCount();
        if (point_count <= 0) {
            continue;
        }
        int32 sample_offset = 0;
        ParamValue value = 0.0;
        if (queue->getPoint(point_count - 1, sample_offset, value) == kResultOk) {
            (void)publish_output_parameter_change(handle, queue->getParameterId(), value);
        }
    }
}

void cid_to_hex(const TUID cid, char* out) {
    static const char* digits = "0123456789ABCDEF";
    for (int i = 0; i < 16; ++i) {
        const auto byte = static_cast<unsigned char>(cid[i]);
        out[i * 2] = digits[(byte >> 4) & 0xF];
        out[i * 2 + 1] = digits[byte & 0xF];
    }
    out[32] = '\0';
}

/// Instantiates one Audio Module Class, selecting by class id when one is given.
///
/// A bundle can export several components. Taking the first one silently bound
/// a project to whichever class the vendor happened to list first, so a
/// scanned class id is honoured when the caller has one.
bool create_component(FloatVst3Handle& handle, const char* class_id, std::string& error) {
    auto count = handle.module.factory->countClasses();
    PClassInfo info {};
    char hex[33] {};
    for (int32 i = 0; i < count; ++i) {
        if (handle.module.factory->getClassInfo(i, &info) != kResultOk) {
            continue;
        }
        if (std::strcmp(info.category, kVstAudioEffectClass) != 0) {
            continue;
        }
        if (class_id && class_id[0] != '\0') {
            cid_to_hex(info.cid, hex);
            if (std::strcmp(hex, class_id) != 0) {
                continue;
            }
        }
        if (handle.module.factory->createInstance(info.cid, IComponent::iid,
                                                  reinterpret_cast<void**>(&handle.component)) ==
            kResultOk) {
            return true;
        }
    }
    error = class_id && class_id[0] != '\0'
                ? std::string("no Audio Module Class matched class id ") + class_id
                : std::string("no Audio Module Class component could be instantiated");
    return false;
}

bool decode_midi_controller(uint8_t status, uint8_t data1, uint8_t data2,
                            CtrlNumber& controller, ParamValue& value) {
    const uint8_t message = status & 0xF0;
    if (message == 0xB0) {
        controller = static_cast<CtrlNumber>(data1 & 0x7F);
        value = static_cast<ParamValue>(data2 & 0x7F) / 127.0;
        return true;
    }
    if (message == 0xC0) {
        controller = static_cast<CtrlNumber>(kCtrlProgramChange);
        value = static_cast<ParamValue>(data1 & 0x7F) / 127.0;
        return true;
    }
    if (message == 0xD0) {
        controller = kAfterTouch;
        value = static_cast<ParamValue>(data1 & 0x7F) / 127.0;
        return true;
    }
    if (message == 0xE0) {
        controller = kPitchBend;
        const uint16_t bend = static_cast<uint16_t>(data1 & 0x7F) |
                              (static_cast<uint16_t>(data2 & 0x7F) << 7);
        value = static_cast<ParamValue>(bend) / 16383.0;
        return true;
    }
    return false;
}

bool fill_audio_bus_info(FloatVst3Handle& handle, std::string& error) {
    handle.declared_input_buses = handle.component->getBusCount(kAudio, kInput);
    handle.declared_output_buses = handle.component->getBusCount(kAudio, kOutput);
    if (handle.declared_input_buses < 0 || handle.declared_output_buses < 0) {
        error = "component declares a negative audio bus count";
        return false;
    }
    handle.audio_input_buses = std::min<int32>(handle.declared_input_buses, kMaxAudioBuses);
    handle.audio_output_buses = std::min<int32>(handle.declared_output_buses, kMaxAudioBuses);
    for (int32 direction = 0; direction < 2; ++direction) {
        const auto bus_direction = direction == 0 ? kInput : kOutput;
        const int32 count = direction == 0 ? handle.audio_input_buses : handle.audio_output_buses;
        auto* entries = direction == 0 ? handle.input_bus_info : handle.output_bus_info;
        for (int32 index = 0; index < count; ++index) {
            BusInfo info {};
            if (handle.component->getBusInfo(kAudio, bus_direction, index, info) != kResultOk) {
                error = "IComponent::getBusInfo failed";
                return false;
            }
            if (info.channelCount != 1 && info.channelCount != 2) {
                error = "VST3 audio bus has unsupported channel width";
                return false;
            }
            auto& entry = entries[index];
            std::memset(&entry, 0, sizeof(entry));
            entry.index = index;
            copy_tchar_to_utf8(info.name, entry.name, sizeof(entry.name));
            entry.channels = info.channelCount;
            entry.is_main = info.busType == kMain ? 1 : 0;
            entry.is_sidechain = direction == 0 && info.busType == kAux ? 1 : 0;
            entry.role = entry.is_sidechain ? 1 : (direction == 1 && info.busType == kAux ? 2 : 0);
            entry.active = 0;
            entry.supports_mono = 1;
            entry.supports_stereo = 1;
        }
    }
    return true;
}

void configure_process_mode(ProcessSetup& setup, int32 process_mode) {
    setup.processMode = process_mode;
}

void configure_process_mode(ProcessData& data, int32 process_mode) {
    data.processMode = process_mode;
}

bool initialize(FloatVst3Handle& handle, double sample_rate, int32 max_block, int32 process_mode,
                std::string& error) {
    for (int32_t ch = 0; ch < 16; ++ch) {
        std::fill(handle.midi_mapping[ch], handle.midi_mapping[ch] + kCountCtrlNumber + 1, kNoParamId);
    }
    if (handle.component->initialize(&handle.host_application) != kResultOk) {
        error = "IComponent::initialize failed";
        return false;
    }
    handle.component_initialized = true;
    if (handle.component->queryInterface(IAudioProcessor::iid,
                                         reinterpret_cast<void**>(&handle.processor)) !=
        kResultOk) {
        error = "IAudioProcessor queryInterface failed";
        return false;
    }

    // VST3 permits the edit controller to be the component itself. Query it
    // first, as in the SDK host, before looking for a separate controller CID.
    if (handle.component->queryInterface(
            IEditController::iid,
            reinterpret_cast<void**>(&handle.controller)) == kResultOk) {
        handle.single_component_controller = true;
    } else {
        TUID controller_cid {};
        if (handle.component->getControllerClassId(controller_cid) == kResultOk) {
            handle.module.factory->createInstance(
                controller_cid, IEditController::iid,
                reinterpret_cast<void**>(&handle.controller));
        }
    }
    if (handle.controller) {
        handle.handler.set_restart_flags(handle.restart_flags);
        if (!handle.single_component_controller) {
            if (handle.controller->initialize(&handle.host_application) != kResultOk) {
                error = "IEditController::initialize failed";
                return false;
            }
            handle.controller_initialized = true;
        }
        // The SDK contract requires an initialized controller before the host
        // installs its component handler.
        handle.controller->setComponentHandler(&handle.handler);
        if (!handle.single_component_controller && handle.component->queryInterface(
                IConnectionPoint::iid,
                reinterpret_cast<void**>(&handle.component_connection)) == kResultOk &&
            handle.controller->queryInterface(
                IConnectionPoint::iid,
                reinterpret_cast<void**>(&handle.controller_connection)) == kResultOk) {
            handle.component_proxy = new FloatVst3ConnectionProxy(handle.component_connection);
            handle.controller_proxy = new FloatVst3ConnectionProxy(handle.controller_connection);
            if (handle.component_proxy->connect(handle.controller_connection) != kResultTrue ||
                handle.controller_proxy->connect(handle.component_connection) != kResultTrue) {
                error = "VST3 component/controller proxy connection failed";
                return false;
            }
        }
    }

    // An instrument reports no audio input bus. Activating bus 0 of a bus list
    // that has no entries is what made SDK-backed instrument hosting impossible.
    if (!fill_audio_bus_info(handle, error)) {
        return false;
    }
    const int32 event_input_buses = handle.component->getBusCount(kEvent, kInput);
    // setBusArrangements describes every declared bus; buses beyond the hosted
    // range keep the arrangement the plug-in already reports.
    std::vector<SpeakerArrangement> inputs(static_cast<size_t>(handle.declared_input_buses));
    std::vector<SpeakerArrangement> outputs(static_cast<size_t>(handle.declared_output_buses));
    for (int32 bus = 0; bus < handle.declared_input_buses; ++bus) {
        if (bus < handle.audio_input_buses) {
            inputs[bus] = handle.input_bus_info[bus].channels == 1 ? SpeakerArr::kMono : SpeakerArr::kStereo;
        } else if (handle.processor->getBusArrangement(kInput, bus, inputs[bus]) != kResultOk) {
            inputs[bus] = SpeakerArr::kStereo;
        }
    }
    for (int32 bus = 0; bus < handle.declared_output_buses; ++bus) {
        if (bus < handle.audio_output_buses) {
            outputs[bus] = handle.output_bus_info[bus].channels == 1 ? SpeakerArr::kMono : SpeakerArr::kStereo;
        } else if (handle.processor->getBusArrangement(kOutput, bus, outputs[bus]) != kResultOk) {
            outputs[bus] = SpeakerArr::kStereo;
        }
    }
    if (handle.processor->setBusArrangements(
            inputs.empty() ? nullptr : inputs.data(), handle.declared_input_buses,
            outputs.empty() ? nullptr : outputs.data(), handle.declared_output_buses) != kResultOk) {
        error = "VST3 rejected its reported audio bus arrangements";
        return false;
    }
    for (int32 bus = 0; bus < handle.audio_input_buses; ++bus) {
        if (handle.component->activateBus(kAudio, kInput, bus, true) != kResultOk) {
            error = "VST3 input bus activation failed";
            return false;
        }
        handle.input_bus_info[bus].active = 1;
    }
    for (int32 bus = 0; bus < handle.audio_output_buses; ++bus) {
        if (handle.component->activateBus(kAudio, kOutput, bus, true) != kResultOk) {
            error = "VST3 output bus activation failed";
            return false;
        }
        handle.output_bus_info[bus].active = 1;
    }
    // Note and controller events only reach a plug-in through an active event
    // bus; without this an instrument received an empty event list every block.
    for (int32 bus = 0; bus < event_input_buses; ++bus) {
        handle.component->activateBus(kEvent, kInput, bus, true);
    }

    ProcessSetup setup {};
    configure_process_mode(setup, process_mode);
    setup.symbolicSampleSize = kSample32;
    setup.maxSamplesPerBlock = max_block;
    setup.sampleRate = sample_rate;
    // ProcessContext::sampleRate is always valid. Keep it populated even when
    // the host has no transport tempo/position data to provide.
    handle.context.sampleRate = sample_rate;
    if (handle.processor->setupProcessing(setup) != kResultOk) {
        error = "IAudioProcessor::setupProcessing failed";
        return false;
    }
    if (handle.component->setActive(true) != kResultOk) {
        error = "IComponent::setActive(true) failed";
        return false;
    }
    handle.component_active = true;
    // IMidiMapping requires the UI thread and connected component/controller.
    // Before connection Vital returns success with placeholder IDs.
    if (handle.controller) {
        IMidiMapping* mapping = nullptr;
        if (handle.controller->queryInterface(
                IMidiMapping::iid, reinterpret_cast<void**>(&mapping)) == kResultOk) {
            // 130 is also kCountCtrlNumber. Some plug-ins return the next
            // channel's CC0 for it. Only ask for Program Change when the
            // controller advertises a program parameter, and verify the ID.
            std::vector<ParamID> programs;
            const int32 count = handle.controller->getParameterCount();
            for (int32 index = 0; index < count; ++index) {
                ParameterInfo info {};
                if (handle.controller->getParameterInfo(index, info) == kResultOk &&
                    (info.flags & ParameterInfo::kIsProgramChange)) {
                    programs.push_back(info.id);
                }
            }
            for (int16 channel = 0; channel < 16; ++channel) {
                for (int32 controller = 0; controller <= kCtrlProgramChange; ++controller) {
                    if (controller == kCtrlProgramChange && programs.empty()) continue;
                    ParamID parameter = kNoParamId;
                    if (mapping->getMidiControllerAssignment(
                            0, channel, static_cast<CtrlNumber>(controller), parameter) != kResultTrue) {
                        continue;
                    }
                    if (controller == kCtrlProgramChange &&
                        std::find(programs.begin(), programs.end(), parameter) == programs.end()) {
                        continue;
                    }
                    handle.midi_mapping[channel][controller] = parameter;
                }
            }
            mapping->release();
        }
    }
    auto processing_result = handle.processor->setProcessing(true);
    if (processing_result != kResultOk && processing_result != kNotImplemented) {
        error = "IAudioProcessor::setProcessing(true) failed";
        return false;
    }
    handle.processor_processing = processing_result == kResultOk;
    handle.latency = handle.processor->getLatencySamples();
    handle.context.sampleRate = sample_rate;
    return true;
}

bool component_restore_echo_filter_scope();

} // namespace

extern "C" {

// Boundary regression for readers that request fixed chunks through IBStream.
struct FloatVst3FrameResizeProbe {
    int32_t calls;
    int32_t width;
    int32_t height;
};

int32_t float_vst3_frame_resize_probe(void* context, int32_t width, int32_t height) {
    auto* probe = static_cast<FloatVst3FrameResizeProbe*>(context);
    ++probe->calls;
    probe->width = width;
    probe->height = height;
    return 1;
}

void* float_vst3_editor_frame_create(IPlugView* view, void* context,
                                     FloatVst3ResizeViewCallback callback);

int32_t float_vst3_editor_frame_contract() {
    FloatVst3FrameResizeProbe probe {};
    FloatVst3FrameResizeProbe unrelated_context {};
    auto* expected_view = reinterpret_cast<IPlugView*>(&unrelated_context);
    auto* frame = static_cast<FloatVst3EditorFrame*>(float_vst3_editor_frame_create(
        expected_view, &probe, float_vst3_frame_resize_probe));
    if (!frame) return 0;
    ViewRect rect {0, 0, 640, 480};
    const auto first = frame->resizeView(expected_view, &rect);
    const auto wrong_view = frame->resizeView(reinterpret_cast<IPlugView*>(2), &rect);
    ViewRect inverted {0, 0, -1, 480};
    ViewRect overflowed {std::numeric_limits<int32>::min(), 0,
                         std::numeric_limits<int32>::max(), 480};
    ViewRect oversized {0, 0, static_cast<int32>(kMaxNativeEditorDimension + 1), 480};
    const auto invalid_rect = frame->resizeView(expected_view, &inverted);
    const auto overflow_rect = frame->resizeView(expected_view, &overflowed);
    const auto oversized_rect = frame->resizeView(expected_view, &oversized);
    frame->deactivate();
    const auto after_deactivate = frame->resizeView(expected_view, &rect);
    const auto calls = probe.calls;
    const auto width = probe.width;
    const auto height = probe.height;
    frame->release();
    return first == kResultTrue && wrong_view == kInvalidArgument &&
                   invalid_rect == kInvalidArgument && overflow_rect == kInvalidArgument &&
                   oversized_rect == kInvalidArgument &&
                   after_deactivate == kResultFalse && calls == 1 &&
                   width == 640 && height == 480
               ? 1
               : 0;
}

int32_t float_vst3_state_stream_contract() {
    const uint8_t source[] {1, 2, 3, 4, 5};
    MemoryStateStream stream(source, sizeof(source));
    uint8_t chunk[4] {};
    int32 count = -1;
    if (stream.read(chunk, 4, &count) != kResultOk || count != 4 || chunk[3] != 4) return 0;
    if (stream.read(chunk, 4, &count) != kResultOk || count != 1 || chunk[0] != 5) return 0;
    if (stream.read(chunk, 4, &count) != kResultOk || count != 0) return 0;
    if (stream.read(nullptr, 1, &count) != kInvalidArgument || count != 0) return 0;
    if (stream.read(chunk, -1, &count) != kInvalidArgument || count != 0) return 0;
    if (stream.seek(0, IBStream::kIBSeekSet, nullptr) != kResultOk) return 0;
    return stream.read(chunk, 4, &count) == kResultOk && count == 4 && chunk[0] == 1;
}


struct FloatVst3StateBytes {
    uint8_t* ptr;
    size_t len;
};

struct FloatVst3ClassInfo {
    char cid[33];
    char name[128];
    char vendor[128];
    char subcategories[128];
};

int32_t float_vst3_scan_bundle(const char* bundle_path, FloatVst3ClassInfo* out, int32_t capacity,
                               char* error, size_t error_len) {
    if (!bundle_path || !out || capacity <= 0) {
        set_error(error, error_len, "invalid scan arguments");
        return -1;
    }
    LoadedModule module;
    std::string message;
    if (!module.load(bundle_path, message)) {
        set_error(error, error_len, message);
        return -1;
    }
    set_error(error, error_len, "");
    int32_t found = 0;
    const auto count = module.factory->countClasses();
    PClassInfo info {};
    IPluginFactory2* factory2 = nullptr;
    module.factory->queryInterface(IPluginFactory2::iid, reinterpret_cast<void**>(&factory2));
    for (int32 i = 0; i < count && found < capacity; ++i) {
        if (module.factory->getClassInfo(i, &info) != kResultOk) {
            continue;
        }
        if (std::strcmp(info.category, kVstAudioEffectClass) != 0) {
            continue;
        }
        auto& entry = out[found];
        std::memset(&entry, 0, sizeof(entry));
        cid_to_hex(info.cid, entry.cid);
        std::snprintf(entry.name, sizeof(entry.name), "%s", info.name);
        // Sub-categories are only in PClassInfo2, and they are the only place a
        // factory says whether a class is an instrument or an effect.
        PClassInfo2 info2 {};
        if (factory2 && factory2->getClassInfo2(i, &info2) == kResultOk) {
            std::snprintf(entry.vendor, sizeof(entry.vendor), "%s", info2.vendor);
            std::snprintf(entry.subcategories, sizeof(entry.subcategories), "%s",
                          info2.subCategories);
            if (info2.name[0] != '\0') {
                std::snprintf(entry.name, sizeof(entry.name), "%s", info2.name);
            }
        }
        ++found;
    }
    release_if(factory2);
    return found;
}

FloatVst3Handle* float_vst3_create_class(const char* bundle_path, const char* class_id,
                                         double sample_rate, int32_t max_block,
                                         uint32_t* restart_flags, int32_t process_mode,
                                         char* error, size_t error_len) {
    if (process_mode != kRealtime && process_mode != kOffline) {
        set_error(error, error_len, "unsupported VST3 process mode");
        return nullptr;
    }
    auto handle = new FloatVst3Handle();
    handle->restart_flags = reinterpret_cast<std::atomic<uint32_t>*>(restart_flags);
    handle->process_mode = process_mode;
    std::string message;
    if (!handle->module.load(bundle_path, message) ||
        !create_component(*handle, class_id, message) ||
        !initialize(*handle, sample_rate, max_block, process_mode, message)) {
        set_error(error, error_len, message);
        delete handle;
        return nullptr;
    }
    set_error(error, error_len, "");
    return handle;
}

FloatVst3Handle* float_vst3_create(const char* bundle_path, double sample_rate, int32_t max_block,
                                   uint32_t* restart_flags, char* error, size_t error_len) {
    return float_vst3_create_class(bundle_path, nullptr, sample_rate, max_block, restart_flags,
                                   kRealtime, error, error_len);
}

int32_t float_vst3_audio_input_bus_count(FloatVst3Handle* handle) {
    return handle ? handle->audio_input_buses : 0;
}

int32_t float_vst3_event_input_bus_count(FloatVst3Handle* handle) {
    if (!handle || !handle->component) return 0;
    return handle->component->getBusCount(kEvent, kInput);
}

int32_t float_vst3_get_audio_bus_info(FloatVst3Handle* handle, FloatVst3BusInfo* inputs,
                                      int32_t input_capacity, FloatVst3BusInfo* outputs,
                                      int32_t output_capacity) {
    if (!handle || !inputs || !outputs || input_capacity < handle->audio_input_buses ||
        output_capacity < handle->audio_output_buses) {
        return -1;
    }
    std::memcpy(inputs, handle->input_bus_info,
                sizeof(FloatVst3BusInfo) * handle->audio_input_buses);
    std::memcpy(outputs, handle->output_bus_info,
                sizeof(FloatVst3BusInfo) * handle->audio_output_buses);
    return handle->audio_input_buses | (handle->audio_output_buses << 16);
}

int32_t float_vst3_negotiate_bus_layout(FloatVst3Handle* handle, const int32_t* input_channels,
                                        int32_t input_count, const int32_t* output_channels,
                                        int32_t output_count) {
    if (!handle || input_count != handle->audio_input_buses ||
        output_count != handle->audio_output_buses ||
        (input_count > 0 && !input_channels) || (output_count > 0 && !output_channels)) {
        return 0;
    }
    SpeakerArrangement inputs[kMaxAudioBuses] {};
    SpeakerArrangement outputs[kMaxAudioBuses] {};
    for (int32_t i = 0; i < input_count; ++i) {
        if (input_channels[i] != 1 && input_channels[i] != 2) return 0;
        inputs[i] = input_channels[i] == 1 ? SpeakerArr::kMono : SpeakerArr::kStereo;
    }
    for (int32_t i = 0; i < output_count; ++i) {
        if (output_channels[i] != 1 && output_channels[i] != 2) return 0;
        outputs[i] = output_channels[i] == 1 ? SpeakerArr::kMono : SpeakerArr::kStereo;
    }
    if (handle->processor->setBusArrangements(
            input_count ? inputs : nullptr, input_count,
            output_count ? outputs : nullptr, output_count) != kResultOk) {
        return 0;
    }
    for (int32_t i = 0; i < input_count; ++i) handle->input_bus_info[i].channels = input_channels[i];
    for (int32_t i = 0; i < output_count; ++i) handle->output_bus_info[i].channels = output_channels[i];
    return 1;
}

void float_vst3_destroy(FloatVst3Handle* handle) {
    delete handle;
}

void float_vst3_set_editor_event_sink(FloatVst3Handle* handle, void* context,
                                      EditorEventCallback callback) {
    if (handle) {
        handle->handler.set_editor_event_sink(context, callback);
        handle->handler.enable_native_input_attribution();
    }
}

uint32_t float_vst3_latency_samples(FloatVst3Handle* handle) {
    return handle ? handle->latency : 0;
}

int32_t float_vst3_drain_processor_parameter_changes(FloatVst3Handle* handle) {
    if (!handle) {
        return -1;
    }
    const uint64_t published =
        handle->output_parameter_write_sequence.load(std::memory_order_acquire);
    if (!handle->controller) {
        // Headless components may legitimately have no edit controller. Consume
        // the bounded queue so a later controller attach cannot replay stale data.
        handle->output_parameter_read_sequence.store(published, std::memory_order_release);
        return 0;
    }
    const uint64_t read = handle->output_parameter_read_sequence.load(std::memory_order_relaxed);
    const uint64_t first = read + 1;
    int32_t drained = 0;
    bool failed = false;
    for (uint64_t sequence = first; sequence <= published; ++sequence) {
        auto& slot = handle->output_parameter_queue[sequence % kOutputParameterQueueCapacity];
        if (slot.sequence.load(std::memory_order_acquire) != sequence) {
            continue;
        }
        const auto parameter_id = slot.parameter_id.load(std::memory_order_relaxed);
        const auto value_bits = slot.value_bits.load(std::memory_order_relaxed);
        if (slot.sequence.load(std::memory_order_acquire) != sequence) {
            // A producer may have wrapped the ring while this consumer was
            // draining. Never apply a partially replaced slot.
            continue;
        }
        ParamValue value = 0.0;
        static_assert(sizeof(value_bits) == sizeof(value));
        std::memcpy(&value, &value_bits, sizeof(value));
        handle->handler.suppress_parameter_echo(parameter_id, value);
        if (handle->controller->setParamNormalized(parameter_id, value) != kResultOk) {
            handle->handler.discard_parameter_echo(parameter_id, value);
            failed = true;
        } else {
            ++drained;
        }
    }
    handle->output_parameter_read_sequence.store(published, std::memory_order_release);
    return failed ? -1 : drained;
}

uint64_t float_vst3_output_parameter_change_overflow_count(FloatVst3Handle* handle) {
    return handle ? handle->output_parameter_overflow_count.load(std::memory_order_acquire) : 0;
}

// Test-only boundary probe. It exercises the same production publisher and
// cursors from concurrent producer/consumer threads, including full-queue
// refusal. The Rust test declaration is cfg-gated, so this is not part of the
// public adapter API.
int32_t float_vst3_test_output_parameter_queue() {
    constexpr uint64_t kStressCount = 4096;
    auto* handle = new FloatVst3Handle();
    std::atomic<bool> producer_done {false};
    std::atomic<bool> valid {true};
    std::atomic<uint64_t> consumed {0};
    std::thread consumer([&] {
        uint64_t read = 0;
        while (!producer_done.load(std::memory_order_acquire) ||
               read < handle->output_parameter_write_sequence.load(std::memory_order_acquire)) {
            const uint64_t published =
                handle->output_parameter_write_sequence.load(std::memory_order_acquire);
            while (read < published) {
                const uint64_t sequence = ++read;
                auto& slot = handle->output_parameter_queue[sequence % kOutputParameterQueueCapacity];
                if (slot.sequence.load(std::memory_order_acquire) != sequence ||
                    slot.parameter_id.load(std::memory_order_relaxed) != sequence) {
                    valid.store(false, std::memory_order_release);
                    break;
                }
                uint64_t value_bits = slot.value_bits.load(std::memory_order_relaxed);
                ParamValue value = 0.0;
                std::memcpy(&value, &value_bits, sizeof(value));
                if (value != static_cast<ParamValue>(sequence)) {
                    valid.store(false, std::memory_order_release);
                    break;
                }
                consumed.fetch_add(1, std::memory_order_relaxed);
                handle->output_parameter_read_sequence.store(read, std::memory_order_release);
            }
            if (read == published) {
                std::this_thread::yield();
            }
        }
    });

    for (uint64_t sequence = 1; sequence <= kStressCount; ++sequence) {
        while (handle->output_parameter_write_sequence.load(std::memory_order_relaxed) -
                   handle->output_parameter_read_sequence.load(std::memory_order_acquire) >=
               kOutputParameterQueueCapacity) {
            std::this_thread::yield();
        }
        if (!publish_output_parameter_change(*handle, static_cast<ParamID>(sequence),
                                             static_cast<ParamValue>(sequence))) {
            valid.store(false, std::memory_order_release);
            break;
        }
    }
    producer_done.store(true, std::memory_order_release);
    consumer.join();
    const bool stress_ok = valid.load(std::memory_order_acquire) &&
                           consumed.load(std::memory_order_acquire) == kStressCount &&
                           handle->output_parameter_overflow_count.load(std::memory_order_acquire) == 0;
    delete handle;
    if (!stress_ok) {
        return 0;
    }

    auto* full = new FloatVst3Handle();
    for (uint64_t sequence = 1; sequence <= kOutputParameterQueueCapacity; ++sequence) {
        if (!publish_output_parameter_change(*full, static_cast<ParamID>(sequence),
                                             static_cast<ParamValue>(sequence))) {
            delete full;
            return 0;
        }
    }
    const bool rejected =
        !publish_output_parameter_change(*full, static_cast<ParamID>(kOutputParameterQueueCapacity + 1),
                                         static_cast<ParamValue>(kOutputParameterQueueCapacity + 1));
    const bool full_ok = rejected &&
                         full->output_parameter_write_sequence.load(std::memory_order_acquire) ==
                             kOutputParameterQueueCapacity &&
                         full->output_parameter_overflow_count.load(std::memory_order_acquire) == 1;
    delete full;
    return full_ok ? 1 : 0;
}

struct FloatVst3GestureProbe {
    struct Event {
        uint32_t kind;
        uint32_t parameter;
        double value;
        uint64_t gesture;
    };
    std::array<Event, 80> events {};
    size_t count {0};
};

static void float_vst3_gesture_probe_callback(void *context, uint32_t kind,
                                             uint32_t parameter, double value,
                                             uint64_t gesture) {
    auto *probe = static_cast<FloatVst3GestureProbe *>(context);
    if (probe->count < probe->events.size()) {
        probe->events[probe->count++] = {kind, parameter, value, gesture};
    }
}

// Test-only boundary probe for bare and overlapping controller edits.
int32_t float_vst3_test_editor_gesture_sequence() {
    FloatComponentHandler handler;
    FloatVst3GestureProbe probe {};
    handler.set_editor_event_sink(&probe, float_vst3_gesture_probe_callback);

    handler.performEdit(10, 0.1);
    handler.performEdit(10, 0.2);
    handler.beginEdit(20);
    handler.performEdit(20, 0.3);
    handler.performEdit(21, 0.4);
    handler.endEdit(20);
    handler.performEdit(20, 0.5);

    if (probe.count != 15) return 0;
    const auto is_synthetic_triplet = [&probe](size_t offset, uint32_t parameter,
                                              double value) {
        const auto &begin = probe.events[offset];
        const auto &perform = probe.events[offset + 1];
        const auto &end = probe.events[offset + 2];
        return begin.kind == 5 && perform.kind == 6 && end.kind == 7 &&
               begin.parameter == parameter && perform.parameter == parameter &&
               end.parameter == parameter && perform.value == value &&
               begin.gesture != 0 && begin.gesture == perform.gesture &&
               begin.gesture == end.gesture;
    };
    if (!is_synthetic_triplet(0, 10, 0.1) || !is_synthetic_triplet(3, 10, 0.2) ||
        !is_synthetic_triplet(8, 21, 0.4) || !is_synthetic_triplet(12, 20, 0.5)) return 0;

    const auto &explicit_begin = probe.events[6];
    const auto &explicit_perform = probe.events[7];
    const auto &explicit_end = probe.events[11];
    const bool result = explicit_begin.kind == 1 && explicit_begin.parameter == 20 &&
                        explicit_perform.kind == 2 && explicit_perform.parameter == 20 &&
                        explicit_end.kind == 3 && explicit_end.parameter == 20 &&
                        explicit_begin.gesture != 0 &&
                        explicit_begin.gesture == explicit_perform.gesture &&
                        explicit_begin.gesture == explicit_end.gesture &&
                        probe.events[0].gesture != probe.events[3].gesture;
    if (!result) return 0;

    FloatComponentHandler full_handler;
    FloatVst3GestureProbe full_probe {};
    full_handler.set_editor_event_sink(&full_probe, float_vst3_gesture_probe_callback);
    for (ParamID parameter = 100; parameter < 132; ++parameter) {
        full_handler.beginEdit(parameter);
    }
    full_handler.performEdit(200, 0.6);
    for (ParamID parameter = 100; parameter < 132; ++parameter) {
        full_handler.endEdit(parameter);
    }
    full_handler.beginEdit(200);
    full_handler.performEdit(200, 0.7);
    full_handler.endEdit(200);

    if (full_probe.count != 70) return 0;
    const auto &bare_begin = full_probe.events[32];
    const auto &bare_perform = full_probe.events[33];
    const auto &bare_end = full_probe.events[34];
    const auto &reused_begin = full_probe.events[67];
    const auto &reused_perform = full_probe.events[68];
    const auto &reused_end = full_probe.events[69];
    if (bare_begin.kind != 5 || bare_perform.kind != 6 || bare_end.kind != 7 ||
        bare_begin.parameter != 200 || bare_perform.parameter != 200 ||
        bare_end.parameter != 200 || bare_begin.gesture == 0 ||
        bare_begin.gesture != bare_perform.gesture || bare_begin.gesture != bare_end.gesture ||
        reused_begin.kind != 1 || reused_perform.kind != 2 || reused_end.kind != 3 ||
        reused_begin.parameter != 200 || reused_perform.parameter != 200 ||
        reused_end.parameter != 200 || reused_begin.gesture == 0 ||
        reused_begin.gesture != reused_perform.gesture ||
        reused_begin.gesture != reused_end.gesture ||
        bare_begin.gesture == reused_begin.gesture) return 0;
    for (size_t index = 0; index < 32; ++index) {
        if (full_probe.events[index].gesture == bare_begin.gesture) return 0;
    }
    FloatComponentHandler attributed_handler;
    FloatVst3GestureProbe attributed_probe {};
    attributed_handler.set_editor_event_sink(&attributed_probe, float_vst3_gesture_probe_callback);
    attributed_handler.begin_edit(20, false); // Animator, without a user input.
    attributed_handler.performEdit(20, 0.6);
    attributed_handler.begin_edit(21, true); // Genuine drag during animation.
    attributed_handler.performEdit(21, 0.7);
    attributed_handler.performEdit(20, 0.5);
    attributed_handler.endEdit(21);
    attributed_handler.restartComponent(kParamValuesChanged);
    if (attributed_probe.count != 7) return 0;
    const uint32_t expected_kinds[] = {8, 8, 1, 2, 8, 3, 8};
    for (size_t index = 0; index < 7; ++index) {
        if (attributed_probe.events[index].kind != expected_kinds[index]) return 0;
    }
    // A later real drag can take over the same animated parameter; it keeps
    // a new protected Begin/Perform/End instead of inheriting Animator's ID.
    attributed_handler.begin_edit(20, true);
    attributed_handler.performEdit(20, 0.9);
    attributed_handler.endEdit(20);
    if (attributed_probe.count != 10 || attributed_probe.events[7].kind != 1 ||
        attributed_probe.events[8].kind != 2 || attributed_probe.events[9].kind != 3 ||
        attributed_probe.events[7].gesture == attributed_probe.events[0].gesture) return 0;
    // Preset-sized bursts use real handler Begin/Perform/End decoding, not
    // preclassified fake transport events. Every slot must become reusable.
    for (ParamID parameter = 1000; parameter < 6000; ++parameter) {
        attributed_probe.count = 0;
        attributed_handler.begin_edit(parameter, false);
        attributed_handler.performEdit(parameter, 0.5);
        attributed_handler.endEdit(parameter);
        if (attributed_probe.count != 3) return 0;
        for (size_t index = 0; index < 3; ++index) {
            if (attributed_probe.events[index].kind != 8) return 0;
        }
    }
#if defined(FLOAT_VST3_WINDOWS)
    FloatComponentHandler input_handler;
    FloatVst3GestureProbe input_probe {};
    input_handler.set_editor_event_sink(&input_probe, float_vst3_gesture_probe_callback);
    input_handler.enable_native_input_attribution();
    float_vst3_editor_input_begin();
    input_handler.beginEdit(30); // User already dragging when vendor restarts.
    input_handler.restartComponent(kParamValuesChanged);
    input_handler.beginEdit(20); // Animator starts during this browser input.
    input_handler.performEdit(20, 0.5);
    input_handler.performEdit(30, 0.8);
    input_handler.endEdit(30);
    float_vst3_editor_input_end();
    const uint32_t input_kinds[] = {1, 8, 8, 8, 2, 3};
    if (input_probe.count != 6) return 0;
    for (size_t index = 0; index < 6; ++index) {
        if (input_probe.events[index].kind != input_kinds[index]) return 0;
    }
    float_vst3_editor_input_begin();
    input_handler.beginEdit(20); // A later user input can drag the same macro.
    input_handler.performEdit(20, 0.7);
    input_handler.endEdit(20);
    float_vst3_editor_input_end();
    if (input_probe.count != 9 || input_probe.events[6].kind != 1 ||
        input_probe.events[7].kind != 2 || input_probe.events[8].kind != 3) return 0;
    input_handler.restartComponent(kParamValuesChanged);
    // Simulate 30 Hz vendor-only frames indefinitely without waiting in tests.
    // No quiet frame or synthetic user End is needed to keep this classified.
    for (size_t frame = 0; frame < 3000; ++frame) {
        input_probe.count = 0;
        input_handler.performEdit(40, static_cast<double>(frame % 30) / 30.0);
        if (input_probe.count != 1 || input_probe.events[0].kind != 8) return 0;
    }
#endif
    return 1;
}

int32_t float_vst3_test_editor_echo_filter_scope() {
    if (!component_restore_echo_filter_scope()) return 0;
    // A controller may invalidate its parameters while synchronizing with the
    // processor. This must not publish an external edit that clears overrides.
    std::atomic<uint32_t> flags {0};
    FloatComponentHandler restoring(&flags), other;
    FloatVst3GestureProbe restored {}, unrelated {};
    restoring.set_editor_event_sink(&restored, float_vst3_gesture_probe_callback);
    other.set_editor_event_sink(&unrelated, float_vst3_gesture_probe_callback);
    struct Controller {
        FloatComponentHandler& owner;
        FloatComponentHandler& peer;
        tresult setComponentState(IBStream*) {
            owner.restartComponent(kParamValuesChanged);
            peer.restartComponent(kParamValuesChanged);
            return kNotImplemented;
        }
    } controller {restoring, other};
    if (restoring.restore_controller(&controller, nullptr) != kNotImplemented ||
        flags.load() != kParamValuesChanged || restored.count != 0 || unrelated.count != 1) return 0;
    restoring.restartComponent(kParamValuesChanged);
    if (restored.count != 1 || restored.events[0].kind != 8) return 0;

    FloatComponentHandler handler;
    FloatVst3GestureProbe probe {};
    handler.set_editor_event_sink(&probe, float_vst3_gesture_probe_callback);

    // A restore echo is only allowed to suppress the exact matching value for
    // one parameter. Gesture boundaries and edits to other parameters remain
    // visible to the sandbox consumer.
    handler.suppress_parameter_echo(40, 0.25);
    handler.beginEdit(40);
    handler.performEdit(40, 0.25);
    handler.endEdit(40);
    handler.performEdit(41, 0.75);

    if (probe.count != 5) return 0;
    const auto &begin = probe.events[0];
    const auto &end = probe.events[1];
    const auto &other_begin = probe.events[2];
    const auto &other_perform = probe.events[3];
    const auto &other_end = probe.events[4];
    if (!(begin.kind == 1 && begin.parameter == 40 && end.kind == 3 && end.parameter == 40 &&
          begin.gesture != 0 && begin.gesture == end.gesture && other_begin.kind == 5 &&
          other_begin.parameter == 41 && other_perform.kind == 6 &&
          other_perform.parameter == 41 && other_perform.value == 0.75 && other_end.kind == 7 &&
          other_end.parameter == 41 && other_begin.gesture == other_perform.gesture &&
          other_begin.gesture == other_end.gesture)) {
        return 0;
    }

    // Matching is one-shot; a later genuine edit to the same value is retained.
    handler.performEdit(40, 0.25);
    if (probe.count != 8 || probe.events[5].kind != 5 || probe.events[5].parameter != 40 ||
        probe.events[6].kind != 6 || probe.events[6].parameter != 40 ||
        probe.events[7].kind != 7 || probe.events[7].parameter != 40) {
        return 0;
    }

    // A controller that never echoes must not leave a filter able to swallow a
    // later genuine edit of the same parameter and value.
    handler.suppress_parameter_echo(42, 0.33);
    std::this_thread::sleep_for(std::chrono::milliseconds(550));
    handler.performEdit(42, 0.33);
    if (probe.count != 11 || probe.events[8].kind != 5 || probe.events[8].parameter != 42 ||
        probe.events[9].kind != 6 || probe.events[9].parameter != 42 ||
        probe.events[10].kind != 7 || probe.events[10].parameter != 42) return 0;

    // A different user value invalidates the pending restore echo. Returning
    // to the old restored value inside the same window must remain observable.
    handler.suppress_parameter_echo(43, 0.4);
    handler.performEdit(43, 0.2);
    handler.performEdit(43, 0.4);
    return probe.count == 17 && probe.events[11].kind == 5 && probe.events[11].parameter == 43 &&
                   probe.events[12].kind == 6 && probe.events[12].value == 0.2 &&
                   probe.events[14].kind == 5 && probe.events[14].parameter == 43 &&
                   probe.events[15].kind == 6 && probe.events[15].value == 0.4 &&
                   probe.events[16].kind == 7
               ? 1
               : 0;
}

int32_t float_vst3_test_duplicate_begin_converges() {
    FloatComponentHandler handler;
    FloatVst3GestureProbe probe {};
    handler.set_editor_event_sink(&probe, float_vst3_gesture_probe_callback);
    handler.beginEdit(55);
    handler.beginEdit(55);
    handler.performEdit(55, 0.5);
    handler.endEdit(55);
    if (probe.count != 3) return 0;
    const auto &first = probe.events[0];
    const auto &perform = probe.events[1];
    const auto &end = probe.events[2];
    return first.kind == 1 && perform.kind == 2 && end.kind == 3 && first.gesture != 0 &&
                   first.gesture == perform.gesture && first.gesture == end.gesture
               ? 1
               : 0;
}

int32_t float_vst3_restart_component(FloatVst3Handle* handle) {
    if (!handle) return 0;
    if (handle->processor && handle->processor_processing) {
        if (handle->processor->setProcessing(false) != kResultOk) return 0;
        handle->processor_processing = false;
    }
    if (handle->component && handle->component_active) {
        if (handle->component->setActive(false) != kResultOk) return 0;
        handle->component_active = false;
        if (handle->component->setActive(true) != kResultOk) return 0;
        handle->component_active = true;
    }
    if (handle->processor) {
        auto processing_result = handle->processor->setProcessing(true);
        if (processing_result != kResultOk && processing_result != kNotImplemented) return 0;
        handle->processor_processing = processing_result == kResultOk;
        handle->latency = handle->processor->getLatencySamples();
    }
    return 1;
}

void float_vst3_clear_parameter_changes(FloatVst3Handle* handle) {
    if (handle) {
        handle->input_params.clear();
    }
}

void float_vst3_add_parameter_change(FloatVst3Handle* handle, uint32_t param_id, int32_t sample_offset, double value) {
    if (handle) {
        handle->input_params.add_change(param_id, sample_offset, value);
    }
}

int32_t float_vst3_get_parameter_count(FloatVst3Handle* handle) {
    if (handle && handle->controller) {
        return handle->controller->getParameterCount();
    }
    return 0;
}

struct FloatVst3ParameterInfo {
    uint32_t id;
    char name[128];
    char title[128];
    char units[128];
    int32_t step_count;
    double default_value;
    int32_t flags;
};

void copy_tchar_to_utf8(const TChar* src, char* dst, size_t dst_len) {
    if (!src || !dst || dst_len == 0) return;
    std::string utf8;
    for (int i = 0; src[i] != 0 && i < 127; ++i) {
        uint32_t cp = src[i];
        if (cp < 0x80) {
            utf8.push_back(static_cast<char>(cp));
        } else if (cp < 0x800) {
            utf8.push_back(static_cast<char>(0xc0 | (cp >> 6)));
            utf8.push_back(static_cast<char>(0x80 | (cp & 0x3f)));
        } else if (cp < 0x10000) {
            utf8.push_back(static_cast<char>(0xe0 | (cp >> 12)));
            utf8.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3f)));
            utf8.push_back(static_cast<char>(0x80 | (cp & 0x3f)));
        } else {
            utf8.push_back(static_cast<char>(0xf0 | (cp >> 18)));
            utf8.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3f)));
            utf8.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3f)));
            utf8.push_back(static_cast<char>(0x80 | (cp & 0x3f)));
        }
    }
    size_t len = std::min(utf8.size(), dst_len - 1);
    std::memcpy(dst, utf8.data(), len);
    dst[len] = '\0';
}

int32_t float_vst3_get_parameter_info(FloatVst3Handle* handle, int32_t index, FloatVst3ParameterInfo* info) {
    if (!handle || !handle->controller || !info) {
        return 0;
    }
    ParameterInfo vst_info {};
    if (handle->controller->getParameterInfo(index, vst_info) != kResultOk) {
        return 0;
    }
    info->id = vst_info.id;
    copy_tchar_to_utf8(vst_info.title, info->title, sizeof(info->title));
    copy_tchar_to_utf8(vst_info.title, info->name, sizeof(info->name));
    copy_tchar_to_utf8(vst_info.units, info->units, sizeof(info->units));
    info->step_count = vst_info.stepCount;
    info->default_value = vst_info.defaultNormalizedValue;
    info->flags = vst_info.flags;
    return 1;
}

double float_vst3_plain_to_normalized(FloatVst3Handle* handle, uint32_t param_id, double plain) {
    if (handle && handle->controller) {
        return handle->controller->plainParamToNormalized(param_id, plain);
    }
    return plain;
}

double float_vst3_normalized_to_plain(FloatVst3Handle* handle, uint32_t param_id, double normalized) {
    if (handle && handle->controller) {
        return handle->controller->normalizedParamToPlain(param_id, normalized);
    }
    return normalized;
}

int32_t float_vst3_set_param(FloatVst3Handle* handle, uint32_t param_id, double normalized) {
    if (!handle) {
        return 0;
    }
    handle->last_gain = static_cast<float>(normalized);
    handle->input_params.add_change(param_id, 0, normalized);
    return 1;
}

int32_t float_vst3_restore_param(FloatVst3Handle* handle, uint32_t param_id, double normalized) {
    if (!handle || !std::isfinite(normalized)) {
        return 0;
    }
    normalized = std::clamp(normalized, 0.0, 1.0);
    handle->last_gain = static_cast<float>(normalized);
    handle->input_params.add_change(param_id, 0, normalized);
    return 1;
}

int32_t float_vst3_restore_controller_param(FloatVst3Handle* handle, uint32_t param_id,
                                             double normalized) {
    if (!handle || !handle->controller || !std::isfinite(normalized)) {
        return 0;
    }
    normalized = std::clamp(normalized, 0.0, 1.0);
    handle->handler.suppress_parameter_echo(param_id, normalized);
    const auto result = handle->controller->setParamNormalized(param_id, normalized);
    if (result != kResultOk) {
        handle->handler.discard_parameter_echo(param_id, normalized);
    }
    return result == kResultOk ? 1 : 0;
}

void float_vst3_clear_note_events(FloatVst3Handle* handle) {
    if (handle) handle->input_events.clear();
}

int32_t float_vst3_add_midi_event(FloatVst3Handle* handle, int32_t sample_offset,
                                  uint8_t status, uint8_t data1, uint8_t data2) {
    if (!handle || sample_offset < 0) return 0;
    const uint8_t message = status & 0xF0;
    const uint8_t channel = status & 0x0F;
    if (channel >= 16) return 0;
    CtrlNumber controller = 0;
    ParamValue value = 0.0;
    if (decode_midi_controller(status, data1, data2, controller, value)) {
        if (controller <= kCtrlProgramChange) {
            const ParamID parameter = handle->midi_mapping[channel][controller];
            if (parameter != kNoParamId) {
                handle->input_params.add_change(parameter, sample_offset, value);
                return 1;
            }
        }
        // A valid controller without an IMidiMapping target is ignored by this
        // VST3 instance, not a failed input-event enqueue. Other failures below
        // (including a full note-event list) must still abort the block.
        return 1;
    }
    if (message != 0x80 && message != 0x90) return 0;
    const auto pitch = data1 & 0x7F;
    auto& identity = handle->note_ids[channel][pitch];
    const bool attack = message == 0x90 && data2 != 0;
    // 20 generation bits + 4 channel bits + 7 pitch bits, never negative.
    const auto generation = (identity.generation + (attack && identity.released)) & 0xFFFFFu;
    const int32 note_id = handle->audio_input_buses == 0
        ? static_cast<int32>((generation << 11) | (channel << 7) | pitch)
        : pitch;
    Event event {};
    event.busIndex = 0;
    event.sampleOffset = sample_offset;
    event.ppqPosition = 0.0;
    event.flags = Event::kIsLive;
    if (attack) {
        event.type = Event::kNoteOnEvent;
        event.noteOn.channel = channel;
        event.noteOn.pitch = data1 & 0x7F;
        event.noteOn.tuning = 0.0f;
        event.noteOn.velocity = static_cast<float>(data2 & 0x7F) / 127.0f;
        event.noteOn.length = 0;
        event.noteOn.noteId = note_id;
    } else {
        event.type = Event::kNoteOffEvent;
        event.noteOff.channel = channel;
        event.noteOff.pitch = data1 & 0x7F;
        event.noteOff.tuning = 0.0f;
        event.noteOff.velocity = 0.0f;
        event.noteOff.noteId = note_id;
    }
    if (handle->input_events.addEvent(event) != kResultOk) return 0;
    if (handle->audio_input_buses == 0) identity = {generation, !attack};
    return 1;
}

int32_t float_vst3_decode_midi_controller(uint8_t status, uint8_t data1, uint8_t data2,
                                          int16_t* controller, double* normalized) {
    if (!controller || !normalized) return 0;
    CtrlNumber decoded_controller = 0;
    ParamValue decoded_value = 0.0;
    if (!decode_midi_controller(status, data1, data2, decoded_controller, decoded_value)) return 0;
    *controller = decoded_controller;
    *normalized = decoded_value;
    return 1;
}

int32_t float_vst3_set_transport_context(FloatVst3Handle* handle,
                                         const FloatVst3TransportContext* context) {
    if (!handle || !context) return 0;
    if (context->sample_rate > 0.0) {
        handle->context.sampleRate = context->sample_rate;
    }
    handle->context.tempo = context->tempo > 0.0 ? context->tempo : 120.0;
    handle->context.projectTimeSamples = context->project_time_samples;
    handle->context.projectTimeMusic = context->project_time_music;
    handle->context.barPositionMusic = context->bar_position_music;
    handle->context.cycleStartMusic = context->cycle_start_music;
    handle->context.cycleEndMusic = context->cycle_end_music;
    handle->context.timeSigNumerator = context->time_sig_numerator > 0 ? context->time_sig_numerator : 4;
    handle->context.timeSigDenominator = context->time_sig_denominator > 0 ? context->time_sig_denominator : 4;

    uint32_t state = ProcessContext::kSystemTimeValid;
    if (context->flags & 1) state |= ProcessContext::kPlaying;
    if (context->flags & 2) state |= ProcessContext::kRecording;
    if (context->flags & 4) state |= ProcessContext::kCycleActive | ProcessContext::kCycleValid;
    if (context->flags & 8) {
        state |= ProcessContext::kTempoValid | ProcessContext::kProjectTimeMusicValid |
                 ProcessContext::kBarPositionValid | ProcessContext::kTimeSigValid;
    }
    handle->context.state = state;
    return 1;
}

int32_t float_vst3_test_process_mode_contract() {
    for (const auto mode : {kRealtime, kOffline}) {
        ProcessSetup setup {};
        ProcessData data {};
        configure_process_mode(setup, mode);
        configure_process_mode(data, mode);
        if (setup.processMode != mode || data.processMode != mode ||
            setup.processMode != data.processMode) {
            return 0;
        }
    }
    return 1;
}

int32_t float_vst3_process_buses(FloatVst3Handle* handle, const FloatVst3InputBus* inputs,
                                 int32_t input_count, const FloatVst3OutputBus* outputs,
                                 int32_t output_count, int32_t frames) {
    if (!handle || frames < 0 || input_count != handle->audio_input_buses ||
        output_count != handle->audio_output_buses ||
        (input_count > 0 && !inputs) || (output_count > 0 && !outputs)) return 0;
    for (int32_t bus = 0; bus < input_count; ++bus) {
        if (inputs[bus].channels != handle->input_bus_info[bus].channels ||
            inputs[bus].channels < 1 || inputs[bus].channels > 2) return 0;
        auto& target = handle->input_buses[bus];
        auto& channels = handle->input_channels[bus];
        channels[0] = const_cast<float*>(inputs[bus].left);
        channels[1] = const_cast<float*>(inputs[bus].right);
        target.numChannels = inputs[bus].channels;
        target.channelBuffers32 = channels;
        target.silenceFlags = (channels[0] ? 0ULL : 1ULL) | (channels[1] ? 0ULL : 2ULL);
    }
    for (int32_t bus = 0; bus < output_count; ++bus) {
        if (outputs[bus].channels != handle->output_bus_info[bus].channels ||
            outputs[bus].channels < 1 || outputs[bus].channels > 2 || !outputs[bus].left ||
            (outputs[bus].channels == 2 && !outputs[bus].right)) return 0;
        auto& target = handle->output_buses[bus];
        auto& channels = handle->output_channels[bus];
        channels[0] = outputs[bus].left;
        channels[1] = outputs[bus].right;
        target.numChannels = outputs[bus].channels;
        target.channelBuffers32 = channels;
        target.silenceFlags = 0;
    }
    auto now = std::chrono::steady_clock::now().time_since_epoch();
    handle->context.systemTime = std::chrono::duration_cast<std::chrono::nanoseconds>(now).count();
    if (!(handle->context.state & ProcessContext::kProjectTimeMusicValid)) {
        handle->context.projectTimeSamples += frames;
        handle->context.state = ProcessContext::kPlaying | ProcessContext::kSystemTimeValid;
    }

    ProcessData data {};
    configure_process_mode(data, handle->process_mode);
    data.symbolicSampleSize = kSample32;
    data.numSamples = frames;
    data.numInputs = input_count;
    data.numOutputs = output_count;
    data.inputs = input_count > 0 ? handle->input_buses : nullptr;
    data.outputs = output_count > 0 ? handle->output_buses : nullptr;
    data.inputParameterChanges = &handle->input_params;
    data.outputParameterChanges = &handle->output_params;
    data.inputEvents = &handle->input_events;
    data.processContext = &handle->context;
    auto result = handle->processor->process(data);
    if (result == kResultOk) {
        // Output AudioBusBuffers are reused across calls. Honor per-channel
        // silence flags so a plug-in that leaves a flagged channel unwritten
        // cannot replay samples from the previous block.
        for (int32_t bus = 0; bus < output_count; ++bus) {
            auto& output = handle->output_buses[bus];
            for (int32_t channel = 0; channel < output.numChannels; ++channel) {
                if ((output.silenceFlags & (1ULL << channel)) == 0) continue;
                std::fill_n(output.channelBuffers32[channel], frames, 0.0f);
            }
        }
    }
    handle->input_params.clear();
    handle->input_events.clear();

    publish_output_parameter_changes(*handle);
    handle->output_params.clear();

    return result == kResultOk ? 1 : 0;
}

int32_t float_vst3_process(FloatVst3Handle* handle, const float* in_l, const float* in_r,
                           float* out_l, float* out_r, int32_t frames) {
    if (!handle || handle->audio_input_buses > 1 || handle->audio_output_buses > 1) return 0;
    if (handle->audio_output_buses != 1) return 0;
    const int32_t input_channels = handle->audio_input_buses
                                       ? handle->input_bus_info[0].channels
                                       : 0;
    const int32_t output_channels = handle->output_bus_info[0].channels;
    FloatVst3InputBus input {
        input_channels,
        in_l,
        input_channels == 2 ? in_r : nullptr,
    };
    FloatVst3OutputBus output {
        output_channels,
        out_l,
        output_channels == 2 ? out_r : nullptr,
    };
    const auto ok = float_vst3_process_buses(
        handle,
        handle->audio_input_buses ? &input : nullptr,
        handle->audio_input_buses,
        &output,
        handle->audio_output_buses,
        frames);
    if (ok == 1 && output_channels == 1 && out_r && out_l) {
        for (int32_t frame = 0; frame < frames; ++frame) out_r[frame] = out_l[frame];
    }
    return ok;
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

int32_t float_vst3_set_component_state(FloatVst3Handle*, const uint8_t*, size_t);
int32_t float_vst3_set_controller_state(FloatVst3Handle*, const uint8_t*, size_t);

int32_t float_vst3_set_state(FloatVst3Handle* handle, const uint8_t* bytes, size_t len) {
    if (float_vst3_set_component_state(handle, bytes, len) == 0) return 0;
    return !handle || !handle->controller || float_vst3_set_controller_state(handle, bytes, len) == 1;
}

int32_t float_vst3_set_component_state(FloatVst3Handle* handle, const uint8_t* bytes, size_t len) {
    if (!handle || !handle->component) return 0;
    auto* stream = new MemoryStateStream(bytes, len);
    const auto result = handle->handler.restore_component(handle->component, stream);
    stream->release();
    return result == kResultOk ? 1 : 0;
}

int32_t float_vst3_set_controller_state(FloatVst3Handle* handle, const uint8_t* bytes, size_t len) {
    if (!handle || !handle->controller) return 0;
    auto* stream = new MemoryStateStream(bytes, len);
    const auto result = handle->handler.restore_controller(handle->controller, stream);
    stream->release();
    // The SDK base controller and older JUCE controllers return NotImplemented.
    // Component state has already restored the processor; an optional controller
    // implementation must not turn that success into unavailable audio.
    return result == kResultOk || result == kNotImplemented ? 1 : 0;
}

void float_vst3_free_bytes(uint8_t* ptr) { std::free(ptr); }

IPlugView* float_vst3_view_create(FloatVst3Handle* handle) {
    if (!handle || !handle->controller) {
        return nullptr;
    }
    // IEditController::createView returns the IPlugView* directly (or null).
    IPlugView* view = handle->controller->createView(ViewType::kEditor);
    if (view) {
        return view;
    }
    return nullptr;
}

void float_vst3_view_destroy(IPlugView* view) {
    release_if(view);
}

int32_t float_vst3_view_get_size(IPlugView* view, int32_t* width, int32_t* height) {
    if (!view || !width || !height) return 0;
    ViewRect rect {};
    if (view->getSize(&rect) == kResultOk) {
        *width = rect.right - rect.left;
        *height = rect.bottom - rect.top;
        return 1;
    }
    return 0;
}

int32_t float_vst3_view_on_size(IPlugView* view, int32_t width, int32_t height) {
    if (!view) return 0;
    ViewRect rect {0, 0, width, height};
    return view->onSize(&rect) == kResultOk ? 1 : 0;
}

int32_t float_vst3_view_can_resize(IPlugView* view) {
    return view && view->canResize() == kResultTrue ? 1 : 0;
}

int32_t float_vst3_view_check_size_constraint(IPlugView* view, int32_t* width,
                                              int32_t* height) {
    if (!view || !width || !height || *width <= 0 || *height <= 0) return 0;
    ViewRect rect {0, 0, *width, *height};
    if (view->checkSizeConstraint(&rect) != kResultTrue) return 0;
    const auto constrained_width = static_cast<int64_t>(rect.right) - rect.left;
    const auto constrained_height = static_cast<int64_t>(rect.bottom) - rect.top;
    if (constrained_width <= 0 || constrained_height <= 0 ||
        constrained_width > kMaxNativeEditorDimension ||
        constrained_height > kMaxNativeEditorDimension) {
        return 0;
    }
    *width = static_cast<int32_t>(constrained_width);
    *height = static_cast<int32_t>(constrained_height);
    return 1;
}

int32_t float_vst3_view_set_content_scale_factor(IPlugView* view, float factor) {
    if (!view || !std::isfinite(factor) || factor <= 0.f) return 0;
    IPlugViewContentScaleSupport* scale_support = nullptr;
    if (view->queryInterface(IPlugViewContentScaleSupport::iid,
                             reinterpret_cast<void**>(&scale_support)) != kResultOk ||
        !scale_support) {
        // Distinguish optional-interface absence from an explicit acknowledgement.
        return 2;
    }
    const auto result = scale_support->setContentScaleFactor(factor);
    scale_support->release();
    return result == kResultTrue ? 1 : 0;
}

// Exercise the optional-interface ABI without loading a vendor or creating a GUI.
int32_t float_vst3_test_content_scale_negotiation() {
    class View final : public IPlugView, public IPlugViewContentScaleSupport {
    public:
        bool expose = false;
        tresult answer = kResultTrue;
        uint32 refs = 1;
        int calls = 0;
        tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
            if (!obj) return kInvalidArgument;
            *obj = nullptr;
            if (expose && FUnknownPrivate::iidEqual(iid, IPlugViewContentScaleSupport::iid)) {
                *obj = static_cast<IPlugViewContentScaleSupport*>(this);
                addRef();
                return kResultOk;
            }
            return kNoInterface;
        }
        uint32 PLUGIN_API addRef() override { return ++refs; }
        uint32 PLUGIN_API release() override { return --refs; }
        tresult PLUGIN_API setContentScaleFactor(float) override { ++calls; return answer; }
        tresult PLUGIN_API isPlatformTypeSupported(FIDString) override { return kResultTrue; }
        tresult PLUGIN_API attached(void*, FIDString) override { return kResultTrue; }
        tresult PLUGIN_API removed() override { return kResultTrue; }
        tresult PLUGIN_API onWheel(float) override { return kResultFalse; }
        tresult PLUGIN_API onKeyDown(char16, int16, int16) override { return kResultFalse; }
        tresult PLUGIN_API onKeyUp(char16, int16, int16) override { return kResultFalse; }
        tresult PLUGIN_API getSize(ViewRect*) override { return kNotImplemented; }
        tresult PLUGIN_API onSize(ViewRect*) override { return kResultTrue; }
        tresult PLUGIN_API onFocus(TBool) override { return kResultTrue; }
        tresult PLUGIN_API setFrame(IPlugFrame*) override { return kResultTrue; }
        tresult PLUGIN_API canResize() override { return kResultFalse; }
        tresult PLUGIN_API checkSizeConstraint(ViewRect*) override { return kResultFalse; }
    } view;
    if (float_vst3_view_set_content_scale_factor(&view, 1.5f) != 2 || view.calls != 0)
        return 0;
    view.expose = true;
    if (float_vst3_view_set_content_scale_factor(&view, 1.5f) != 1 || view.refs != 1)
        return 0;
    for (const auto result : {kResultFalse, kNotImplemented, kInternalError}) {
        view.answer = result;
        if (float_vst3_view_set_content_scale_factor(&view, 1.5f) != 0 || view.refs != 1)
            return 0;
    }
    const auto calls = view.calls;
    for (const auto factor : {0.f, -1.f, std::numeric_limits<float>::infinity(),
                             std::numeric_limits<float>::quiet_NaN()}) {
        if (float_vst3_view_set_content_scale_factor(&view, factor) != 0 || view.calls != calls)
            return 0;
    }
    return float_vst3_view_set_content_scale_factor(nullptr, 1.5f) == 0 ? 1 : 0;
}

int32_t float_vst3_view_attached_native(IPlugView* view, void* parent, const char* platform_type) {
    if (!view) return 0;
    FIDString type = kPlatformTypeHWND;
    if (platform_type && std::strcmp(platform_type, "NSView") == 0) {
        type = kPlatformTypeNSView;
    } else if (platform_type && std::strcmp(platform_type, "UIView") == 0) {
        type = kPlatformTypeUIView;
    }
    // Do not hand a platform handle to a view that explicitly rejects this
    // native embedding API. Some vendor views assume attached() is only called
    // after this capability check and may initialize platform resources there.
    if (view->isPlatformTypeSupported(type) != kResultTrue) return 2;
    return view->attached(parent, type) == kResultOk ? 1 : 0;
}

int32_t float_vst3_test_platform_support_precedes_attach() {
    class View final : public IPlugView {
    public:
        tresult support_result = kResultFalse;
        int support_calls = 0;
        int attached_calls = 0;
        uint32 refs = 1;
        tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
            if (!obj) return kInvalidArgument;
            *obj = nullptr;
            if (FUnknownPrivate::iidEqual(iid, IPlugView::iid) ||
                FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
                *obj = static_cast<IPlugView*>(this);
                addRef();
                return kResultOk;
            }
            return kNoInterface;
        }
        uint32 PLUGIN_API addRef() override { return ++refs; }
        uint32 PLUGIN_API release() override { return --refs; }
        tresult PLUGIN_API isPlatformTypeSupported(FIDString) override {
            ++support_calls;
            return support_result;
        }
        tresult PLUGIN_API attached(void*, FIDString) override {
            ++attached_calls;
            return kResultOk;
        }
        tresult PLUGIN_API removed() override { return kResultOk; }
        tresult PLUGIN_API onWheel(float) override { return kResultFalse; }
        tresult PLUGIN_API onKeyDown(char16, int16, int16) override { return kResultFalse; }
        tresult PLUGIN_API onKeyUp(char16, int16, int16) override { return kResultFalse; }
        tresult PLUGIN_API getSize(ViewRect*) override { return kNotImplemented; }
        tresult PLUGIN_API onSize(ViewRect*) override { return kResultOk; }
        tresult PLUGIN_API onFocus(TBool) override { return kResultOk; }
        tresult PLUGIN_API setFrame(IPlugFrame*) override { return kResultOk; }
        tresult PLUGIN_API canResize() override { return kResultFalse; }
        tresult PLUGIN_API checkSizeConstraint(ViewRect*) override { return kResultFalse; }
    } view;

    if (float_vst3_view_attached_native(&view, nullptr, "NSView") != 2 ||
        view.support_calls != 1 || view.attached_calls != 0 || view.refs != 1) {
        return 0;
    }
    view.support_result = kResultTrue;
    if (float_vst3_view_attached_native(&view, nullptr, "NSView") != 1 ||
        view.support_calls != 2 || view.attached_calls != 1 || view.refs != 1) {
        return 0;
    }
    view.support_result = kNotImplemented;
    return float_vst3_view_attached_native(&view, nullptr, "NSView") == 2 &&
                   view.support_calls == 3 && view.attached_calls == 1 && view.refs == 1
               ? 1
               : 0;
}

int32_t float_vst3_view_removed(IPlugView* view) {
    if (!view) return 0;
    return view->removed() == kResultOk ? 1 : 0;
}

void* float_vst3_editor_frame_create(IPlugView* view, void* context,
                                     FloatVst3ResizeViewCallback callback) {
    if (!context || !view || !callback) return nullptr;
    return new FloatVst3EditorFrame(context, view, callback);
}

void float_vst3_editor_frame_deactivate(void* raw) {
    if (!raw) return;
    static_cast<FloatVst3EditorFrame*>(raw)->deactivate();
}

void float_vst3_editor_frame_release(void* raw) {
    if (!raw) return;
    static_cast<FloatVst3EditorFrame*>(raw)->release();
}

int32_t float_vst3_view_set_frame(IPlugView* view, void* frame) {
    if (!view) return 0;
    return view->setFrame(static_cast<FloatVst3EditorFrame*>(frame)) == kResultOk ? 1 : 0;
}

#if defined(FLOAT_VST3_WINDOWS)
// Ends the process without DLL_PROCESS_DETACH or CRT teardown; see
// `float_vst3::terminate_without_teardown`.
void float_vst3_terminate_process(int32_t code) {
    TerminateProcess(GetCurrentProcess(), static_cast<UINT>(code));
}
#endif

} // extern "C"

#include "activation_midi_tests.h"
