#pragma once

#include <ddea/app/diff_engine.hpp>
#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/run_reader.hpp>
#include <ddea/app/waveform.hpp>

#include <cstdint>
#include <filesystem>
#include <map>
#include <optional>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::app {

struct RunTarget {
    std::filesystem::path source_path;
    bool is_run_directory = false;
    RunDirectoryResult run_result;
    WaveformDataset dataset;

    static RunTarget from_dataset(WaveformDataset ds, std::filesystem::path path = {});
    static RunTarget from_run_directory(RunDirectoryResult res);
};

struct RegressionOptions {
    DiffOptions diff;
    double metric_rtol = 5e-3;      // 0.5% V05 threshold for peak, steady-state mean, RMS
    double rms_recalc_rtol = 1e-4;  // 0.01% V05 threshold for online-vs-recalc RMS check
    double thd_rtol = 1e-4;         // 0.01% threshold for THD ratio comparison
    double energy_atol = 1e-6;
    double energy_rtol = 5e-3;
    std::optional<StatisticalWindow> steady_window;
    std::map<std::string, ThdConfig> thd_configs;
    std::optional<EnergyConfig> energy_config;
    bool check_online_metrics = true;
    bool require_complete_runs = true;
};

struct RunEvidence {
    std::filesystem::path source_path;
    bool is_run_directory = false;
    bool simulated = false;
    std::string workload;
    std::string format;
    std::string run_id;
    std::string digest;
    std::string status = "completed";
    std::string termination_reason;
    bool has_waveforms = true;
    bool is_complete = true;
    std::uint64_t verified_prefix_d = 0;
    std::optional<std::uint64_t> last_commit_s;
    bool wave_gap_detected = false;
    std::optional<std::uint64_t> first_gap_block_seq;
    std::optional<std::filesystem::path> diagnostics_path;
    std::optional<std::filesystem::path> waves_dir;
    std::optional<std::filesystem::path> events_path;
    std::optional<std::filesystem::path> metrics_path;
};

struct RegressionExceedance {
    std::string category;
    std::string signal_id;
    std::string metric;
    std::optional<double> expected;
    std::optional<double> actual;
    std::optional<double> tolerance;
    std::string message;
    std::string evidence_path;
};

struct SignalMetricComparison {
    std::string signal_id;
    std::string unit;
    SignalMetrics baseline;
    SignalMetrics candidate;
    double baseline_peak{};
    double candidate_peak{};
    double mean_rel_diff{};
    double rms_rel_diff{};
    double peak_rel_diff{};
    bool within_tolerance = true;
    std::optional<SignalMetrics> candidate_online;
    std::optional<double> online_rms_rel_diff;
    bool online_rms_within_tolerance = true;
    std::optional<SignalMetrics> baseline_online;
    std::optional<double> baseline_online_rms_rel_diff;
    bool baseline_online_rms_within_tolerance = true;
};

struct ThdComparison {
    std::string signal_id;
    ThdResult baseline;
    ThdResult candidate;
    double thd_rel_diff{};
    bool within_tolerance = true;
    std::optional<ThdResult> candidate_online;
    std::optional<double> online_thd_rel_diff;
    bool online_thd_within_tolerance = true;
};

struct EnergyComparison {
    EnergyBreakdown baseline;
    EnergyBreakdown candidate;
    double input_diff{};
    double output_diff{};
    double residual_diff{};
    bool within_tolerance = true;
    std::optional<EnergyBreakdown> candidate_online;
    bool online_energy_within_tolerance = true;
};

struct MetricsComparisonSummary {
    bool computed = false;
    std::optional<StatisticalWindow> window;
    std::vector<SignalMetricComparison> signals;
    std::vector<ThdComparison> thd;
    std::optional<EnergyComparison> energy;
};

struct RegressionReport {
    std::string schema_version = "1.0";
    std::string report_type = "ddea.regression/1";
    bool passed = false;
    DiffReport diff;
    RunEvidence baseline;
    RunEvidence candidate;
    MetricsComparisonSummary metrics_comparison;
    std::vector<RegressionExceedance> exceedances;
};

bool load_run_target(const std::filesystem::path& path,
                     RunTarget& out,
                     std::vector<Diagnostic>& diagnostics);

RegressionReport run_regression(const RunTarget& baseline,
                                const RunTarget& candidate,
                                const RegressionOptions& options = {});

nlohmann::json to_json(const RunEvidence& evidence);
nlohmann::json to_json(const RegressionExceedance& exc);
nlohmann::json to_json(const SignalMetricComparison& cmp);
nlohmann::json to_json(const ThdComparison& cmp);
nlohmann::json to_json(const EnergyComparison& cmp);
nlohmann::json to_json(const MetricsComparisonSummary& summary);
nlohmann::json to_json(const RegressionReport& report);

std::string format_regression_report_text(const RegressionReport& report);

} // namespace ddea::app
