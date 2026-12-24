#pragma once

#include "firmware.h"
#include <ddea/control/cblock.hpp>

#include <stdexcept>

namespace g1 {

class Firmware {
    static ddea::control::StructLayout layout(const G1Layout& c) {
        using namespace ddea::control;
        StructLayout result{{}, c.size, c.alignment};
        for (std::size_t i = 0; i < c.count; ++i) {
            const auto& f = c.fields[i];
            if (f.type != G1_F64 && f.type != G1_U8) throw std::invalid_argument("unknown G1 scalar");
            const auto type = f.type == G1_F64 ? FieldType::f64 : FieldType::u8;
            result.fields.push_back({{f.id, type, 1}, f.offset, f.size, f.alignment});
        }
        return result;
    }

    ddea::control::CBlock block_;

public:
    static ddea::control::CBlockPorts ports() {
        using enum ddea::control::FieldType;
        return {{{"vout", f64, 1}}, {{"duty", f64, 1}, {"integral", f64, 1}, {"frozen", u8, 1}}};
    }

    static ddea::control::CBlockDescriptor descriptor() {
        const auto& c = g1_firmware_abi;
        return {c.version, c.platform, c.calling_convention, layout(c.inputs), layout(c.outputs)};
    }

    explicit Firmware(const ddea::control::CBlockPorts& requested = ports())
        : block_(requested, descriptor(), {g1_step, g1_init, nullptr, g1_firmware_abi.state_size, 0, true}) {}

    double step(double t, double dt, double voltage) {
        return block_.step(t, dt, {{"vout", {voltage}}}).at("duty").at(0);
    }
    void reset() { block_.reset(); }
    ddea::control::PortValues outputs() const { return block_.outputs(); }
};

} // namespace g1
