#include <ddea/app/regression.hpp>

#include <algorithm>
#include <cmath>
#include <iomanip>
#include <set>
#include <sstream>
#include <unordered_map>

namespace ddea::app {
namespace {

namespace fs = std::filesystem;

std::string path_to_utf8(const fs::path& p) {
    const auto u8 = p.generic_u8string();
    return {u8.begin(), u8.end()};
}

double signal_atol(SignalQuantity q, const DiffOptions& options) noexcept {
    switch (q) {
    case SignalQuantity::Voltage: return options.voltage_atol;
    case SignalQuantity::Current: return options.current_atol;
    default: return options.default_atol;
    }
}

double relative_diff(double expected, double actual) noexcept {
    const double diff = std::abs(actual - expected);
    if (std::abs(expected) > 1e-15) {
        return diff / std::abs(expected);
    }
    return (diff <= 1e-15) ? 0.0 : (diff / 1e-30);
}

std::string pick_evidence_path(const RunTarget& target, std::string_view category) {
    if (!target.is_run_directory) {
        return path_to_utf8(target.source_path);
    }
    const auto& rr = target.run_result;
    if (category == "incomplete") {
        if (rr.wave_gap_detected && rr.waves_dir.has_value()) {
            return path_to_utf8(*rr.waves_dir);
        }
        if (rr.diagnostics_path.has_value()) {
            return path_to_utf8(*rr.diagnostics_path);
        }
    } else if (category == "events") {
        if (rr.events_path.has_value()) {
            return path_to_utf8(*rr.events_path);
        }
    } else if (category == "waveform") {
        if (rr.waves_dir.has_value()) {
            return path_to_utf8(*rr.waves_dir);
        }
    } else if (category == "metrics") {
        if (rr.metrics_path.has_value()) {
            return path_to_utf8(*rr.metrics_path);
        }
        if (rr.waves_dir.has_value()) {
            return path_to_utf8(*rr.waves_dir);
        }
    }

    std::error_code ec;
    const fs::path manifest_path = target.source_path / "manifest.json";
    if (fs::is_regular_file(manifest_path, ec)) {
        return path_to_utf8(manifest_path);
    }
    return path_to_utf8(target.source_path);
}

RunEvidence build_evidence(const RunTarget& target) {
    RunEvidence ev;
    ev.source_path = target.source_path;
    ev.is_run_directory = target.is_run_directory;
    if (target.is_run_directory) {
        const auto& rr = target.run_result;
        ev.format = rr.manifest.format;
        ev.simulated = rr.simulated;
        ev.workload = rr.manifest.workload;
        ev.run_id = rr.manifest.run_id;
        ev.digest = rr.manifest.digest;
        ev.status = rr.manifest.status;
        ev.termination_reason = rr.manifest.termination_reason;
        ev.has_waveforms = rr.has_waveforms;
        ev.is_complete = rr.is_complete;
        ev.verified_prefix_d = rr.verified_prefix_d;
        ev.last_commit_s = rr.last_commit_s;
        ev.wave_gap_detected = rr.wave_gap_detected;
        ev.first_gap_block_seq = rr.first_gap_block_seq;
        ev.diagnostics_path = rr.diagnostics_path;
        ev.waves_dir = rr.waves_dir;
        ev.events_path = rr.events_path;
        ev.metrics_path = rr.metrics_path;
    } else {
        ev.format = "ddea.fixture/1";
        ev.run_id = target.dataset.fixture_id;
        ev.status = "completed";
        ev.has_waveforms = !target.dataset.signals.empty();
        ev.is_complete = true;
    }
    return ev;
}

std::optional<StatisticalWindow> resolve_comparison_window(const RunTarget& baseline,
                                                           const RunTarget& candidate,
                                                           const RegressionOptions& options) {
    if (options.steady_window.has_value()) {
        return options.steady_window;
    }
    if (candidate.is_run_directory &&
        candidate.run_result.recorded_metrics.has_value() &&
        candidate.run_result.recorded_metrics->statistical_window.has_value()) {
        return candidate.run_result.recorded_metrics->statistical_window;
    }
    if (baseline.is_run_directory &&
        baseline.run_result.recorded_metrics.has_value() &&
        baseline.run_result.recorded_metrics->statistical_window.has_value()) {
        return baseline.run_result.recorded_metrics->statistical_window;
    }

    const auto bw = default_statistical_window(baseline.dataset);
    const auto cw = default_statistical_window(candidate.dataset);
    if (bw.has_value() && cw.has_value()) {
        const double start = std::max(bw->start_time, cw->start_time);
        const double end = std::min(bw->end_time, cw->end_time);
        if (end > start) {
            return StatisticalWindow{start, end, "variable_timestep_trapezoidal"};
        }
        return bw;
    }
    if (bw.has_value()) return bw;
    return cw;
}

ThdConfig config_from_thd_result(const ThdResult& res) {
    ThdConfig cfg;
    cfg.fundamental_hz = res.fundamental_hz;
    cfg.steady_start_time = res.steady_start_time;
    cfg.cycle_count = res.cycle_count;
    cfg.min_harmonic = res.min_harmonic;
    cfg.max_harmonic = res.max_harmonic;
    cfg.resample_rate_hz = res.resample_rate_hz;
    cfg.antialias_strategy = res.antialias_strategy.empty()
                                 ? std::string("cell_average_boxcar")
                                 : res.antialias_strategy;
    return cfg;
}

void check_target_online_rms(const RunTarget& target,
                             bool is_candidate,
                             const StatisticalWindow& fallback_window,
                             const RegressionOptions& options,
                             std::unordered_map<std::string, SignalMetricComparison>& cmp_map,
                             std::vector<RegressionExceedance>& exceedances) {
    if (!options.check_online_metrics ||
        !target.is_run_directory ||
        !target.run_result.recorded_metrics.has_value()) {
        return;
    }
    const auto& rm = *target.run_result.recorded_metrics;
    const StatisticalWindow online_win = rm.statistical_window.has_value()
                                             ? *rm.statistical_window
                                             : fallback_window;
    const std::string ev_path = pick_evidence_path(target, "metrics");
    const std::string role_label = is_candidate ? "Candidate" : "Baseline";

    for (const auto& [sig_id, online_m] : rm.signals) {
        const SignalSeries* series = target.dataset.find_signal(sig_id);
        if (!series) {
            exceedances.push_back(RegressionExceedance{
                "metric.computation_failed",
                sig_id,
                "rms_online_recalc",
                online_m.rms,
                std::nullopt,
                options.rms_recalc_rtol,
                role_label + " signal '" + sig_id + "' listed in metrics.json is missing from verified waveforms",
                ev_path,
            });
            continue;
        }

        SignalMetrics recalc_m;
        std::vector<Diagnostic> diags;
        if (!compute_signal_metrics(*series, online_win, recalc_m, diags)) {
            const std::string reason = diags.empty() ? "metrics computation failed" : diags.front().message;
            exceedances.push_back(RegressionExceedance{
                "metric.computation_failed",
                sig_id,
                "rms_online_recalc",
                online_m.rms,
                std::nullopt,
                options.rms_recalc_rtol,
                role_label + " online RMS verification failed for '" + sig_id + "': " + reason,
                ev_path,
            });
            continue;
        }

        const double rel_diff = relative_diff(online_m.rms, recalc_m.rms);
        const bool ok = (rel_diff <= options.rms_recalc_rtol);

        if (auto it = cmp_map.find(sig_id); it != cmp_map.end()) {
            if (is_candidate) {
                it->second.candidate_online = online_m;
                it->second.online_rms_rel_diff = rel_diff;
                it->second.online_rms_within_tolerance = ok;
            } else {
                it->second.baseline_online = online_m;
                it->second.baseline_online_rms_rel_diff = rel_diff;
                it->second.baseline_online_rms_within_tolerance = ok;
            }
        }

        if (!ok) {
            const double tol_abs = options.rms_recalc_rtol * std::max(1e-30, std::abs(online_m.rms));
            std::ostringstream msg;
            msg << std::setprecision(12)
                << role_label << " signal '" << sig_id << "' online-vs-recalc RMS mismatch: "
                << "online=" << online_m.rms << ", recalc=" << recalc_m.rms
                << " (relDiff=" << rel_diff << " > rtol=" << options.rms_recalc_rtol << ")";
            exceedances.push_back(RegressionExceedance{
                "metric.online_rms_recalc_exceeded",
                sig_id,
                "rms_online_recalc",
                online_m.rms,
                recalc_m.rms,
                tol_abs,
                msg.str(),
                ev_path,
            });
        }
    }
}

} // namespace

RunTarget RunTarget::from_dataset(WaveformDataset ds, fs::path path) {
    RunTarget t;
    t.source_path = std::move(path);
    t.is_run_directory = false;
    t.dataset = std::move(ds);
    t.run_result.has_waveforms = !t.dataset.signals.empty();
    t.run_result.is_complete = true;
    t.run_result.simulated = true;
    t.run_result.manifest.status = "completed";
    t.run_result.manifest.run_id = t.dataset.fixture_id;
    return t;
}

RunTarget RunTarget::from_run_directory(RunDirectoryResult res) {
    RunTarget t;
    t.source_path = res.run_dir;
    t.is_run_directory = true;
    t.dataset = res.dataset;
    t.run_result = std::move(res);
    return t;
}

bool load_run_target(const fs::path& path,
                     RunTarget& out,
                     std::vector<Diagnostic>& diagnostics) {
    std::error_code ec;
    if (fs::is_directory(path, ec)) {
        RunDirectoryResult rr;
        if (!load_run_directory(path, rr)) {
            for (const auto& d : rr.diagnostics) {
                diagnostics.push_back(Diagnostic{
                    d.code.empty() ? "run.load_error" : d.code,
                    d.pointer,
                    "",
                    0,
                    d.message,
                });
            }
            if (diagnostics.empty()) {
                diagnostics.push_back(Diagnostic{
                    "run.load_error",
                    "",
                    "",
                    0,
                    "Failed to load run directory: " + path_to_utf8(path),
                });
            }
            return false;
        }
        out = RunTarget::from_run_directory(std::move(rr));
        return true;
    }

    WaveformDataset ds;
    if (!load_waveform_fixture(path, ds, diagnostics)) {
        return false;
    }
    out = RunTarget::from_dataset(std::move(ds), path);
    return true;
}

RegressionReport run_regression(const RunTarget& baseline,
                                const RunTarget& candidate,
                                const RegressionOptions& options) {
    RegressionReport report;
    report.baseline = build_evidence(baseline);
    report.candidate = build_evidence(candidate);

    // 1. Completeness & P1 non-simulated guards
    if (baseline.is_run_directory && !baseline.run_result.has_waveforms) {
        report.exceedances.push_back(RegressionExceedance{
            "run.no_waveforms",
            "",
            "hasWaveforms",
            1.0,
            0.0,
            0.0,
            "Baseline run directory has no verified waveforms (format=" +
                baseline.run_result.manifest.format + ")",
            pick_evidence_path(baseline, "no_waveforms"),
        });
    }
    if (candidate.is_run_directory && !candidate.run_result.has_waveforms) {
        report.exceedances.push_back(RegressionExceedance{
            "run.no_waveforms",
            "",
            "hasWaveforms",
            1.0,
            0.0,
            0.0,
            "Candidate run directory has no verified waveforms (format=" +
                candidate.run_result.manifest.format + ")",
            pick_evidence_path(candidate, "no_waveforms"),
        });
    }

    if (options.require_complete_runs) {
        if (baseline.is_run_directory && !baseline.run_result.is_complete) {
            std::ostringstream msg;
            msg << "Baseline run is incomplete (status=" << baseline.run_result.manifest.status
                << ", D=" << baseline.run_result.verified_prefix_d;
            if (baseline.run_result.last_commit_s.has_value()) {
                msg << ", S=" << *baseline.run_result.last_commit_s;
            }
            if (baseline.run_result.first_gap_block_seq.has_value()) {
                msg << ", firstGapBlock=" << *baseline.run_result.first_gap_block_seq;
            }
            msg << ")";
            report.exceedances.push_back(RegressionExceedance{
                "run.incomplete",
                "",
                "isComplete",
                1.0,
                0.0,
                0.0,
                msg.str(),
                pick_evidence_path(baseline, "incomplete"),
            });
        }
        if (candidate.is_run_directory && !candidate.run_result.is_complete) {
            std::ostringstream msg;
            msg << "Candidate run is incomplete (status=" << candidate.run_result.manifest.status
                << ", D=" << candidate.run_result.verified_prefix_d;
            if (candidate.run_result.last_commit_s.has_value()) {
                msg << ", S=" << *candidate.run_result.last_commit_s;
            }
            if (candidate.run_result.first_gap_block_seq.has_value()) {
                msg << ", firstGapBlock=" << *candidate.run_result.first_gap_block_seq;
            }
            msg << ")";
            report.exceedances.push_back(RegressionExceedance{
                "run.incomplete",
                "",
                "isComplete",
                1.0,
                0.0,
                0.0,
                msg.str(),
                pick_evidence_path(candidate, "incomplete"),
            });
        }
    }

    // 2. Phase 1: Discrete event & register alignment
    report.diff = compare_runs(baseline.dataset, candidate.dataset, options.diff);
    if (report.diff.first_divergence.found) {
        const auto& div = report.diff.first_divergence;
        std::string ev_path = pick_evidence_path(candidate, "events");
        if (div.category == "event.missing" && baseline.is_run_directory &&
            baseline.run_result.events_path.has_value()) {
            ev_path = pick_evidence_path(baseline, "events");
        }
        report.exceedances.push_back(RegressionExceedance{
            "event.divergence",
            "",
            div.category,
            std::nullopt,
            std::nullopt,
            std::nullopt,
            div.message,
            ev_path,
        });
    }

    // 3. Phase 2: Continuous waveform tolerance & headless metric recalculation
    for (const auto& ws : report.diff.waveform_summary) {
        if (ws.within_tolerance) continue;
        std::string category = "waveform.mismatch";
        std::string ev_path = pick_evidence_path(candidate, "waveform");
        if (ws.status == "exceeded") {
            category = "waveform.tolerance";
        } else if (ws.status == "missing_in_candidate" || ws.status == "missing_in_baseline") {
            category = "waveform.missing";
            if (ws.status == "missing_in_candidate" && baseline.is_run_directory) {
                ev_path = pick_evidence_path(baseline, "waveform");
            }
        }
        std::ostringstream msg;
        msg << std::setprecision(12)
            << "Waveform '" << ws.signal_id << "' status=" << ws.status
            << " maxAbsError=" << ws.max_abs_error
            << " rmsError=" << ws.rms_error;
        if (ws.first_exceed_time.has_value()) {
            msg << " firstExceedTime=" << *ws.first_exceed_time << "s";
        }
        report.exceedances.push_back(RegressionExceedance{
            category,
            ws.signal_id,
            "waveform",
            0.0,
            ws.max_abs_error,
            options.diff.rtol,
            msg.str(),
            ev_path,
        });
    }

    const bool both_have_signals =
        !baseline.dataset.signals.empty() && !candidate.dataset.signals.empty();
    if (both_have_signals) {
        const auto win_opt = resolve_comparison_window(baseline, candidate, options);
        if (win_opt.has_value()) {
            report.metrics_comparison.computed = true;
            report.metrics_comparison.window = *win_opt;

            std::unordered_map<std::string, SignalMetricComparison> cmp_map;
            std::vector<std::string> ordered_signal_ids;

            const std::string cand_wf_ev = pick_evidence_path(candidate, "waveform");
            for (const auto& base_sig : baseline.dataset.signals) {
                const auto& sig_id = base_sig.descriptor.id;
                const SignalSeries* cand_sig = candidate.dataset.find_signal(sig_id);
                if (!cand_sig) continue;

                SignalMetrics bm;
                SignalMetrics cm;
                std::vector<Diagnostic> b_diags;
                std::vector<Diagnostic> c_diags;
                if (!compute_signal_metrics(base_sig, *win_opt, bm, b_diags)) {
                    report.exceedances.push_back(RegressionExceedance{
                        "metric.computation_failed",
                        sig_id,
                        "signal_metrics",
                        std::nullopt,
                        std::nullopt,
                        std::nullopt,
                        "Baseline metrics failed for '" + sig_id + "': " +
                            (b_diags.empty() ? "unknown error" : b_diags.front().message),
                        pick_evidence_path(baseline, "waveform"),
                    });
                    continue;
                }
                if (!compute_signal_metrics(*cand_sig, *win_opt, cm, c_diags)) {
                    report.exceedances.push_back(RegressionExceedance{
                        "metric.computation_failed",
                        sig_id,
                        "signal_metrics",
                        std::nullopt,
                        std::nullopt,
                        std::nullopt,
                        "Candidate metrics failed for '" + sig_id + "': " +
                            (c_diags.empty() ? "unknown error" : c_diags.front().message),
                        cand_wf_ev,
                    });
                    continue;
                }

                SignalMetricComparison cmp;
                cmp.signal_id = sig_id;
                cmp.unit = base_sig.descriptor.unit;
                cmp.baseline = bm;
                cmp.candidate = cm;
                cmp.baseline_peak = std::max(std::abs(bm.min), std::abs(bm.max));
                cmp.candidate_peak = std::max(std::abs(cm.min), std::abs(cm.max));
                cmp.mean_rel_diff = relative_diff(bm.mean, cm.mean);
                cmp.rms_rel_diff = relative_diff(bm.rms, cm.rms);
                cmp.peak_rel_diff = relative_diff(cmp.baseline_peak, cmp.candidate_peak);

                const double atol = signal_atol(base_sig.descriptor.quantity, options.diff);
                const double mean_tol = atol + options.metric_rtol * std::abs(bm.mean);
                const double rms_tol = atol + options.metric_rtol * std::abs(bm.rms);
                const double peak_tol = atol + options.metric_rtol * cmp.baseline_peak;

                if (std::abs(cm.mean - bm.mean) > mean_tol) {
                    cmp.within_tolerance = false;
                    std::ostringstream msg;
                    msg << std::setprecision(12)
                        << "Signal '" << sig_id << "' steady mean exceeded tolerance: baseline="
                        << bm.mean << ", candidate=" << cm.mean << " (tol=" << mean_tol << ")";
                    report.exceedances.push_back(RegressionExceedance{
                        "metric.mean_exceeded",
                        sig_id,
                        "mean",
                        bm.mean,
                        cm.mean,
                        mean_tol,
                        msg.str(),
                        cand_wf_ev,
                    });
                }
                if (std::abs(cm.rms - bm.rms) > rms_tol) {
                    cmp.within_tolerance = false;
                    std::ostringstream msg;
                    msg << std::setprecision(12)
                        << "Signal '" << sig_id << "' RMS exceeded tolerance: baseline="
                        << bm.rms << ", candidate=" << cm.rms << " (tol=" << rms_tol << ")";
                    report.exceedances.push_back(RegressionExceedance{
                        "metric.rms_exceeded",
                        sig_id,
                        "rms",
                        bm.rms,
                        cm.rms,
                        rms_tol,
                        msg.str(),
                        cand_wf_ev,
                    });
                }
                if (std::abs(cmp.candidate_peak - cmp.baseline_peak) > peak_tol) {
                    cmp.within_tolerance = false;
                    std::ostringstream msg;
                    msg << std::setprecision(12)
                        << "Signal '" << sig_id << "' peak exceeded tolerance: baseline="
                        << cmp.baseline_peak << ", candidate=" << cmp.candidate_peak
                        << " (tol=" << peak_tol << ")";
                    report.exceedances.push_back(RegressionExceedance{
                        "metric.peak_exceeded",
                        sig_id,
                        "peak",
                        cmp.baseline_peak,
                        cmp.candidate_peak,
                        peak_tol,
                        msg.str(),
                        cand_wf_ev,
                    });
                }

                ordered_signal_ids.push_back(sig_id);
                cmp_map.emplace(sig_id, std::move(cmp));
            }

            // Online-vs-recalc RMS checks for candidate (and baseline if run directory has metrics.json)
            check_target_online_rms(candidate, true, *win_opt, options, cmp_map, report.exceedances);
            check_target_online_rms(baseline, false, *win_opt, options, cmp_map, report.exceedances);

            for (const auto& id : ordered_signal_ids) {
                report.metrics_comparison.signals.push_back(cmp_map.at(id));
            }
        }
    }

    // 4. THD comparisons & online THD verification
    std::map<std::string, ThdConfig> effective_thd_configs = options.thd_configs;
    if (options.check_online_metrics &&
        candidate.is_run_directory &&
        candidate.run_result.recorded_metrics.has_value()) {
        for (const auto& [sig_id, thd_res] : candidate.run_result.recorded_metrics->thd) {
            if (!effective_thd_configs.contains(sig_id)) {
                effective_thd_configs.emplace(sig_id, config_from_thd_result(thd_res));
            }
        }
    }

    for (const auto& [sig_id, thd_cfg] : effective_thd_configs) {
        const SignalSeries* cand_sig = candidate.dataset.find_signal(sig_id);
        const SignalSeries* base_sig = baseline.dataset.find_signal(sig_id);
        if (!cand_sig) {
            report.exceedances.push_back(RegressionExceedance{
                "metric.computation_failed",
                sig_id,
                "thd",
                std::nullopt,
                std::nullopt,
                options.thd_rtol,
                "Cannot compute THD: signal '" + sig_id + "' missing in candidate",
                pick_evidence_path(candidate, "metrics"),
            });
            continue;
        }

        ThdResult cand_thd;
        std::vector<Diagnostic> c_diags;
        if (!compute_thd(*cand_sig, thd_cfg, cand_thd, c_diags)) {
            report.exceedances.push_back(RegressionExceedance{
                "metric.computation_failed",
                sig_id,
                "thd",
                std::nullopt,
                std::nullopt,
                options.thd_rtol,
                "Candidate THD failed for '" + sig_id + "': " +
                    (c_diags.empty() ? "unknown error" : c_diags.front().message),
                pick_evidence_path(candidate, "metrics"),
            });
            continue;
        }

        ThdComparison tcmp;
        tcmp.signal_id = sig_id;
        tcmp.candidate = cand_thd;

        if (options.check_online_metrics &&
            candidate.is_run_directory &&
            candidate.run_result.recorded_metrics.has_value()) {
            const auto& online_map = candidate.run_result.recorded_metrics->thd;
            if (const auto it = online_map.find(sig_id); it != online_map.end()) {
                tcmp.candidate_online = it->second;
                // Recompute using exact online THD config if options.thd_configs overrode it
                ThdResult online_recalc = cand_thd;
                std::vector<Diagnostic> o_diags;
                const ThdConfig online_cfg = config_from_thd_result(it->second);
                bool recalc_ok = true;
                if (options.thd_configs.contains(sig_id)) {
                    recalc_ok = compute_thd(*cand_sig, online_cfg, online_recalc, o_diags);
                }
                if (recalc_ok) {
                    const double online_val = it->second.thd_ratio;
                    const double rel = relative_diff(online_val, online_recalc.thd_ratio);
                    const double tol = 1e-12 + options.thd_rtol * std::abs(online_val);
                    tcmp.online_thd_rel_diff = rel;
                    tcmp.online_thd_within_tolerance =
                        (std::abs(online_recalc.thd_ratio - online_val) <= tol);
                    if (!tcmp.online_thd_within_tolerance) {
                        std::ostringstream msg;
                        msg << std::setprecision(12)
                            << "Candidate '" << sig_id << "' online-vs-recalc THD ratio mismatch: "
                            << "online=" << online_val << ", recalc=" << online_recalc.thd_ratio
                            << " (tol=" << tol << ")";
                        report.exceedances.push_back(RegressionExceedance{
                            "metric.online_thd_recalc_exceeded",
                            sig_id,
                            "thd_online_recalc",
                            online_val,
                            online_recalc.thd_ratio,
                            tol,
                            msg.str(),
                            pick_evidence_path(candidate, "metrics"),
                        });
                    }
                }
            }
        }

        if (base_sig) {
            ThdResult base_thd;
            std::vector<Diagnostic> b_diags;
            if (!compute_thd(*base_sig, thd_cfg, base_thd, b_diags)) {
                report.exceedances.push_back(RegressionExceedance{
                    "metric.computation_failed",
                    sig_id,
                    "thd",
                    std::nullopt,
                    std::nullopt,
                    options.thd_rtol,
                    "Baseline THD failed for '" + sig_id + "': " +
                        (b_diags.empty() ? "unknown error" : b_diags.front().message),
                    pick_evidence_path(baseline, "metrics"),
                });
            } else {
                tcmp.baseline = base_thd;
                tcmp.thd_rel_diff = relative_diff(base_thd.thd_ratio, cand_thd.thd_ratio);
                const double tol = 1e-12 + options.thd_rtol * std::abs(base_thd.thd_ratio);
                tcmp.within_tolerance = (std::abs(cand_thd.thd_ratio - base_thd.thd_ratio) <= tol);
                if (!tcmp.within_tolerance) {
                    std::ostringstream msg;
                    msg << std::setprecision(12)
                        << "Signal '" << sig_id << "' THD ratio exceeded tolerance: baseline="
                        << base_thd.thd_ratio << ", candidate=" << cand_thd.thd_ratio
                        << " (tol=" << tol << ")";
                    report.exceedances.push_back(RegressionExceedance{
                        "metric.thd_exceeded",
                        sig_id,
                        "thdRatio",
                        base_thd.thd_ratio,
                        cand_thd.thd_ratio,
                        tol,
                        msg.str(),
                        pick_evidence_path(candidate, "waveform"),
                    });
                }
            }
        }

        report.metrics_comparison.computed = true;
        report.metrics_comparison.thd.push_back(std::move(tcmp));
    }

    // 5. Energy breakdown comparison & online energy verification
    std::optional<EnergyConfig> effective_energy_cfg = options.energy_config;
    std::optional<EnergyBreakdown> online_energy_breakdown;
    if (options.check_online_metrics &&
        candidate.is_run_directory &&
        candidate.run_result.recorded_metrics.has_value() &&
        candidate.run_result.recorded_metrics->energy.has_value()) {
        const auto& em = *candidate.run_result.recorded_metrics->energy;
        online_energy_breakdown = em.breakdown;
        if (!effective_energy_cfg.has_value() && em.config.has_value()) {
            effective_energy_cfg = em.config;
        }
    }

    if (effective_energy_cfg.has_value() && both_have_signals) {
        EnergyBreakdown cand_e;
        std::vector<Diagnostic> c_diags;
        const bool cand_ok = compute_energy_breakdown(candidate.dataset, *effective_energy_cfg, cand_e, c_diags);
        if (!cand_ok) {
            report.exceedances.push_back(RegressionExceedance{
                "metric.computation_failed",
                "",
                "energy",
                std::nullopt,
                std::nullopt,
                std::nullopt,
                "Candidate energy breakdown failed: " +
                    (c_diags.empty() ? "unknown error" : c_diags.front().message),
                pick_evidence_path(candidate, "metrics"),
            });
        } else {
            EnergyComparison ecmp;
            ecmp.candidate = cand_e;

            if (online_energy_breakdown.has_value() &&
                candidate.run_result.recorded_metrics->energy->config.has_value()) {
                ecmp.candidate_online = *online_energy_breakdown;
                EnergyBreakdown recalc_online_e = cand_e;
                bool online_recalc_ok = true;
                if (options.energy_config.has_value()) {
                    std::vector<Diagnostic> o_diags;
                    online_recalc_ok = compute_energy_breakdown(
                        candidate.dataset, *candidate.run_result.recorded_metrics->energy->config,
                        recalc_online_e, o_diags);
                }
                if (online_recalc_ok) {
                    const auto check_online_field = [&](const char* name, double online_v, double recalc_v) {
                        const double tol = options.energy_atol + options.energy_rtol * std::abs(online_v);
                        if (std::abs(recalc_v - online_v) > tol) {
                            ecmp.online_energy_within_tolerance = false;
                            std::ostringstream msg;
                            msg << std::setprecision(12)
                                << "Candidate online-vs-recalc energy " << name << " mismatch: online="
                                << online_v << ", recalc=" << recalc_v << " (tol=" << tol << ")";
                            report.exceedances.push_back(RegressionExceedance{
                                "metric.online_energy_recalc_exceeded",
                                "",
                                name,
                                online_v,
                                recalc_v,
                                tol,
                                msg.str(),
                                pick_evidence_path(candidate, "metrics"),
                            });
                        }
                    };
                    check_online_field("inputEnergyJ", online_energy_breakdown->input_energy_j, recalc_online_e.input_energy_j);
                    check_online_field("outputEnergyJ", online_energy_breakdown->output_energy_j, recalc_online_e.output_energy_j);
                    check_online_field("balanceResidualJ", online_energy_breakdown->balance_residual_j, recalc_online_e.balance_residual_j);
                }
            }

            EnergyBreakdown base_e;
            std::vector<Diagnostic> b_diags;
            if (!compute_energy_breakdown(baseline.dataset, *effective_energy_cfg, base_e, b_diags)) {
                report.exceedances.push_back(RegressionExceedance{
                    "metric.computation_failed",
                    "",
                    "energy",
                    std::nullopt,
                    std::nullopt,
                    std::nullopt,
                    "Baseline energy breakdown failed: " +
                        (b_diags.empty() ? "unknown error" : b_diags.front().message),
                    pick_evidence_path(baseline, "metrics"),
                });
            } else {
                ecmp.baseline = base_e;
                ecmp.input_diff = std::abs(cand_e.input_energy_j - base_e.input_energy_j);
                ecmp.output_diff = std::abs(cand_e.output_energy_j - base_e.output_energy_j);
                ecmp.residual_diff = std::abs(cand_e.balance_residual_j - base_e.balance_residual_j);

                const auto check_base_field = [&](const char* name, double base_v, double cand_v) {
                    const double tol = options.energy_atol + options.energy_rtol * std::abs(base_v);
                    if (std::abs(cand_v - base_v) > tol) {
                        ecmp.within_tolerance = false;
                        std::ostringstream msg;
                        msg << std::setprecision(12)
                            << "Energy " << name << " exceeded tolerance: baseline="
                            << base_v << ", candidate=" << cand_v << " (tol=" << tol << ")";
                        report.exceedances.push_back(RegressionExceedance{
                            "metric.energy_exceeded",
                            "",
                            name,
                            base_v,
                            cand_v,
                            tol,
                            msg.str(),
                            pick_evidence_path(candidate, "metrics"),
                        });
                    }
                };
                check_base_field("inputEnergyJ", base_e.input_energy_j, cand_e.input_energy_j);
                check_base_field("outputEnergyJ", base_e.output_energy_j, cand_e.output_energy_j);
                check_base_field("balanceResidualJ", base_e.balance_residual_j, cand_e.balance_residual_j);
            }

            report.metrics_comparison.computed = true;
            report.metrics_comparison.energy = std::move(ecmp);
        }
    }

    report.passed = report.diff.equivalent && report.exceedances.empty();
    return report;
}

nlohmann::json to_json(const RunEvidence& evidence) {
    nlohmann::json obj{
        {"sourcePath", path_to_utf8(evidence.source_path)},
        {"isRunDirectory", evidence.is_run_directory},
        {"format", evidence.format},
        {"runId", evidence.run_id},
        {"digest", evidence.digest},
        {"status", evidence.status},
        {"hasWaveforms", evidence.has_waveforms},
        {"isComplete", evidence.is_complete},
        {"verifiedPrefixD", evidence.verified_prefix_d},
        {"waveGapDetected", evidence.wave_gap_detected},
    };
    if (evidence.is_run_directory) obj["simulated"] = evidence.simulated;
    if (!evidence.workload.empty()) obj["workload"] = evidence.workload;
    if (!evidence.termination_reason.empty()) {
        obj["terminationReason"] = evidence.termination_reason;
    }
    if (evidence.last_commit_s.has_value()) {
        obj["lastCommitS"] = *evidence.last_commit_s;
    } else {
        obj["lastCommitS"] = nullptr;
    }
    if (evidence.first_gap_block_seq.has_value()) {
        obj["firstGapBlockSeq"] = *evidence.first_gap_block_seq;
    }
    if (evidence.diagnostics_path.has_value()) {
        obj["diagnosticsPath"] = path_to_utf8(*evidence.diagnostics_path);
    } else {
        obj["diagnosticsPath"] = nullptr;
    }
    if (evidence.waves_dir.has_value()) {
        obj["wavesDir"] = path_to_utf8(*evidence.waves_dir);
    } else {
        obj["wavesDir"] = nullptr;
    }
    if (evidence.events_path.has_value()) {
        obj["eventsPath"] = path_to_utf8(*evidence.events_path);
    } else {
        obj["eventsPath"] = nullptr;
    }
    if (evidence.metrics_path.has_value()) {
        obj["metricsPath"] = path_to_utf8(*evidence.metrics_path);
    } else {
        obj["metricsPath"] = nullptr;
    }
    return obj;
}

nlohmann::json to_json(const RegressionExceedance& exc) {
    return {
        {"category", exc.category},
        {"signalId", exc.signal_id},
        {"metric", exc.metric},
        {"expected", exc.expected.has_value() ? nlohmann::json(*exc.expected) : nlohmann::json(nullptr)},
        {"actual", exc.actual.has_value() ? nlohmann::json(*exc.actual) : nlohmann::json(nullptr)},
        {"tolerance", exc.tolerance.has_value() ? nlohmann::json(*exc.tolerance) : nlohmann::json(nullptr)},
        {"message", exc.message},
        {"evidencePath", exc.evidence_path},
    };
}

nlohmann::json to_json(const SignalMetricComparison& cmp) {
    nlohmann::json obj{
        {"signalId", cmp.signal_id},
        {"unit", cmp.unit},
        {"baseline", to_json(cmp.baseline)},
        {"candidate", to_json(cmp.candidate)},
        {"baselinePeak", cmp.baseline_peak},
        {"candidatePeak", cmp.candidate_peak},
        {"meanRelDiff", cmp.mean_rel_diff},
        {"rmsRelDiff", cmp.rms_rel_diff},
        {"peakRelDiff", cmp.peak_rel_diff},
        {"withinTolerance", cmp.within_tolerance},
        {"onlineRmsWithinTolerance", cmp.online_rms_within_tolerance},
    };
    if (cmp.candidate_online.has_value()) {
        obj["candidateOnline"] = to_json(*cmp.candidate_online);
    }
    if (cmp.online_rms_rel_diff.has_value()) {
        obj["onlineRmsRelDiff"] = *cmp.online_rms_rel_diff;
    }
    if (cmp.baseline_online.has_value()) {
        obj["baselineOnline"] = to_json(*cmp.baseline_online);
    }
    if (cmp.baseline_online_rms_rel_diff.has_value()) {
        obj["baselineOnlineRmsRelDiff"] = *cmp.baseline_online_rms_rel_diff;
    }
    return obj;
}

nlohmann::json to_json(const ThdComparison& cmp) {
    nlohmann::json obj{
        {"signalId", cmp.signal_id},
        {"baseline", to_json(cmp.baseline)},
        {"candidate", to_json(cmp.candidate)},
        {"thdRelDiff", cmp.thd_rel_diff},
        {"withinTolerance", cmp.within_tolerance},
        {"onlineThdWithinTolerance", cmp.online_thd_within_tolerance},
    };
    if (cmp.candidate_online.has_value()) {
        obj["candidateOnline"] = to_json(*cmp.candidate_online);
    }
    if (cmp.online_thd_rel_diff.has_value()) {
        obj["onlineThdRelDiff"] = *cmp.online_thd_rel_diff;
    }
    return obj;
}

nlohmann::json to_json(const EnergyComparison& cmp) {
    nlohmann::json obj{
        {"baseline", to_json(cmp.baseline)},
        {"candidate", to_json(cmp.candidate)},
        {"inputDiff", cmp.input_diff},
        {"outputDiff", cmp.output_diff},
        {"residualDiff", cmp.residual_diff},
        {"withinTolerance", cmp.within_tolerance},
        {"onlineEnergyWithinTolerance", cmp.online_energy_within_tolerance},
    };
    if (cmp.candidate_online.has_value()) {
        obj["candidateOnline"] = to_json(*cmp.candidate_online);
    }
    return obj;
}

nlohmann::json to_json(const MetricsComparisonSummary& summary) {
    nlohmann::json sigs = nlohmann::json::array();
    for (const auto& s : summary.signals) sigs.push_back(to_json(s));
    nlohmann::json thds = nlohmann::json::array();
    for (const auto& t : summary.thd) thds.push_back(to_json(t));

    nlohmann::json obj{
        {"computed", summary.computed},
        {"window", summary.window.has_value() ? to_json(*summary.window) : nlohmann::json(nullptr)},
        {"signals", std::move(sigs)},
        {"thd", std::move(thds)},
    };
    if (summary.energy.has_value()) {
        obj["energy"] = to_json(*summary.energy);
    } else {
        obj["energy"] = nullptr;
    }
    return obj;
}

nlohmann::json to_json(const RegressionReport& report) {
    nlohmann::json obj = to_json(report.diff);
    obj["schemaVersion"] = report.schema_version;
    obj["reportType"] = report.report_type;
    obj["passed"] = report.passed;
    obj["baseline"] = to_json(report.baseline);
    obj["candidate"] = to_json(report.candidate);
    obj["metricsComparison"] = to_json(report.metrics_comparison);

    nlohmann::json excs = nlohmann::json::array();
    for (const auto& e : report.exceedances) {
        excs.push_back(to_json(e));
    }
    obj["exceedances"] = std::move(excs);
    return obj;
}

std::string format_regression_report_text(const RegressionReport& report) {
    std::ostringstream oss;
    oss << std::setprecision(12);
    oss << format_diff_report_text(report.diff);

    oss << "\nRUN EVIDENCE\n"
        << "  baseline  : " << path_to_utf8(report.baseline.source_path)
        << " (status=" << report.baseline.status
        << (report.baseline.workload.empty() ? "" : ", workload=" + report.baseline.workload +
            (report.baseline.simulated ? " (simulated)" : " (not simulated)"))
        << ", complete=" << (report.baseline.is_complete ? "true" : "false")
        << ", D=" << report.baseline.verified_prefix_d << ")\n"
        << "  candidate : " << path_to_utf8(report.candidate.source_path)
        << " (status=" << report.candidate.status
        << (report.candidate.workload.empty() ? "" : ", workload=" + report.candidate.workload +
            (report.candidate.simulated ? " (simulated)" : " (not simulated)"))
        << ", complete=" << (report.candidate.is_complete ? "true" : "false")
        << ", D=" << report.candidate.verified_prefix_d << ")\n";

    if (report.metrics_comparison.computed) {
        oss << "\nMETRICS COMPARISON\n";
        for (const auto& s : report.metrics_comparison.signals) {
            oss << "  - " << s.signal_id << " [" << s.unit << "]"
                << " meanRel=" << s.mean_rel_diff
                << " rmsRel=" << s.rms_rel_diff
                << " peakRel=" << s.peak_rel_diff;
            if (s.online_rms_rel_diff.has_value()) {
                oss << " onlineRmsRel=" << *s.online_rms_rel_diff;
            }
            oss << '\n';
        }
        for (const auto& t : report.metrics_comparison.thd) {
            oss << "  - thd(" << t.signal_id << ") candidate=" << t.candidate.thd_percent
                << "% thdRelDiff=" << t.thd_rel_diff << '\n';
        }
    }

    if (!report.exceedances.empty()) {
        oss << "\nEXCEEDANCES (" << report.exceedances.size() << ")\n";
        for (const auto& e : report.exceedances) {
            oss << "  * [" << e.category << "]";
            if (!e.signal_id.empty()) oss << " signal=" << e.signal_id;
            if (!e.metric.empty()) oss << " metric=" << e.metric;
            oss << " : " << e.message
                << " (evidence=" << e.evidence_path << ")\n";
        }
    }
    oss << "\nPASSED: " << (report.passed ? "true" : "false") << '\n';
    return oss.str();
}

} // namespace ddea::app
