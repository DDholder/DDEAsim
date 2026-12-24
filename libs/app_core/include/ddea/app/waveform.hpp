#pragma once

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::app {

enum class SampleSide {
    Continuous,
    Left,
    Right,
};

enum class SignalQuantity {
    Voltage,
    Current,
    Dimensionless,
    Power,
    Energy,
    Frequency,
    Time,
    Logic,
    Register,
    Other,
};

struct Timescale {
    std::string time_unit = "s";
    double tick_seconds = 1e-8;
    double epoch_seconds = 0.0;
};

struct SignalDescriptor {
    std::string id;
    std::string name;
    SignalQuantity quantity = SignalQuantity::Dimensionless;
    std::string unit = "1";
    std::string kind = "analog"; // "analog" | "discrete" | "register"
};

struct WaveformSample {
    double time{};
    SampleSide side = SampleSide::Continuous;
    double value{};
};

struct SignalSeries {
    SignalDescriptor descriptor;
    std::vector<WaveformSample> samples;
};

struct EventKey {
    double time_s{};
    std::uint64_t tick{};
    std::uint32_t microstep{};
    std::uint32_t priority{};
    std::string stable_id;
    std::uint64_t sequence{};
};

struct DiscreteEventRecord {
    EventKey key;
    std::string source;
    std::map<std::string, nlohmann::json> registers;
    std::map<std::string, nlohmann::json> state_changes;
};

struct AnalyticalReference {
    std::string curve_type; // "rc_discharge" | "rl_step" | "custom_piecewise"
    double window_start{};
    double window_end{};
    std::map<std::string, double> expected_mean;
    std::map<std::string, double> expected_rms;
    std::map<std::string, double> params;
};

struct WaveformDataset {
    std::string schema_version = "1.0";
    std::string fixture_id;
    Timescale timescale;
    std::vector<SignalSeries> signals;
    std::vector<DiscreteEventRecord> events;
    std::optional<AnalyticalReference> analytical_reference;

    const SignalSeries* find_signal(std::string_view id) const noexcept;
};

std::string_view to_string(SampleSide side) noexcept;
bool parse_sample_side(std::string_view text, SampleSide& out) noexcept;

std::string_view to_string(SignalQuantity quantity) noexcept;
bool parse_signal_quantity(std::string_view text, SignalQuantity& out) noexcept;

// Normalizes "Ω" and "Ohm" to "ohm"; leaves all other strings unchanged.
std::string normalize_si_unit(std::string_view unit);

// Checks membership in the canonical SI unit whitelist (expects normalized unit).
bool is_canonical_si_unit(std::string_view canonical_unit) noexcept;

// Verifies that a canonical SI unit is valid for the given physical quantity.
bool is_quantity_unit_compatible(SignalQuantity quantity, std::string_view canonical_unit) noexcept;

bool is_valid_signal_kind(std::string_view kind) noexcept;

// Event alignment comparators returning -1, 0, or +1.
int compare_same_timescale(const EventKey& a, const EventKey& b) noexcept;
int compare_physical_time(const EventKey& a, const EventKey& b, double time_tol = 1e-12) noexcept;

nlohmann::json to_json(const Timescale& ts);
nlohmann::json to_json(const SignalDescriptor& desc);
nlohmann::json to_json(const WaveformSample& sample);
nlohmann::json to_json(const DiscreteEventRecord& ev);
nlohmann::json to_json(const AnalyticalReference& ref);

} // namespace ddea::app
