#pragma once

#include <ddea/app/waveform.hpp>

#include <cstddef>
#include <optional>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::app {

struct DiffOptions {
    double time_tol = 1e-12;
    double rtol = 1e-5;
    double voltage_atol = 1e-6;
    double current_atol = 1e-6;
    double default_atol = 1e-9;
    double register_rtol = 1e-12;
};

struct FieldDiff {
    std::string field;
    nlohmann::json baseline;
    nlohmann::json candidate;
};

struct FirstDivergence {
    bool found = false;
    std::size_t beat_index{};
    std::string category;
    std::string message;
    std::optional<DiscreteEventRecord> baseline_event;
    std::optional<DiscreteEventRecord> candidate_event;
    std::vector<FieldDiff> field_diffs;
};

struct SignalDiffSummary {
    std::string signal_id;
    std::string status; // "matched" | "exceeded" | "missing_in_candidate" | "missing_in_baseline" | "quantity_mismatch" | "unit_mismatch"
    std::string quantity;
    std::string unit;
    bool within_tolerance = true;
    double max_abs_error{};
    double max_rel_error{};
    double rms_error{};
    std::optional<double> first_exceed_time;
    std::size_t compared_points{};
};

struct DiffReport {
    bool equivalent = false;
    bool same_timescale = true;
    std::size_t baseline_event_count{};
    std::size_t candidate_event_count{};
    FirstDivergence first_divergence;
    std::vector<SignalDiffSummary> waveform_summary;
};

DiffReport compare_runs(const WaveformDataset& baseline,
                        const WaveformDataset& candidate,
                        const DiffOptions& options = {});

nlohmann::json to_json(const FieldDiff& diff);
nlohmann::json to_json(const FirstDivergence& div);
nlohmann::json to_json(const SignalDiffSummary& summary);
nlohmann::json to_json(const DiffReport& report);

std::string format_diff_report_text(const DiffReport& report);

} // namespace ddea::app
