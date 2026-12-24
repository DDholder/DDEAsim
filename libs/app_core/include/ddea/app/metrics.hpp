#pragma once

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/waveform.hpp>

#include <cstddef>
#include <map>
#include <optional>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::app {

struct StatisticalWindow {
    double start_time{};
    double end_time{};
    std::string integration_method = "variable_timestep_trapezoidal";
};

struct SignalMetrics {
    std::size_t sample_count{};
    double mean{};
    double rms{};
    double min{};
    double max{};
};

std::optional<StatisticalWindow> default_statistical_window(const WaveformDataset& dataset);

bool compute_signal_metrics(const SignalSeries& series,
                            const StatisticalWindow& window,
                            SignalMetrics& out,
                            std::vector<Diagnostic>& diagnostics);

bool compute_dataset_metrics(const WaveformDataset& dataset,
                             const StatisticalWindow& window,
                             std::map<std::string, SignalMetrics>& out,
                             std::vector<Diagnostic>& diagnostics);

nlohmann::json to_json(const StatisticalWindow& window);
nlohmann::json to_json(const SignalMetrics& metrics);

} // namespace ddea::app
