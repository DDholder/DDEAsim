#pragma once

#include <ddea/app/waveform.hpp>

#include <cstddef>
#include <filesystem>
#include <string>
#include <string_view>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::app {

struct Diagnostic {
    std::string code;
    std::string pointer;   // JSON Pointer, e.g. "/signals/0/unit", "/signals/0/samples/3/side"
    std::string signal_id; // Populated whenever error pertains to a specific signal
    std::size_t line{};    // 1-based line number in source text (0 if unavailable/programmatic)
    std::string message;   // Actionable text with expected vs actual
};

struct ProjectClockSummary {
    std::string clock_id;
    double period{};
};

struct ProjectPortSummary {
    std::string port_id;
    std::string name;
    std::string direction;
    std::string kind;
    std::string dtype;
    std::uint64_t width{};
    std::string unit;
    std::string clock_id;
};

struct ProjectSummary {
    std::string project_id;
    std::string kind; // "circuit" | "control"
    std::string schema_version;
    std::string interface_version;
    std::filesystem::path source_path;
    std::vector<ProjectClockSummary> clocks;
    std::vector<ProjectPortSummary> ports;
    nlohmann::json experiment;
};

bool load_waveform_fixture(const std::filesystem::path& path,
                           WaveformDataset& out,
                           std::vector<Diagnostic>& diagnostics);

bool parse_waveform_fixture(std::string_view json_text,
                            WaveformDataset& out,
                            std::vector<Diagnostic>& diagnostics,
                            std::string_view source_label = "<memory>");

bool validate_waveform_dataset(const WaveformDataset& dataset,
                               std::vector<Diagnostic>& diagnostics);

// Read-only summary loader for existing .ddec / .ddea engineering fixtures
// (delegates to ddea::platform::read_project + validate_project).
bool load_project_summary(const std::filesystem::path& path,
                          ProjectSummary& out,
                          std::vector<Diagnostic>& diagnostics);

nlohmann::json to_json(const Diagnostic& diag);
nlohmann::json to_json(const ProjectSummary& summary);

} // namespace ddea::app
