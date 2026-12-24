#include <ddea/control/cblock.hpp>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <limits>
#include <mutex>
#include <set>
#include <stdexcept>
#include <type_traits>
#include <utility>

namespace ddea::control {
namespace {

using Bytes = std::vector<std::byte>;

template<class F>
void scalar(FieldType type, F visit) {
    switch (type) {
    case FieldType::f32: return visit(float{});
    case FieldType::f64: return visit(double{});
    case FieldType::i32: return visit(std::int32_t{});
    case FieldType::u8:
    case FieldType::boolean: return visit(std::uint8_t{});
    }
    throw std::invalid_argument("unknown C field type");
}

std::size_t align_up(std::size_t size, std::size_t alignment) {
    const auto padding = (alignment - size % alignment) % alignment;
    if (padding > Bytes{}.max_size() - size) throw std::invalid_argument("C layout overflow");
    return size + padding;
}

StructLayout layout(const std::vector<PortSpec>& ports, std::set<std::string>& ids) {
    StructLayout result;
    for (const auto& p : ports) {
        if (!p.width || p.id.find_first_not_of(" \t\r\n") == std::string::npos ||
            p.id.find('\0') != std::string::npos || !ids.insert(p.id).second)
            throw std::invalid_argument("invalid or duplicate C port: " + p.id);
        scalar(p.type, [&]<class T>(T) {
            const auto offset = align_up(result.size, alignof(T));
            if (p.width > (Bytes{}.max_size() - offset) / sizeof(T))
                throw std::invalid_argument("C array too large: " + p.id);
            result.fields.push_back({p, offset, p.width * sizeof(T), alignof(T)});
            result.alignment = std::max(result.alignment, alignof(T));
            result.size = offset + p.width * sizeof(T);
        });
    }
    result.size = align_up(result.size, result.alignment);
    return result;
}

void verify(const StructLayout& expected, const StructLayout& actual, const std::string& direction) {
    if (expected.size != actual.size || expected.alignment != actual.alignment ||
        expected.fields.size() != actual.fields.size())
        throw std::invalid_argument("C ABI layout mismatch: " + direction);
    for (std::size_t i = 0; i < expected.fields.size(); ++i)
        if (expected.fields[i] != actual.fields[i])
            throw std::invalid_argument("C ABI field mismatch: " + direction + "." + expected.fields[i].port.id);
}

Bytes encode(const StructLayout& layout, const PortValues& values) {
    if (layout.fields.size() != values.size()) throw std::invalid_argument("wrong C input count");
    Bytes bytes(layout.size);
    for (const auto& [p, offset, size, alignment] : layout.fields) {
        const auto it = values.find(p.id);
        if (it == values.end() || it->second.size() != p.width)
            throw std::invalid_argument("missing or wrong width C input: " + p.id);
        scalar(p.type, [&]<class T>(T) {
            for (std::size_t i = 0; i < p.width; ++i) {
                const double x = it->second[i];
                if (!std::isfinite(x) || x < std::numeric_limits<T>::lowest() || x > std::numeric_limits<T>::max() ||
                    (std::is_integral_v<T> && x != std::trunc(x)) || (p.type == FieldType::boolean && x > 1))
                    throw std::invalid_argument("invalid C input value: " + p.id);
                const T value = static_cast<T>(x);
                std::memcpy(bytes.data() + offset + i * sizeof(T), &value, sizeof(T));
            }
        });
    }
    return bytes;
}

PortValues decode(const StructLayout& layout, const Bytes& bytes) {
    PortValues values;
    for (const auto& [p, offset, size, alignment] : layout.fields) {
        auto& field = values[p.id];
        scalar(p.type, [&]<class T>(T value) {
            for (std::size_t i = 0; i < p.width; ++i) {
                std::memcpy(&value, bytes.data() + offset + i * sizeof(T), sizeof(T));
                if (!std::isfinite(value) || (p.type == FieldType::boolean && value > 1))
                    throw std::invalid_argument("invalid C output value: " + p.id);
                field.push_back(value);
            }
        });
    }
    return values;
}

// Independently constructed wrappers can still address the same firmware globals.
void register_entry(const CCallbacks& cb, bool acquire) {
    static std::mutex mutex;
    static std::map<decltype(cb.step), std::size_t> live; // zero means exclusive
    std::lock_guard lock(mutex);
    auto it = live.find(cb.step);
    if (!acquire) {
        if (it->second <= 1) live.erase(it);
        else --it->second;
    } else if (it == live.end()) {
        live.emplace(cb.step, cb.reentrant ? 1 : 0);
    } else if (!it->second || !cb.reentrant) {
        throw std::invalid_argument("non-reentrant C module already in use");
    } else {
        ++it->second;
    }
}

} // namespace

CBlockDescriptor describe(const CBlockPorts& ports) {
#if defined(_WIN32)
    std::string platform = "windows";
#elif defined(__APPLE__)
    std::string platform = "darwin";
#elif defined(__linux__)
    std::string platform = "linux";
#else
    std::string platform = "unknown";
#endif
#if defined(_M_X64) || defined(__x86_64__)
    platform += "-x64";
#elif defined(_M_ARM64) || defined(__aarch64__)
    platform += "-arm64";
#else
    platform += "-" + std::to_string(8 * sizeof(void*));
#endif
    std::set<std::string> ids;
    return {1, platform, "cdecl", layout(ports.inputs, ids), layout(ports.outputs, ids)};
}

CBlock::CBlock(const CBlockPorts& ports, const CBlockDescriptor& actual, CCallbacks callbacks, Bytes parameters)
    : descriptor_(describe(ports)), callbacks_(callbacks), parameters_(std::move(parameters)) {
    if (descriptor_.abi_version != actual.abi_version || descriptor_.platform != actual.platform ||
        descriptor_.calling_convention != actual.calling_convention)
        throw std::invalid_argument("C ABI version, platform or calling convention mismatch");
    verify(descriptor_.inputs, actual.inputs, "inputs");
    verify(descriptor_.outputs, actual.outputs, "outputs");
    if (!callbacks_.step || callbacks_.parameter_size != parameters_.size())
        throw std::invalid_argument("missing C step or wrong parameter size");
    register_entry(callbacks_, true);
    try {
        reset();
    } catch (...) {
        register_entry(callbacks_, false);
        throw;
    }
}

CBlock::~CBlock() {
    if (callbacks_.terminate) callbacks_.terminate(state_.data(), parameters_.data());
    register_entry(callbacks_, false);
}

void CBlock::reset() {
    Bytes state(callbacks_.state_size), output(descriptor_.outputs.size);
    if (callbacks_.init) callbacks_.init(state.data(), parameters_.data(), output.data());
    decode(descriptor_.outputs, output);
    state_.swap(state);
    output_.swap(output);
}

PortValues CBlock::step(double t, double dt, const PortValues& inputs) {
    if (!std::isfinite(t) || !std::isfinite(dt) || dt < 0) throw std::invalid_argument("invalid C step time");
    const auto input = encode(descriptor_.inputs, inputs);
    auto state = state_, output = output_;
    callbacks_.step(t, dt, input.data(), output.data(), state.data(), parameters_.data());
    auto values = decode(descriptor_.outputs, output);
    state_.swap(state);
    output_.swap(output);
    return values;
}

PortValues CBlock::outputs() const { return decode(descriptor_.outputs, output_); }

} // namespace ddea::control
