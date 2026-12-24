#include <ddea/app/waveform.hpp>

#include <algorithm>
#include <array>
#include <cmath>
#include <tuple>

namespace ddea::app {
namespace {

constexpr std::array<std::string_view, 33> kCanonicalSiUnits{
    "1",   "m",   "kg",  "s",   "A",   "K",   "mol", "cd",  "rad", "sr",  "Hz",
    "N",   "Pa",  "J",   "W",   "C",   "V",   "F",   "ohm", "S",   "Wb",  "T",
    "H",   "°C",  "lm",  "lx",  "Bq",  "Gy",  "Sv",  "kat", "rad/s", "m/s", "N*m",
};

template <typename T>
int cmp_val(const T& a, const T& b) noexcept {
    if (a < b) return -1;
    if (b < a) return 1;
    return 0;
}

int compare_tail_fields(const EventKey& a, const EventKey& b) noexcept {
    if (const int c = cmp_val(a.microstep, b.microstep); c != 0) return c;
    if (const int c = cmp_val(a.priority, b.priority); c != 0) return c;
    if (const int c = cmp_val(a.stable_id, b.stable_id); c != 0) return c;
    return cmp_val(a.sequence, b.sequence);
}

} // namespace

const SignalSeries* WaveformDataset::find_signal(std::string_view id) const noexcept {
    for (const auto& s : signals) {
        if (s.descriptor.id == id) return &s;
    }
    return nullptr;
}

std::string_view to_string(SampleSide side) noexcept {
    switch (side) {
    case SampleSide::Continuous: return "continuous";
    case SampleSide::Left: return "left";
    case SampleSide::Right: return "right";
    }
    return "continuous";
}

bool parse_sample_side(std::string_view text, SampleSide& out) noexcept {
    if (text == "continuous") {
        out = SampleSide::Continuous;
        return true;
    }
    if (text == "left") {
        out = SampleSide::Left;
        return true;
    }
    if (text == "right") {
        out = SampleSide::Right;
        return true;
    }
    return false;
}

std::string_view to_string(SignalQuantity quantity) noexcept {
    switch (quantity) {
    case SignalQuantity::Voltage: return "voltage";
    case SignalQuantity::Current: return "current";
    case SignalQuantity::Dimensionless: return "dimensionless";
    case SignalQuantity::Power: return "power";
    case SignalQuantity::Energy: return "energy";
    case SignalQuantity::Frequency: return "frequency";
    case SignalQuantity::Time: return "time";
    case SignalQuantity::Logic: return "logic";
    case SignalQuantity::Register: return "register";
    case SignalQuantity::Other: return "other";
    }
    return "other";
}

bool parse_signal_quantity(std::string_view text, SignalQuantity& out) noexcept {
    if (text == "voltage") { out = SignalQuantity::Voltage; return true; }
    if (text == "current") { out = SignalQuantity::Current; return true; }
    if (text == "dimensionless") { out = SignalQuantity::Dimensionless; return true; }
    if (text == "power") { out = SignalQuantity::Power; return true; }
    if (text == "energy") { out = SignalQuantity::Energy; return true; }
    if (text == "frequency") { out = SignalQuantity::Frequency; return true; }
    if (text == "time") { out = SignalQuantity::Time; return true; }
    if (text == "logic") { out = SignalQuantity::Logic; return true; }
    if (text == "register") { out = SignalQuantity::Register; return true; }
    if (text == "other") { out = SignalQuantity::Other; return true; }
    return false;
}

std::string normalize_si_unit(std::string_view unit) {
    if (unit == "\xCE\xA9" || unit == "Ohm") { // "Ω" or "Ohm"
        return "ohm";
    }
    return std::string(unit);
}

bool is_canonical_si_unit(std::string_view canonical_unit) noexcept {
    return std::ranges::find(kCanonicalSiUnits, canonical_unit) != kCanonicalSiUnits.end();
}

bool is_quantity_unit_compatible(SignalQuantity quantity, std::string_view canonical_unit) noexcept {
    switch (quantity) {
    case SignalQuantity::Voltage:
        return canonical_unit == "V";
    case SignalQuantity::Current:
        return canonical_unit == "A";
    case SignalQuantity::Power:
        return canonical_unit == "W";
    case SignalQuantity::Energy:
        return canonical_unit == "J";
    case SignalQuantity::Time:
        return canonical_unit == "s";
    case SignalQuantity::Frequency:
        return canonical_unit == "Hz" || canonical_unit == "rad/s";
    case SignalQuantity::Dimensionless:
    case SignalQuantity::Logic:
    case SignalQuantity::Register:
        return canonical_unit == "1";
    case SignalQuantity::Other:
        return is_canonical_si_unit(canonical_unit);
    }
    return false;
}

bool is_valid_signal_kind(std::string_view kind) noexcept {
    return kind == "analog" || kind == "discrete" || kind == "register";
}

int compare_same_timescale(const EventKey& a, const EventKey& b) noexcept {
    if (const int c = cmp_val(a.tick, b.tick); c != 0) return c;
    return compare_tail_fields(a, b);
}

int compare_physical_time(const EventKey& a, const EventKey& b, double time_tol) noexcept {
    const double diff = a.time_s - b.time_s;
    if (std::abs(diff) > time_tol) {
        return diff < 0.0 ? -1 : 1;
    }
    return compare_tail_fields(a, b);
}

nlohmann::json to_json(const Timescale& ts) {
    return {
        {"timeUnit", ts.time_unit},
        {"tickSeconds", ts.tick_seconds},
        {"epochSeconds", ts.epoch_seconds},
    };
}

nlohmann::json to_json(const SignalDescriptor& desc) {
    return {
        {"id", desc.id},
        {"name", desc.name},
        {"quantity", to_string(desc.quantity)},
        {"unit", desc.unit},
        {"kind", desc.kind},
    };
}

nlohmann::json to_json(const WaveformSample& sample) {
    return {
        {"time", sample.time},
        {"side", to_string(sample.side)},
        {"value", sample.value},
    };
}

nlohmann::json to_json(const DiscreteEventRecord& ev) {
    nlohmann::json obj{
        {"time", ev.key.time_s},
        {"tick", ev.key.tick},
        {"microstep", ev.key.microstep},
        {"priority", ev.key.priority},
        {"stableId", ev.key.stable_id},
        {"sequence", ev.key.sequence},
    };
    if (!ev.source.empty()) {
        obj["source"] = ev.source;
    }
    if (!ev.registers.empty()) {
        nlohmann::json regs = nlohmann::json::object();
        for (const auto& [k, v] : ev.registers) regs[k] = v;
        obj["registers"] = std::move(regs);
    }
    if (!ev.state_changes.empty()) {
        nlohmann::json sc = nlohmann::json::object();
        for (const auto& [k, v] : ev.state_changes) sc[k] = v;
        obj["stateChanges"] = std::move(sc);
    }
    return obj;
}

nlohmann::json to_json(const AnalyticalReference& ref) {
    nlohmann::json obj{
        {"curveType", ref.curve_type},
        {"windowStart", ref.window_start},
        {"windowEnd", ref.window_end},
    };
    if (!ref.expected_mean.empty()) {
        nlohmann::json m = nlohmann::json::object();
        for (const auto& [k, v] : ref.expected_mean) m[k] = v;
        obj["expectedMean"] = std::move(m);
    }
    if (!ref.expected_rms.empty()) {
        nlohmann::json r = nlohmann::json::object();
        for (const auto& [k, v] : ref.expected_rms) r[k] = v;
        obj["expectedRms"] = std::move(r);
    }
    if (!ref.params.empty()) {
        nlohmann::json p = nlohmann::json::object();
        for (const auto& [k, v] : ref.params) p[k] = v;
        obj["params"] = std::move(p);
    }
    return obj;
}

} // namespace ddea::app
