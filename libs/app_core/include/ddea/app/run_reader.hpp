#pragma once

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/waveform.hpp>

#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <type_traits>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::app {

inline constexpr char kWaveBlockMagic[8] = {'D', 'D', 'E', 'A', 'W', 'A', 'V', '1'};
inline constexpr std::uint32_t kWaveBlockVersion = 1;
inline constexpr std::uint32_t kWaveBlockTail = 1u << 0;
inline constexpr std::uint32_t kWaveBlockPartialTail = 1u << 1;

struct WaveBlockHeader {
    char magic[8]{};
    std::uint32_t version{};
    std::uint32_t flags{};
    std::uint64_t block_seq{};
    std::uint64_t commit_seq_start{};
    std::uint64_t commit_seq_end{};
    std::uint32_t signal_count{};
    std::uint32_t sample_count{};
    std::uint32_t payload_crc32{};
    std::uint32_t reserved0{};
    std::uint32_t reserved1{};
    std::uint32_t header_crc32{};
};
static_assert(sizeof(WaveBlockHeader) == 64);
static_assert(offsetof(WaveBlockHeader, header_crc32) == 60);
static_assert(std::is_trivially_copyable_v<WaveBlockHeader>);

struct WaveSampleRecord {
    std::uint32_t signal_index{};
    std::uint8_t side{};
    std::uint8_t reserved[3]{};
    double time_s{};
    double value{};
};
static_assert(sizeof(WaveSampleRecord) == 24);
static_assert(std::is_trivially_copyable_v<WaveSampleRecord>);

struct RunDiagnosticEntry {
    std::string severity = "info"; // "info" | "warning" | "error" | "fatal"
    std::string code;
    std::string instance_path;
    std::string pointer;
    std::string source_location;
    std::optional<double> time;
    std::optional<double> residual;
    nlohmann::json components;
    std::string suggestion;
    std::string message;
};

struct RecordedEnergyMetrics {
    std::optional<EnergyConfig> config;
    EnergyBreakdown breakdown;
};

struct RecordedMetrics {
    std::string schema_version = "1.0";
    std::optional<StatisticalWindow> statistical_window;
    std::map<std::string, SignalMetrics> signals;
    std::map<std::string, ThdResult> thd;
    std::optional<RecordedEnergyMetrics> energy;
};

using MetricsJsonData = RecordedMetrics;

struct RunManifestInfo {
    std::string format;
    std::string run_id;
    std::string workload;
    std::string engine_version;
    std::string toolchain;
    std::string digest;
    std::string project_root;
    bool simulated = false;
    std::string status;
    std::string termination_reason;
    std::optional<std::uint64_t> last_commit_seq;
    std::optional<std::uint64_t> published_prefix_seq;
};

struct RunDirectoryResult {
    std::filesystem::path run_dir;
    RunManifestInfo manifest;
    bool ok = false;
    bool simulated = false;
    bool has_waveforms = false;
    bool snapshot_valid = false;
    bool is_complete = false;
    bool inferred_crash = false;
    bool s_known = false;
    std::optional<std::uint64_t> last_commit_s;
    std::uint64_t verified_wave_seq = 0;
    std::uint64_t verified_event_seq = 0;
    std::uint64_t indexed_seq = 0;
    std::uint64_t verified_prefix_d = 0;
    std::uint64_t verified_block_count = 0;
    bool wave_gap_detected = false;
    std::optional<std::uint64_t> first_gap_block_seq;
    bool has_partial_tail = false;
    bool events_truncated_tail = false;
    bool diagnostics_truncated_tail = false;
    bool dictionary_invalid = false;
    bool index_invalid = false;
    std::optional<std::filesystem::path> diagnostics_path;
    std::optional<std::filesystem::path> waves_dir;
    std::optional<std::filesystem::path> events_path;
    std::optional<std::filesystem::path> metrics_path;
    WaveformDataset dataset;
    std::vector<RunDiagnosticEntry> diagnostics;
    std::optional<RecordedMetrics> recorded_metrics;
    nlohmann::json snapshot_model;
};

// Standard IEEE 802.3 CRC-32 (polynomial 0xEDB88320 reflected).
std::uint32_t compute_crc32(const void* data, std::size_t size) noexcept;

bool parse_metrics_json(std::string_view json_text,
                        RecordedMetrics& out,
                        std::vector<RunDiagnosticEntry>& diagnostics);

bool load_metrics_json(const std::filesystem::path& path,
                       RecordedMetrics& out,
                       std::vector<RunDiagnosticEntry>& diagnostics);

// Strictly read-only: NEVER creates, modifies, repairs, or deletes any file in run_dir.
bool load_run_directory(const std::filesystem::path& run_dir,
                        RunDirectoryResult& out);

nlohmann::json to_json(const RunDiagnosticEntry& entry);
nlohmann::json to_json(const RecordedEnergyMetrics& energy);
nlohmann::json to_json(const RecordedMetrics& metrics);
nlohmann::json to_json(const RunDirectoryResult& result);

} // namespace ddea::app
