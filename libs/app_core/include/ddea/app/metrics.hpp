#pragma once

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/waveform.hpp>

#include <cstddef>
#include <cstdint>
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
    bool rms_only = false; // P2 records an online RMS, not online extrema or mean.
};

struct ThdConfig {
    double fundamental_hz = 50.0;
    double steady_start_time = 0.0;
    std::size_t cycle_count = 10;          // V10 default: 10 steady fundamental cycles
    std::uint32_t min_harmonic = 2;        // V10 default: 2
    std::uint32_t max_harmonic = 40;       // V10 default: 40
    double resample_rate_hz = 0.0;         // 0 => auto: >= max(10 * max_harmonic * fundamental_hz, 20000.0)
    std::string antialias_strategy = "cell_average_boxcar";
};

struct ThdResult {
    double fundamental_hz{};
    double steady_start_time{};
    double window_start{};
    double window_end{};
    std::size_t cycle_count{};
    std::uint32_t min_harmonic{};
    std::uint32_t max_harmonic{};
    double resample_rate_hz{};
    std::size_t resample_count{};
    std::string antialias_strategy;
    double dc_offset{};
    double fundamental_rms{};
    double fundamental_amplitude{};
    double thd_ratio{};                    // sqrt(sum(V_h_rms^2)) / fundamental_rms
    double thd_percent{};                  // thd_ratio * 100.0
    std::map<std::uint32_t, double> harmonic_rms;
};

struct PowerChannelSpec {
    std::string power_signal_id;           // Direct power signal OR empty if using voltage*current
    std::string voltage_signal_id;
    std::string current_signal_id;
};

struct StorageElementSpec {
    std::string id;
    std::string kind;                      // "capacitor" | "inductor"
    std::string signal_id;                 // Capacitor voltage or inductor current
    double value{};                        // Capacitance (F) or Inductance (H)
};

struct EnergyConfig {
    StatisticalWindow window;
    std::vector<PowerChannelSpec> inputs;
    std::vector<PowerChannelSpec> outputs;
    std::vector<PowerChannelSpec> losses;  // Explicit loss channels (optional)
    std::vector<StorageElementSpec> storage;
};

struct EnergyBreakdown {
    double window_start{};
    double window_end{};
    double input_energy_j{};
    double output_energy_j{};
    double explicit_loss_energy_j{};
    double stored_energy_start_j{};
    double stored_energy_end_j{};
    double delta_stored_energy_j{};
    double balance_residual_j{};           // e_in - e_out - explicit_loss - delta_e_stored
    double efficiency{};                   // e_in > 0 ? e_out / e_in : 0.0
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

bool compute_thd(const SignalSeries& series,
                 const ThdConfig& config,
                 ThdResult& out,
                 std::vector<Diagnostic>& diagnostics);

bool compute_energy_breakdown(const WaveformDataset& dataset,
                              const EnergyConfig& config,
                              EnergyBreakdown& out,
                              std::vector<Diagnostic>& diagnostics);

nlohmann::json to_json(const StatisticalWindow& window);
nlohmann::json to_json(const SignalMetrics& metrics);
nlohmann::json to_json(const ThdConfig& config);
nlohmann::json to_json(const ThdResult& result);
nlohmann::json to_json(const PowerChannelSpec& channel);
nlohmann::json to_json(const StorageElementSpec& element);
nlohmann::json to_json(const EnergyConfig& config);
nlohmann::json to_json(const EnergyBreakdown& breakdown);

} // namespace ddea::app
