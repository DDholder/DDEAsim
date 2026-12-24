#pragma once

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/waveform.hpp>

#include <cstddef>
#include <filesystem>
#include <map>
#include <optional>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::app {

enum class RawExportFormat {
    Json,
    Csv,
};

struct RawExportOptions {
    RawExportFormat format = RawExportFormat::Json;
    std::optional<StatisticalWindow> statistical_window;
};

struct RawExportResult {
    std::filesystem::path primary_path;
    std::optional<std::filesystem::path> sidecar_meta_path;
    StatisticalWindow statistical_window;
    std::map<std::string, SignalMetrics> online_metrics;
    std::size_t total_raw_samples{};
};

nlohmann::json build_raw_export_json(const WaveformDataset& dataset,
                                     const StatisticalWindow& window,
                                     const std::map<std::string, SignalMetrics>& metrics);

bool export_raw_waveform(const WaveformDataset& dataset,
                         const std::filesystem::path& output_path,
                         const RawExportOptions& options,
                         RawExportResult& result,
                         std::vector<Diagnostic>& diagnostics);

} // namespace ddea::app
