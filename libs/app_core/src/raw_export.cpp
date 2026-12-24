#include <ddea/app/raw_export.hpp>

#include <algorithm>
#include <fstream>
#include <iomanip>
#include <sstream>

namespace ddea::app {
namespace {

namespace fs = std::filesystem;

std::vector<DiscreteEventRecord> sorted_events(const WaveformDataset& dataset) {
    std::vector<DiscreteEventRecord> evs = dataset.events;
    std::stable_sort(evs.begin(), evs.end(), [](const DiscreteEventRecord& a, const DiscreteEventRecord& b) {
        return compare_same_timescale(a.key, b.key) < 0;
    });
    return evs;
}

bool signals_share_grid(const WaveformDataset& dataset) {
    if (dataset.signals.size() <= 1) return true;
    const auto& ref = dataset.signals.front().samples;
    for (std::size_t i = 1; i < dataset.signals.size(); ++i) {
        const auto& cur = dataset.signals[i].samples;
        if (cur.size() != ref.size()) return false;
        for (std::size_t j = 0; j < ref.size(); ++j) {
            if (cur[j].time != ref[j].time || cur[j].side != ref[j].side) {
                return false;
            }
        }
    }
    return true;
}

nlohmann::json build_signal_dictionary_json(const WaveformDataset& dataset) {
    nlohmann::json dict = nlohmann::json::array();
    for (const auto& sig : dataset.signals) {
        auto item = to_json(sig.descriptor);
        item["rawSampleCount"] = sig.samples.size();
        dict.push_back(std::move(item));
    }
    return dict;
}

nlohmann::json build_events_json(const WaveformDataset& dataset) {
    nlohmann::json events_json = nlohmann::json::array();
    for (const auto& ev : sorted_events(dataset)) {
        events_json.push_back(to_json(ev));
    }
    return events_json;
}

nlohmann::json build_online_metrics_json(const std::map<std::string, SignalMetrics>& metrics) {
    nlohmann::json obj = nlohmann::json::object();
    for (const auto& [id, m] : metrics) {
        obj[id] = to_json(m);
    }
    return obj;
}

bool write_text_file(const fs::path& path, const std::string& content, std::vector<Diagnostic>& diagnostics) {
    std::error_code ec;
    const auto parent = path.parent_path();
    if (!parent.empty()) {
        fs::create_directories(parent, ec);
        if (ec) {
            diagnostics.push_back({"io.error", "", "", 0,
                                   "Failed creating parent directory '" + parent.string() + "': " + ec.message()});
            return false;
        }
    }
    std::ofstream out(path, std::ios::binary | std::ios::trunc);
    if (!out) {
        diagnostics.push_back({"io.error", "", "", 0,
                               "Cannot open output file for writing: " + path.string()});
        return false;
    }
    out.write(content.data(), static_cast<std::streamsize>(content.size()));
    if (!out) {
        diagnostics.push_back({"io.error", "", "", 0,
                               "Failed writing output file: " + path.string()});
        return false;
    }
    return true;
}

} // namespace

nlohmann::json build_raw_export_json(const WaveformDataset& dataset,
                                     const StatisticalWindow& window,
                                     const std::map<std::string, SignalMetrics>& metrics) {
    nlohmann::json signals_json = nlohmann::json::array();
    for (const auto& sig : dataset.signals) {
        nlohmann::json samples_json = nlohmann::json::array();
        for (const auto& s : sig.samples) {
            samples_json.push_back(to_json(s));
        }
        signals_json.push_back({
            {"id", sig.descriptor.id},
            {"samples", std::move(samples_json)},
        });
    }

    StatisticalWindow normalized_win = window;
    if (normalized_win.integration_method.empty()) {
        normalized_win.integration_method = "variable_timestep_trapezoidal";
    }

    nlohmann::json doc{
        {"schemaVersion", "1.0"},
        {"exportType", "raw_uncompressed"},
        {"fixtureId", dataset.fixture_id},
        {"timescale", to_json(dataset.timescale)},
        {"statisticalWindow", to_json(normalized_win)},
        {"signalDictionary", build_signal_dictionary_json(dataset)},
        {"signals", std::move(signals_json)},
        {"events", build_events_json(dataset)},
        {"onlineMetrics", build_online_metrics_json(metrics)},
    };
    if (dataset.analytical_reference.has_value()) {
        doc["analyticalReference"] = to_json(*dataset.analytical_reference);
    }
    return doc;
}

bool export_raw_waveform(const WaveformDataset& dataset,
                         const fs::path& output_path,
                         const RawExportOptions& options,
                         RawExportResult& result,
                         std::vector<Diagnostic>& diagnostics) {
    result = RawExportResult{};

    if (!validate_waveform_dataset(dataset, diagnostics)) {
        return false;
    }

    StatisticalWindow window;
    if (options.statistical_window.has_value()) {
        window = *options.statistical_window;
        if (window.integration_method.empty()) {
            window.integration_method = "variable_timestep_trapezoidal";
        }
    } else if (const auto def = default_statistical_window(dataset); def.has_value()) {
        window = *def;
    } else {
        diagnostics.push_back({"window.invalid", "/statisticalWindow", "", 0,
                               "Cannot determine a valid non-empty statistical window for dataset"});
        return false;
    }

    std::map<std::string, SignalMetrics> metrics;
    if (!compute_dataset_metrics(dataset, window, metrics, diagnostics)) {
        return false;
    }

    std::size_t total_raw = 0;
    for (const auto& sig : dataset.signals) {
        total_raw += sig.samples.size();
    }

    if (options.format == RawExportFormat::Json) {
        const auto doc = build_raw_export_json(dataset, window, metrics);
        if (!write_text_file(output_path, doc.dump(2) + "\n", diagnostics)) {
            return false;
        }
        result.primary_path = output_path;
        result.statistical_window = std::move(window);
        result.online_metrics = std::move(metrics);
        result.total_raw_samples = total_raw;
        return true;
    }

    // CSV + <stem>.meta.json sidecar
    const bool aligned = signals_share_grid(dataset);
    std::ostringstream csv;
    csv << std::setprecision(17);
    if (aligned) {
        csv << "time_s,side";
        for (const auto& sig : dataset.signals) {
            csv << ',' << sig.descriptor.id;
        }
        csv << '\n';
        if (!dataset.signals.empty()) {
            const std::size_t rows = dataset.signals.front().samples.size();
            for (std::size_t r = 0; r < rows; ++r) {
                const auto& ref = dataset.signals.front().samples[r];
                csv << ref.time << ',' << to_string(ref.side);
                for (const auto& sig : dataset.signals) {
                    csv << ',' << sig.samples[r].value;
                }
                csv << '\n';
            }
        }
    } else {
        csv << "signal_id,time_s,side,value\n";
        for (const auto& sig : dataset.signals) {
            for (const auto& s : sig.samples) {
                csv << sig.descriptor.id << ',' << s.time << ',' << to_string(s.side) << ',' << s.value << '\n';
            }
        }
    }

    if (!write_text_file(output_path, csv.str(), diagnostics)) {
        return false;
    }

    const fs::path meta_path = output_path.parent_path() / (output_path.stem().string() + ".meta.json");
    nlohmann::json meta{
        {"schemaVersion", "1.0"},
        {"exportType", "raw_uncompressed"},
        {"fixtureId", dataset.fixture_id},
        {"timescale", to_json(dataset.timescale)},
        {"csvLayout", aligned ? "aligned_columns" : "per_signal_rows"},
        {"statisticalWindow", to_json(window)},
        {"signalDictionary", build_signal_dictionary_json(dataset)},
        {"events", build_events_json(dataset)},
        {"onlineMetrics", build_online_metrics_json(metrics)},
    };
    if (dataset.analytical_reference.has_value()) {
        meta["analyticalReference"] = to_json(*dataset.analytical_reference);
    }

    if (!write_text_file(meta_path, meta.dump(2) + "\n", diagnostics)) {
        return false;
    }

    result.primary_path = output_path;
    result.sidecar_meta_path = meta_path;
    result.statistical_window = std::move(window);
    result.online_metrics = std::move(metrics);
    result.total_raw_samples = total_raw;
    return true;
}

} // namespace ddea::app
