#include "controller.hpp"

#include <ddea/control/channel.hpp>
#include <ddea/control/pi.hpp>

#include <stdexcept>

#ifdef DDEA_G1_NATIVE
#include "firmware.h"
#include <ddea/control/cblock.hpp>
#include <ddea/platform/project.hpp>

#define NOMINMAX
#include <windows.h>

#include <bit>
#include <filesystem>
#include <string>
#include <type_traits>
#endif

namespace ddea::g1 {
#ifdef DDEA_G1_NATIVE
extern const char firmware_sha256[];
#endif

namespace {
using namespace ddea::control;
constexpr double tick_seconds = 1e-7;
constexpr Tick period = 100;

#ifdef DDEA_G1_NATIVE
using Module = std::unique_ptr<std::remove_pointer_t<HMODULE>, decltype(&FreeLibrary)>;

Module load_firmware() {
    std::wstring path(32768, L'\0');
    const auto size = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
    if (!size || size >= path.size()) throw std::runtime_error("Cannot locate G1 worker");
    path.resize(size);
    const std::filesystem::path worker(path);
    constexpr char name[] = "ddea_g1_firmware.dll";
    const auto dll = worker.parent_path() / name;

    // No path or approval comes from a project. Pin this exact file against
    // writes/deletes through P2's resource verification and the Windows load.
    const auto file = CreateFileW(dll.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                                  OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (file == INVALID_HANDLE_VALUE) throw std::runtime_error("Cannot pin G1 firmware");
    std::unique_ptr<void, decltype(&CloseHandle)> pin(file, CloseHandle);
    platform::Diagnostics errors;
    const auto resources = platform::Json::array({{{"relativePath", name},
                                                   {"sha256", std::string(firmware_sha256)}}});
    platform::lock_project({worker, {{"resources", resources}}}, errors);
    if (!errors.empty()) throw std::runtime_error("G1 firmware rejected: " + errors.front().message);

    Module module(LoadLibraryExW(dll.c_str(), nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32), FreeLibrary);
    if (!module) throw std::runtime_error("Cannot load G1 firmware");
    return module;
}

StructLayout record(const char* id, const G1Record& c) {
    return {{{{id, FieldType::f64, 1}, c.offset, c.scalar_size, c.scalar_alignment}}, c.size, c.alignment};
}

struct Firmware {
    Module module = load_firmware(); // Outlives all CBlock callbacks.
    std::unique_ptr<CBlock> block;

    Firmware() {
        const auto* abi = reinterpret_cast<const G1Descriptor*>(GetProcAddress(module.get(), "g1_descriptor"));
        const auto step = GetProcAddress(module.get(), "g1_step");
        const auto init = GetProcAddress(module.get(), "g1_init");
        if (!abi || !step || !init || abi->state_size != sizeof(double))
            throw std::runtime_error("Invalid G1 firmware exports or state size");
        const CBlockPorts ports{{{"vout", FieldType::f64, 1}}, {{"duty", FieldType::f64, 1}}};
        const CBlockDescriptor actual{abi->version, abi->platform, abi->convention,
                                     record("vout", abi->input), record("duty", abi->output)};
        const CCallbacks callbacks{std::bit_cast<decltype(CCallbacks::step)>(step),
                                   std::bit_cast<decltype(CCallbacks::init)>(init),
                                   nullptr, abi->state_size, 0, true};
        block = std::make_unique<CBlock>(ports, actual, callbacks);
    }
};
#endif

Isr::Callback make_pi(bool native) {
    if (!native) {
        return [pi = DiscretePi({0.01, 10, 0.5, 0.05, 0.95})](double, double dt, double v) mutable {
            return pi.step(12, v, dt).duty;
        };
    }
#ifdef DDEA_G1_NATIVE
    return [fw = std::make_shared<Firmware>()](double t, double dt, double v) {
        return fw->block->step(t, dt, {{"vout", {v}}}).at("duty").at(0);
    };
#else
    throw std::runtime_error("Native G1 firmware requires Windows x64 MSVC");
#endif
}
} // namespace

struct Controller::Impl {
    bool inject_rejected;
    double duty = 0.5;
    std::uint64_t calls = 0;
    ControlChannel channel;

    Impl(bool hardware, bool native, bool reject, Tick dead_ticks)
        : inject_rejected(reject),
          channel({"buck/pi/ready", tick_seconds, {!hardware, 1, 2, 0, 24, 12},
                   period, period / 2, dead_ticks, 8},
                  [this, pi = make_pi(native)](double t, double dt, double v) {
                      ++calls;
                      return pi(t, dt, v);
                  }) {}
};

Controller::Controller(bool hardware, bool native_firmware, bool inject_rejected, std::uint64_t dead_ticks)
    : impl_(std::make_unique<Impl>(hardware, native_firmware, inject_rejected, dead_ticks)) {}

Controller::~Controller() = default;

ControlOutput Controller::step(std::uint64_t tick, double vout, bool fault) {
    auto& state = *impl_;
    if (state.inject_rejected) {
        const auto before = state.calls;
        if (state.channel.step(tick, {0, 0, true}, TimeDecision::rejected) || state.calls != before)
            throw std::logic_error("Rejected G1 tick advanced control");
    }
    const auto frame = state.channel.step(tick, {vout, vout, fault}, TimeDecision::accepted).value();
    const auto& [adc, isr, pwm] = frame;
    if (isr.write) state.duty = *isr.write;
    return {pwm.high, pwm.low, state.duty, pwm.active, pwm.shadow, adc.latched, adc.ready,
            isr.write.has_value()};
}

std::uint64_t Controller::calls() const { return impl_->calls; }

} // namespace ddea::g1
