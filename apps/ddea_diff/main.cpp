#include <ddea/app/diff_engine.hpp>
#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/raw_export.hpp>
#include <ddea/app/regression.hpp>
#include <ddea/app/run_reader.hpp>

#include <cmath>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <optional>
#include <sstream>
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

bool write_report_file(const fs::path& path,
                       const nlohmann::json& doc,
                       std::vector<Diagnostic>& diags) {
    std::error_code ec;
    const fs::path parent = path.parent_path();
    if (!parent.empty()) {
        fs::create_directories(parent, ec);
        if (ec) {
            diags.push_back({"io.error", "", "", 0,
                             "Failed creating directory '" + utf8_path(parent) + "': " + ec.message()});
            return false;
        }
    }
    std::ofstream out(path, std::ios::binary | std::ios::trunc);
    if (!out) {
        diags.push_back({"io.error", "", "", 0,
                         "Cannot open report file for writing: " + utf8_path(path)});
        return false;
    }
    const std::string text = doc.dump(2, ' ', false, nlohmann::json::error_handler_t::replace) + "\n";
    out.write(text.data(), static_cast<std::streamsize>(text.size()));
    if (!out) {
        diags.push_back({"io.error", "", "", 0,
                         "Failed writing report file: " + utf8_path(path)});
        return false;
    }
    return true;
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

bool parse_u64_arg(const std::string& text, std::uint64_t& out) {
    if (text.empty() || text.front() == '-') return false;
    try {
        std::size_t idx = 0;
        const unsigned long long v = std::stoull(text, &idx, 10);
        if (idx != text.size()) return false;
        out = static_cast<std::uint64_t>(v);
        return true;
    } catch (...) {
        return false;
    }
}

double rel_diff_online(double online, double recalc) noexcept {
    const double diff = std::abs(recalc - online);
    if (std::abs(online) > 1e-15) {
        return diff / std::abs(online);
    }
    return (diff <= 1e-15) ? 0.0 : (diff / 1e-30);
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

int run_metrics_mode(const std::vector<fs::path>& args) {
    bool json_mode = false;
    bool check_metrics = false;
    double rms_recalc_rtol = 1e-4;
    fs::path target_path;
    std::optional<fs::path> report_path;
    std::optional<double> steady_start;
    std::optional<double> steady_end;
    std::vector<std::string> thd_signals;
    ThdConfig thd_template;

    for (std::size_t i = 1; i < args.size(); ++i) {
        const std::string arg = path_to_arg(args[i]);
        if (arg == "--metrics") {
            if (i + 1 >= args.size()) return usage_error("Missing path after --metrics", json_mode);
            target_path = args[++i];
        } else if (arg == "--json") {
            json_mode = true;
        } else if (arg == "--check-metrics") {
            check_metrics = true;
        } else if (arg == "--report") {
            if (i + 1 >= args.size()) return usage_error("Missing path after --report", json_mode);
            report_path = args[++i];
        } else if (arg == "--rms-recalc-rtol") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --rms-recalc-rtol", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v < 0.0) {
                return usage_error("Invalid non-negative number for --rms-recalc-rtol", json_mode);
            }
            rms_recalc_rtol = v;
        } else if (arg == "--steady-start") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --steady-start", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --steady-start", json_mode);
            }
            steady_start = v;
        } else if (arg == "--steady-end") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --steady-end", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --steady-end", json_mode);
            }
            steady_end = v;
        } else if (arg == "--thd-signal") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-signal", json_mode);
            thd_signals.push_back(path_to_arg(args[++i]));
        } else if (arg == "--thd-freq") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-freq", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v <= 0.0) {
                return usage_error("Invalid positive number for --thd-freq", json_mode);
            }
            thd_template.fundamental_hz = v;
        } else if (arg == "--thd-steady-start") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-steady-start", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --thd-steady-start", json_mode);
            }
            thd_template.steady_start_time = v;
        } else if (arg == "--thd-cycles") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-cycles", json_mode);
            std::uint64_t n = 0;
            if (!parse_u64_arg(path_to_arg(args[++i]), n) || n == 0) {
                return usage_error("Invalid positive integer for --thd-cycles", json_mode);
            }
            thd_template.cycle_count = static_cast<std::size_t>(n);
        } else if (arg == "--thd-max-harmonic") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-max-harmonic", json_mode);
            std::uint64_t h = 0;
            if (!parse_u64_arg(path_to_arg(args[++i]), h) || h < 2 || h > UINT32_MAX) {
                return usage_error("Invalid integer >= 2 for --thd-max-harmonic", json_mode);
            }
            thd_template.max_harmonic = static_cast<std::uint32_t>(h);
        } else {
            return usage_error("Unknown option in --metrics mode: " + arg, json_mode);
        }
    }

    if (target_path.empty()) {
        return usage_error("--metrics requires <run_dir_or_fixture>", json_mode);
    }
    if (steady_start.has_value() != steady_end.has_value()) {
        return usage_error("--steady-start and --steady-end must be specified together", json_mode);
    }
    if (steady_start.has_value() && *steady_end <= *steady_start) {
        return usage_error("--steady-end must be greater than --steady-start", json_mode);
    }

    RunTarget target;
    std::vector<Diagnostic> diags;
    if (!load_run_target(target_path, target, diags)) {
        return fail_diagnostics(2, utf8_path(target_path), diags, json_mode);
    }

    if (target.is_run_directory && !target.run_result.has_waveforms) {
        return fail_diagnostics(
            2, utf8_path(target_path),
            {Diagnostic{"run.no_waveforms", "", "", 0,
                        "Run directory contains no verified waveforms (format=" +
                            target.run_result.manifest.format + ")"}},
            json_mode);
    }
    if (target.dataset.signals.empty()) {
        return fail_diagnostics(
            2, utf8_path(target_path),
            {Diagnostic{"samples.empty", "", "", 0, "Target dataset contains no signals"}},
            json_mode);
    }

    StatisticalWindow window;
    if (steady_start.has_value()) {
        window = StatisticalWindow{*steady_start, *steady_end, "variable_timestep_trapezoidal"};
    } else if (target.is_run_directory &&
               target.run_result.recorded_metrics.has_value() &&
               target.run_result.recorded_metrics->statistical_window.has_value()) {
        window = *target.run_result.recorded_metrics->statistical_window;
    } else if (const auto def = default_statistical_window(target.dataset); def.has_value()) {
        window = *def;
    } else {
        return fail_diagnostics(
            2, utf8_path(target_path),
            {Diagnostic{"window.invalid", "/statisticalWindow", "", 0,
                        "Cannot determine a valid statistical window"}},
            json_mode);
    }

    std::map<std::string, SignalMetrics> sig_metrics;
    if (!compute_dataset_metrics(target.dataset, window, sig_metrics, diags)) {
        return fail_diagnostics(2, utf8_path(target_path), diags, json_mode);
    }

    std::map<std::string, ThdResult> thd_results;
    for (const auto& sig_id : thd_signals) {
        const SignalSeries* series = target.dataset.find_signal(sig_id);
        if (!series) {
            return fail_diagnostics(
                2, utf8_path(target_path),
                {Diagnostic{"thd.signal_missing", "", sig_id, 0,
                            "Signal '" + sig_id + "' not found for THD computation"}},
                json_mode);
        }
        ThdResult res;
        if (!compute_thd(*series, thd_template, res, diags)) {
            return fail_diagnostics(2, utf8_path(target_path), diags, json_mode);
        }
        thd_results.emplace(sig_id, std::move(res));
    }

    std::optional<EnergyBreakdown> energy_result;
    nlohmann::json online_checks = nlohmann::json::array();
    nlohmann::json exceedances = nlohmann::json::array();
    bool passed = true;

    if (target.is_run_directory && !target.run_result.is_complete &&
        (check_metrics || target.run_result.manifest.format == "ddea.p2/1")) {
        passed = false;
        exceedances.push_back({
            {"category", "run.incomplete"},
            {"signalId", ""},
            {"metric", "isComplete"},
            {"message", "Run directory is incomplete (D=" +
                            std::to_string(target.run_result.verified_prefix_d) + ")"},
            {"evidencePath", utf8_path(target_path)},
        });
    }

    if (target.is_run_directory && target.run_result.recorded_metrics.has_value()) {
        const auto& rm = *target.run_result.recorded_metrics;
        const StatisticalWindow online_win = rm.statistical_window.has_value()
                                                 ? *rm.statistical_window
                                                 : window;

        for (const auto& [sig_id, thd_online] : rm.thd) {
            if (thd_results.contains(sig_id)) continue;
            const SignalSeries* s = target.dataset.find_signal(sig_id);
            if (!s) continue;
            ThdConfig cfg;
            cfg.fundamental_hz = thd_online.fundamental_hz;
            cfg.steady_start_time = thd_online.steady_start_time;
            cfg.cycle_count = thd_online.cycle_count;
            cfg.min_harmonic = thd_online.min_harmonic;
            cfg.max_harmonic = thd_online.max_harmonic;
            cfg.resample_rate_hz = thd_online.resample_rate_hz;
            cfg.antialias_strategy = thd_online.antialias_strategy.empty()
                                         ? std::string("cell_average_boxcar")
                                         : thd_online.antialias_strategy;
            ThdResult res;
            std::vector<Diagnostic> t_diags;
            if (compute_thd(*s, cfg, res, t_diags)) {
                thd_results.emplace(sig_id, std::move(res));
            }
        }

        if (rm.energy.has_value() && rm.energy->config.has_value()) {
            EnergyBreakdown eb;
            std::vector<Diagnostic> e_diags;
            if (compute_energy_breakdown(target.dataset, *rm.energy->config, eb, e_diags)) {
                energy_result = eb;
            }
        }

        if (check_metrics) {
            for (const auto& [sig_id, online_m] : rm.signals) {
                const SignalSeries* s = target.dataset.find_signal(sig_id);
                if (!s) {
                    passed = false;
                    exceedances.push_back({
                        {"category", "metric.computation_failed"},
                        {"signalId", sig_id},
                        {"metric", "rms_online_recalc"},
                        {"message", "Signal '" + sig_id + "' missing in dataset"},
                        {"evidencePath", utf8_path(target.run_result.metrics_path.value_or(target_path))},
                    });
                    continue;
                }
                SignalMetrics recalc_m;
                std::vector<Diagnostic> m_diags;
                if (!compute_signal_metrics(*s, online_win, recalc_m, m_diags)) {
                    passed = false;
                    exceedances.push_back({
                        {"category", "metric.computation_failed"},
                        {"signalId", sig_id},
                        {"metric", "rms_online_recalc"},
                        {"message", m_diags.empty() ? "metrics failed" : m_diags.front().message},
                        {"evidencePath", utf8_path(target.run_result.metrics_path.value_or(target_path))},
                    });
                    continue;
                }
                const double rel = rel_diff_online(online_m.rms, recalc_m.rms);
                const bool ok = (rel <= rms_recalc_rtol);
                online_checks.push_back({
                    {"signalId", sig_id},
                    {"onlineRms", online_m.rms},
                    {"recalcRms", recalc_m.rms},
                    {"relDiff", rel},
                    {"rtol", rms_recalc_rtol},
                    {"withinTolerance", ok},
                });
                if (!ok) {
                    passed = false;
                    exceedances.push_back({
                        {"category", "metric.online_rms_recalc_exceeded"},
                        {"signalId", sig_id},
                        {"metric", "rms_online_recalc"},
                        {"expected", online_m.rms},
                        {"actual", recalc_m.rms},
                        {"tolerance", rms_recalc_rtol * std::max(1e-30, std::abs(online_m.rms))},
                        {"message", "Online RMS mismatch for '" + sig_id + "'"},
                        {"evidencePath", utf8_path(target.run_result.metrics_path.value_or(target_path))},
                    });
                }
            }
        }
    } else if (check_metrics) {
        passed = false;
        exceedances.push_back({
            {"category", "metric.online_missing"},
            {"signalId", ""},
            {"metric", "metrics.json"},
            {"message", "Cannot run --check-metrics: target has no verified online signal metrics"},
            {"evidencePath", utf8_path(target_path)},
        });
    }

    nlohmann::json sigs_json = nlohmann::json::object();
    for (const auto& [id, m] : sig_metrics) sigs_json[id] = to_json(m);
    nlohmann::json thd_json = nlohmann::json::object();
    for (const auto& [id, t] : thd_results) thd_json[id] = to_json(t);

    nlohmann::json out_doc{
        {"ok", true},
        {"passed", passed},
        {"source", utf8_path(target_path)},
        {"isRunDirectory", target.is_run_directory},
        {"isComplete", target.run_result.is_complete},
        {"statisticalWindow", to_json(window)},
        {"signals", std::move(sigs_json)},
        {"thd", std::move(thd_json)},
        {"energy", energy_result.has_value() ? to_json(*energy_result) : nlohmann::json(nullptr)},
        {"onlineChecks", std::move(online_checks)},
        {"exceedances", std::move(exceedances)},
    };
    if (target.is_run_directory) {
        const auto& run = target.run_result;
        out_doc["format"] = run.manifest.format;
        out_doc["simulated"] = run.simulated;
        out_doc["verifiedPrefixD"] = run.verified_prefix_d;
        out_doc["lastCommitS"] = run.last_commit_s ? nlohmann::json(*run.last_commit_s) : nlohmann::json(nullptr);
        out_doc["eventCount"] = target.dataset.events.size();
        if (!run.manifest.workload.empty()) out_doc["workload"] = run.manifest.workload;
    }

    if (report_path.has_value()) {
        std::vector<Diagnostic> io_diags;
        if (!write_report_file(*report_path, out_doc, io_diags)) {
            return fail_diagnostics(4, utf8_path(*report_path), io_diags, json_mode);
        }
    }

    if (json_mode) {
        print_json(out_doc);
    } else {
        std::cout << std::setprecision(12)
                  << "METRICS SUMMARY (" << utf8_path(target_path) << ")\n"
                  << "  window: [" << window.start_time << ", " << window.end_time << "] s\n";
        if (!target.run_result.manifest.workload.empty()) {
            std::cout << "  workload: " << target.run_result.manifest.workload
                      << (target.run_result.simulated ? " (simulated)" : " (not simulated)")
                      << ", D=" << target.run_result.verified_prefix_d << '\n';
        }
        for (const auto& [id, m] : sig_metrics) {
            std::cout << "  - " << id << ": count=" << m.sample_count
                      << " mean=" << m.mean << " rms=" << m.rms
                      << " min=" << m.min << " max=" << m.max << '\n';
        }
        for (const auto& [id, t] : thd_results) {
            std::cout << "  - thd(" << id << "): f0=" << t.fundamental_hz
                      << " Hz thd=" << t.thd_percent << "% fundRms=" << t.fundamental_rms << '\n';
        }
        if (energy_result.has_value()) {
            std::cout << "  - energy: in=" << energy_result->input_energy_j
                      << " J out=" << energy_result->output_energy_j
                      << " J residual=" << energy_result->balance_residual_j << " J\n";
        }
        std::cout << "PASSED: " << (passed ? "true" : "false") << '\n';
    }

    return passed ? 0 : 3;
}

int run_compare_or_regression(const std::vector<fs::path>& args) {
    bool json_mode = false;
    bool use_regression_mode = false;
    RegressionOptions reg_opts;
    std::optional<fs::path> report_path;
    std::optional<double> steady_start;
    std::optional<double> steady_end;
    std::vector<std::string> thd_signals;
    ThdConfig thd_template;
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
            reg_opts.diff.time_tol = v;
        } else if (arg == "--rtol") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --rtol", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v < 0.0) {
                return usage_error("Invalid non-negative number for --rtol", json_mode);
            }
            reg_opts.diff.rtol = v;
        } else if (arg == "--report") {
            if (i + 1 >= args.size()) return usage_error("Missing path after --report", json_mode);
            report_path = args[++i];
            use_regression_mode = true;
        } else if (arg == "--check-metrics") {
            reg_opts.check_online_metrics = true;
            use_regression_mode = true;
        } else if (arg == "--rms-recalc-rtol") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --rms-recalc-rtol", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v < 0.0) {
                return usage_error("Invalid non-negative number for --rms-recalc-rtol", json_mode);
            }
            reg_opts.rms_recalc_rtol = v;
            use_regression_mode = true;
        } else if (arg == "--metric-rtol") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --metric-rtol", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v < 0.0) {
                return usage_error("Invalid non-negative number for --metric-rtol", json_mode);
            }
            reg_opts.metric_rtol = v;
            use_regression_mode = true;
        } else if (arg == "--steady-start") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --steady-start", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --steady-start", json_mode);
            }
            steady_start = v;
            use_regression_mode = true;
        } else if (arg == "--steady-end") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --steady-end", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --steady-end", json_mode);
            }
            steady_end = v;
            use_regression_mode = true;
        } else if (arg == "--thd-signal") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-signal", json_mode);
            thd_signals.push_back(path_to_arg(args[++i]));
            use_regression_mode = true;
        } else if (arg == "--thd-freq") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-freq", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v) || v <= 0.0) {
                return usage_error("Invalid positive number for --thd-freq", json_mode);
            }
            thd_template.fundamental_hz = v;
            use_regression_mode = true;
        } else if (arg == "--thd-steady-start") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-steady-start", json_mode);
            double v = 0.0;
            if (!parse_double_arg(path_to_arg(args[++i]), v)) {
                return usage_error("Invalid finite number for --thd-steady-start", json_mode);
            }
            thd_template.steady_start_time = v;
            use_regression_mode = true;
        } else if (arg == "--thd-cycles") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-cycles", json_mode);
            std::uint64_t n = 0;
            if (!parse_u64_arg(path_to_arg(args[++i]), n) || n == 0) {
                return usage_error("Invalid positive integer for --thd-cycles", json_mode);
            }
            thd_template.cycle_count = static_cast<std::size_t>(n);
            use_regression_mode = true;
        } else if (arg == "--thd-max-harmonic") {
            if (i + 1 >= args.size()) return usage_error("Missing value after --thd-max-harmonic", json_mode);
            std::uint64_t h = 0;
            if (!parse_u64_arg(path_to_arg(args[++i]), h) || h < 2 || h > UINT32_MAX) {
                return usage_error("Invalid integer >= 2 for --thd-max-harmonic", json_mode);
            }
            thd_template.max_harmonic = static_cast<std::uint32_t>(h);
            use_regression_mode = true;
        } else if (!arg.empty() && arg.front() == '-') {
            return usage_error("Unknown option: " + arg, json_mode);
        } else {
            positional.push_back(args[i]);
        }
    }

    if (steady_start.has_value() != steady_end.has_value()) {
        return usage_error("--steady-start and --steady-end must be specified together", json_mode);
    }
    if (steady_start.has_value()) {
        if (*steady_end <= *steady_start) {
            return usage_error("--steady-end must be greater than --steady-start", json_mode);
        }
        reg_opts.steady_window = StatisticalWindow{*steady_start, *steady_end, "variable_timestep_trapezoidal"};
    }
    for (const auto& sig_id : thd_signals) {
        reg_opts.thd_configs[sig_id] = thd_template;
    }

    if (positional.size() != 2) {
        return usage_error(
            "Usage: ddea_diff <baseline> <candidate> [--json] [--time-tol <sec>] [--rtol <val>]\n"
            "                 [--report <path>] [--check-metrics] [--rms-recalc-rtol <val>] [--metric-rtol <val>]\n"
            "                 [--steady-start <sec> --steady-end <sec>]\n"
            "   or: ddea_diff --metrics <run_dir_or_fixture> [--json] [--check-metrics] [--thd-signal <id> ...]\n"
            "   or: ddea_diff --export-raw <fixture.json> --out <path> [--format json|csv] [--window-start <sec> --window-end <sec>]",
            json_mode);
    }

    RunTarget baseline;
    std::vector<Diagnostic> diags;
    if (!load_run_target(positional[0], baseline, diags)) {
        return fail_diagnostics(2, utf8_path(positional[0]), diags, json_mode);
    }

    RunTarget candidate;
    diags.clear();
    if (!load_run_target(positional[1], candidate, diags)) {
        return fail_diagnostics(2, utf8_path(positional[1]), diags, json_mode);
    }

    if (!use_regression_mode && !baseline.is_run_directory && !candidate.is_run_directory) {
        // Exact Stage A1 output path
        const DiffReport report = compare_runs(baseline.dataset, candidate.dataset, reg_opts.diff);
        if (json_mode) {
            print_json(to_json(report));
        } else {
            std::cout << format_diff_report_text(report);
        }
        return report.equivalent ? 0 : 3;
    }

    const RegressionReport report = run_regression(baseline, candidate, reg_opts);
    const nlohmann::json report_json = to_json(report);
    if (report_path.has_value()) {
        std::vector<Diagnostic> io_diags;
        if (!write_report_file(*report_path, report_json, io_diags)) {
            return fail_diagnostics(4, utf8_path(*report_path), io_diags, json_mode);
        }
    }

    if (json_mode) {
        print_json(report_json);
    } else {
        std::cout << format_regression_report_text(report);
    }
    return report.passed ? 0 : 3;
}

int dispatch(const std::vector<fs::path>& args) {
    try {
        bool has_export = false;
        bool has_metrics = false;
        for (std::size_t i = 1; i < args.size(); ++i) {
            const std::string arg = path_to_arg(args[i]);
            if (arg == "--export-raw") {
                has_export = true;
                break;
            }
            if (arg == "--metrics") {
                has_metrics = true;
                break;
            }
        }
        if (has_export) {
            return run_export_raw(args);
        }
        if (has_metrics) {
            return run_metrics_mode(args);
        }
        return run_compare_or_regression(args);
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
