#pragma once

#include <cstddef>
#include <map>
#include <string>
#include <vector>

namespace ddea::control {

enum class FieldType { f32, f64, i32, u8, boolean };

struct PortSpec {
    std::string id;
    FieldType type;
    std::size_t width;
    bool operator==(const PortSpec&) const = default;
};

struct CBlockPorts {
    std::vector<PortSpec> inputs, outputs;
};

struct FieldLayout {
    PortSpec port;
    std::size_t offset, size, alignment; // bytes; size includes all array elements
    bool operator==(const FieldLayout&) const = default;
};

struct StructLayout {
    std::vector<FieldLayout> fields;
    std::size_t size{}, alignment{1};
};

struct CBlockDescriptor {
    unsigned abi_version;
    std::string platform, calling_convention;
    StructLayout inputs, outputs;
};

CBlockDescriptor describe(const CBlockPorts& ports);

// Trusted in-memory stand-ins for the C entry points. Buffers are borrowed only
// for the call; use memcpy to transfer native, trivially copyable records.
struct CCallbacks {
    void (*step)(double t, double dt, const void* u, void* y, void* s, const void* p){};
    void (*init)(void* s, const void* p, void* y){};
    void (*terminate)(void* s, const void* p) noexcept{};
    std::size_t state_size{}, parameter_size{};
    bool reentrant{}; // opt in only after verifying independent instances
};

using PortValues = std::map<std::string, std::vector<double>>;

class CBlock {
public:
    CBlock(const CBlockPorts& ports, const CBlockDescriptor& actual, CCallbacks callbacks,
           std::vector<std::byte> parameters = {});
    ~CBlock();
    CBlock(const CBlock&) = delete;
    CBlock& operator=(const CBlock&) = delete;

    void reset();
    // Accepted triggers only. The caller controls when the result is published.
    PortValues step(double t, double dt, const PortValues& inputs);
    PortValues outputs() const;

private:
    CBlockDescriptor descriptor_;
    CCallbacks callbacks_;
    std::vector<std::byte> parameters_, state_, output_;
};

} // namespace ddea::control
