#include <ddea/app/diff_engine.hpp>
#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/raw_export.hpp>

#include <cmath>
#include <filesystem>
#include <iostream>
#include <optional>
#include <string>
#include <vector>

namespace {

namespace fs = std::filesystem;
using namespace ddea::app;

std::string utf8_path(const fs::path& p) {
    const auto u8 = p.generic_u8string();
    return {u8.begin(), u8.end()};
}

std::string path_to_arg(const fs::path& p) {
    return utf8_path(p);
}

void print_json(const nlohmann::json& j) {
    std::cout << j.dump(-1, ' ', false, nlohmann::json::error_handler_t::replace) << '\n';
}

int fail_diagnostics(int exit_code,
                     const std::string& source,
                     const std::vector<Diagnostic>& diags,
                     bool json_mode) {
    if (json_mode) {
        nlohmann::json items = nlohmann::json::array();
        for (const auto& d : diags) {
            items.push_back(to_json(d));
        }
        print_json({{"ok", false}, {"source", source}, {"diagnostics", std::move(items)}});
    } else {
        std::cerr << "Error (" << source << "):\n";
        for (const auto& d : diags) {
            std::cerr << "  [" << d.code << "]";
            if (!d.pointer.empty()) std::cerr << " ptr=" << d.pointer;
            if (!d.signal_id.empty()) std::cerr << " signalId=" << d.signal_id;
            if (d.line > 0) std::cerr << " line=" << d.line;
            std::cerr << " : " << d.message << '\n';
        }
    }
    return exit_code;
}

int usage_error(const std::string& msg, bool json_mode) {
    return fail_diagnostics(1, "<cli>", {Diagnostic{"cli.usage", "", "", 0, msg}}, json_mode);
}

bool parse_double_arg(const std::string& text, double& out) {
    try {
        std::size_t idx = 0;
        const double v = std::stod(text, &idx);
        if (idx != text.size() || !std::isfinite(v)) return false;
        out = v;
        return true;
    } catch (...) {
        return false;
    }
}

int run_export_raw(const std::vector<fs::path>& args) {
    fs::path input_path;
    fs::path out_path;
    RawExportOptions export_opts;
    std::optional<double> win_start;
    std::optional<double> win_end;

    for (std::size_t i = 1; i < args.size(); ++i) {
        const std::string arg = path_to_arg(args[i]);
        if (arg == "--export-raw") {
            if (i + 1 >= args.size()) return usage_error("Missing path after --export-raw", true);
            input_path = args[++i];
        } else if (arg == "--out") {
            if (i + 1 >= args.size()) return usage_error("Missing path after --out", true);
            out_path = args[++i];
        } else if (arg == "--format") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --format", true);
            const std::string fmt = path_to_arg(args[++i]);
            if (fmt == "json") {
                export_opts.format = RawExportFormat::Json;
            } else if (fmt == "csv") {
                export_opts.format = RawExportFormat::Csv;
            } else {
                return usage_error("Unsupported --format '" + fmt + "' (expected json or csv)", true);
            }
        } else if (arg == "--window-start") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --window-start", true);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --window-start", true);
            }
            win_start = v;
        } else if (arg == "--window-end") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --window-end", true);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --window-end", true);
            }
            win_end = v;
        } else {
            return usage_error("Unknown option in --export-raw mode: " + arg, true);
        }
    }

    if (input_path.empty() || out_path.empty()) {
        return usage_error("--export-raw requires both <fixture.json> and --out <path>", true);
    }
    if (win_start.has_value() != win_end.has_value()) {
        return usage_error("--window-start and --window-end must be specified together", true);
    }
    if (win_start.has_value()) {
        export_opts.statistical_window = StatisticalWindow{*win_start, *win_end, "variable_timestep_trapezoidal"};
    }

    WaveformDataset dataset;
    std::vector<Diagnostic> diags;
    if (!load_waveform_fixture(input_path, dataset, diags)) {
        return fail_diagnostics(2, utf8_path(input_path), diags, true);
    }

    RawExportResult res;
    if (!export_raw_waveform(dataset, out_path, export_opts, res, diags)) {
        const bool is_io = !diags.empty() && diags.front().code == "io.error";
        return fail_diagnostics(is_io ? 4 : 2, utf8_path(out_path), diags, true);
    }

    nlohmann::json metrics_json = nlohmann::json::object();
    for (const auto& [id, m] : res.online_metrics) {
        metrics_json[id] = to_json(m);
    }
    nlohmann::json summary{
        {"ok", true},
        {"exportType", "raw_uncompressed"},
        {"output", utf8_path(res.primary_path)},
        {"totalRawSamples", res.total_raw_samples},
        {"statisticalWindow", to_json(res.statistical_window)},
        {"onlineMetrics", std::move(metrics_json)},
    };
    if (res.sidecar_meta_path.has_value()) {
        summary["sidecarMeta"] = utf8_path(*res.sidecar_meta_path);
    }
    print_json(summary);
    return 0;
}

int run_compare(const std::vector<fs::path>& args) {
    bool json_mode = false;
    DiffOptions opts;
    std::vector<fs::path> positional;

    for (std::size_t i = 1; i < args.size(); ++i) {
        const std::string arg = path_to_arg(args[i]);
        if (arg == "--json") {
            json_mode = true;
        } else if (arg == "--time-tol") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --time-tol", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v < 0.0) {
                return usage_error("Invalid non-negative number for --time-tol", json_mode);
            }
            opts.time_tol = v;
        } else if (arg == "--rtol") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --rtol", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v < 0.0) {
                return usage_error("Invalid non-negative number for --rtol", json_mode);
            }
            opts.rtol = v;
        } else if (!arg.empty() && arg.front() == '-') {
            return usage_error("Unknown option: " + arg, json_mode);
        } else {
            positional.push_back(args[i]);
        }
    }

    if (positional.size() != 2) {
        return usage_error(
            "Usage: ddea_diff <baseline.json> <candidate.json> [--json] [--time-tol <sec>] [--rtol <val>]\n"
            "   or: ddea_diff --export-raw <fixture.json> --out <path> [--format json|csv] [--window-start <sec> --window-end <sec>]",
            json_mode);
    }

    WaveformDataset baseline;
    std::vector<Diagnostic> diags;
    if (!load_waveform_fixture(positional[0], baseline, diags)) {
        return fail_diagnostics(2, utf8_path(positional[0]), diags, json_mode);
    }

    WaveformDataset candidate;
    diags.clear();
    if (!load_waveform_fixture(positional[1], candidate, diags)) {
        return fail_diagnostics(2, utf8_path(positional[1]), diags, json_mode);
    }

    const DiffReport report = compare_runs(baseline, candidate, opts);
    if (json_mode) {
        print_json(to_json(report));
    } else {
        std::cout << format_diff_report_text(report);
    }
    return report.equivalent ? 0 : 3;
}

int dispatch(const std::vector<fs::path>& args) {
    try {
        bool has_export = false;
        for (std::size_t i = 1; i < args.size(); ++i) {
            if (path_to_arg(args[i]) == "--export-raw") {
                has_export = true;
                break;
            }
        }
        if (has_export) {
            return run_export_raw(args);
        }
        return run_compare(args);
    } catch (const std::exception& e) {
        return fail_diagnostics(4, "<exception>", {Diagnostic{"io.error", "", "", 0, e.what()}}, true);
    }
}

} // namespace

#ifdef _WIN32
int wmain(int argc, wchar_t* argv[]) {
#else
int main(int argc, char* argv[]) {
#endif
    return dispatch(std::vector<fs::path>(argv, argv + argc));
}
