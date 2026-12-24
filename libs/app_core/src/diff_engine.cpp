#include <ddea/app/diff_engine.hpp>

#include <algorithm>
#include <cmath>
#include <iomanip>
#include <limits>
#include <set>
#include <sstream>
#include <unordered_map>

namespace ddea::app {
namespace {

bool json_values_equal(const nlohmann::json& a, const nlohmann::json& b, double register_rtol) noexcept {
    if ((a.is_number_integer() || a.is_number_unsigned()) &&
        (b.is_number_integer() || b.is_number_unsigned())) {
        if (a.is_number_unsigned() && b.is_number_unsigned()) {
            return a.get<std::uint64_t>() == b.get<std::uint64_t>();
        }
        if (a.is_number_integer() && b.is_number_integer()) {
            return a.get<std::int64_t>() == b.get<std::int64_t>();
        }
        if (a.is_number_unsigned()) {
            const auto bi = b.get<std::int64_t>();
            return bi >= 0 && a.get<std::uint64_t>() == static_cast<std::uint64_t>(bi);
        }
        const auto ai = a.get<std::int64_t>();
        return ai >= 0 && static_cast<std::uint64_t>(ai) == b.get<std::uint64_t>();
    }
    if (a.is_number() && b.is_number()) {
        const double da = a.get<double>();
        const double db = b.get<double>();
        if (!std::isfinite(da) || !std::isfinite(db)) return false;
        const double scale = std::max(1.0, std::max(std::abs(da), std::abs(db)));
        return std::abs(da - db) <= register_rtol * scale;
    }
    return a == b;
}

void diff_json_maps(const std::string& prefix,
                    const std::map<std::string, nlohmann::json>& a_map,
                    const std::map<std::string, nlohmann::json>& b_map,
                    double register_rtol,
                    std::vector<FieldDiff>& out) {
    std::set<std::string> keys;
    for (const auto& [k, _] : a_map) keys.insert(k);
    for (const auto& [k, _] : b_map) keys.insert(k);

    for (const auto& k : keys) {
        const auto it_a = a_map.find(k);
        const auto it_b = b_map.find(k);
        if (it_a == a_map.end()) {
            out.push_back(FieldDiff{prefix + "." + k, nullptr, it_b->second});
        } else if (it_b == b_map.end()) {
            out.push_back(FieldDiff{prefix + "." + k, it_a->second, nullptr});
        } else if (!json_values_equal(it_a->second, it_b->second, register_rtol)) {
            out.push_back(FieldDiff{prefix + "." + k, it_a->second, it_b->second});
        }
    }
}

struct EvalAtTime {
    bool in_range = false;
    bool has_jump = false;
    double value{};
    double left_value{};
    double right_value{};
};

EvalAtTime evaluate_series_at(const SignalSeries& series, double t) noexcept {
    const auto& s = series.samples;
    if (s.empty() || t < s.front().time || t > s.back().time) {
        return EvalAtTime{false, false, 0.0, 0.0, 0.0};
    }
    auto it = std::lower_bound(s.begin(), s.end(), t,
                               [](const WaveformSample& sample, double target) {
                                   return sample.time < target;
                               });
    if (it != s.end() && it->time == t) {
        const std::size_t idx = static_cast<std::size_t>(it - s.begin());
        if (it->side == SampleSide::Left && idx + 1 < s.size() &&
            s[idx + 1].time == t && s[idx + 1].side == SampleSide::Right) {
            return EvalAtTime{true, true, s[idx + 1].value, it->value, s[idx + 1].value};
        }
        return EvalAtTime{true, false, it->value, it->value, it->value};
    }

    // t lies strictly between *(it - 1) and *it.
    const auto& prev = *(it - 1);
    const auto& next = *it;
    const bool is_analog = (series.descriptor.kind == "analog");
    if (!is_analog) {
        return EvalAtTime{true, false, prev.value, prev.value, prev.value};
    }
    const double dt = next.time - prev.time;
    const double alpha = dt > 0.0 ? (t - prev.time) / dt : 0.0;
    const double val = prev.value + alpha * (next.value - prev.value);
    return EvalAtTime{true, false, val, val, val};
}

double signal_atol(SignalQuantity q, const DiffOptions& options) noexcept {
    switch (q) {
    case SignalQuantity::Voltage: return options.voltage_atol;
    case SignalQuantity::Current: return options.current_atol;
    default: return options.default_atol;
    }
}

SignalDiffSummary compare_signal_pair(const SignalSeries& a,
                                      const SignalSeries& b,
                                      const DiffOptions& options) {
    SignalDiffSummary summary;
    summary.signal_id = a.descriptor.id;
    summary.quantity = std::string(to_string(a.descriptor.quantity));
    summary.unit = a.descriptor.unit;

    if (a.descriptor.quantity != b.descriptor.quantity) {
        summary.status = "quantity_mismatch";
        summary.within_tolerance = false;
        return summary;
    }
    if (a.descriptor.unit != b.descriptor.unit) {
        summary.status = "unit_mismatch";
        summary.within_tolerance = false;
        return summary;
    }

    std::vector<double> grid;
    grid.reserve(a.samples.size() + b.samples.size());
    for (const auto& s : a.samples) grid.push_back(s.time);
    for (const auto& s : b.samples) grid.push_back(s.time);
    std::sort(grid.begin(), grid.end());
    grid.erase(std::unique(grid.begin(), grid.end()), grid.end());

    const double atol = signal_atol(a.descriptor.quantity, options);
    double max_abs = 0.0;
    double max_rel = 0.0;
    bool within = true;
    std::optional<double> first_exceed;
    std::size_t compared = 0;

    // For variable-timestep RMS of error over the overlapping time span.
    double err2_integral = 0.0;
    double err2_span = 0.0;
    double discrete_err2_sum = 0.0;
    std::optional<double> prev_t;
    double prev_err = 0.0;

    const auto record_point = [&](double t, double va, double vb,
                                bool close_interval, bool start_interval) {
        const double abs_err = std::abs(vb - va);
        const double rel_err = abs_err / std::max(1e-30, std::abs(va));
        const double tol = atol + options.rtol * std::abs(va);
        max_abs = std::max(max_abs, abs_err);
        max_rel = std::max(max_rel, rel_err);
        ++compared;
        if (abs_err > tol) {
            within = false;
            if (!first_exceed.has_value()) {
                first_exceed = t;
            }
        }
        discrete_err2_sum += abs_err * abs_err;
        if (close_interval && prev_t.has_value()) {
            const double dt = t - *prev_t;
            if (dt > 0.0) {
                const bool is_analog = (a.descriptor.kind == "analog" && b.descriptor.kind == "analog");
                if (is_analog) {
                    err2_integral += 0.5 * (prev_err * prev_err + abs_err * abs_err) * dt;
                } else {
                    err2_integral += (prev_err * prev_err) * dt;
                }
                err2_span += dt;
            }
        }
        if (start_interval) {
            prev_t = t;
            prev_err = abs_err;
        }
    };

    for (double t : grid) {
        const auto ea = evaluate_series_at(a, t);
        const auto eb = evaluate_series_at(b, t);

        if (!ea.in_range || !eb.in_range) {
            within = false;
            if (!first_exceed.has_value()) {
                first_exceed = t;
            }
            continue;
        }

        if (ea.has_jump != eb.has_jump) {
            within = false;
            if (!first_exceed.has_value()) {
                first_exceed = t;
            }
            if (ea.has_jump) {
                record_point(t, ea.left_value, eb.value, true, false);
                record_point(t, ea.right_value, eb.value, false, true);
            } else {
                record_point(t, ea.value, eb.left_value, true, false);
                record_point(t, ea.value, eb.right_value, false, true);
            }
        } else if (ea.has_jump) {
            // Strict side-by-side comparison at discontinuity: Left vs Left, Right vs Right.
            record_point(t, ea.left_value, eb.left_value, true, false);
            record_point(t, ea.right_value, eb.right_value, false, true);
        } else {
            record_point(t, ea.value, eb.value, true, true);
        }
    }

    summary.within_tolerance = within;
    summary.status = within ? "matched" : "exceeded";
    summary.max_abs_error = max_abs;
    summary.max_rel_error = max_rel;
    summary.first_exceed_time = first_exceed;
    summary.compared_points = compared;
    if (err2_span > 0.0) {
        summary.rms_error = std::sqrt(std::max(0.0, err2_integral / err2_span));
    } else if (compared > 0) {
        summary.rms_error = std::sqrt(discrete_err2_sum / static_cast<double>(compared));
    }
    return summary;
}

std::string format_key_summary(const EventKey& k) {
    std::ostringstream oss;
    oss << "(t=" << std::setprecision(12) << k.time_s
        << "s, tick=" << k.tick
        << ", microstep=" << k.microstep
        << ", priority=" << k.priority
        << ", stableId=\"" << k.stable_id << "\""
        << ", seq=" << k.sequence << ")";
    return oss.str();
}

} // namespace

DiffReport compare_runs(const WaveformDataset& baseline,
                        const WaveformDataset& candidate,
                        const DiffOptions& options) {
    DiffReport report;
    report.same_timescale = std::abs(baseline.timescale.tick_seconds - candidate.timescale.tick_seconds) <= 1e-15;

    std::vector<DiscreteEventRecord> events_a = baseline.events;
    std::vector<DiscreteEventRecord> events_b = candidate.events;

    const auto sort_less = [&](const DiscreteEventRecord& a, const DiscreteEventRecord& b) {
        return (report.same_timescale
                    ? compare_same_timescale(a.key, b.key)
                    : compare_physical_time(a.key, b.key, 0.0)) < 0;
    };
    const auto key_cmp = [&](const EventKey& a, const EventKey& b) -> int {
        return report.same_timescale
                   ? compare_same_timescale(a, b)
                   : compare_physical_time(a, b, options.time_tol);
    };

    std::stable_sort(events_a.begin(), events_a.end(), sort_less);
    std::stable_sort(events_b.begin(), events_b.end(), sort_less);

    report.baseline_event_count = events_a.size();
    report.candidate_event_count = events_b.size();

    const std::size_t common_events = std::min(events_a.size(), events_b.size());
    for (std::size_t i = 0; i < common_events; ++i) {
        const auto& ea = events_a[i];
        const auto& eb = events_b[i];
        const int c = key_cmp(ea.key, eb.key);
        if (c != 0) {
            auto& div = report.first_divergence;
            div.found = true;
            div.beat_index = i;
            div.baseline_event = ea;
            div.candidate_event = eb;
            if (ea.key.stable_id == eb.key.stable_id && ea.key.sequence == eb.key.sequence) {
                div.category = "event.timing_or_order_mismatch";
                div.message = "Event key timing/order mismatch at beat " + std::to_string(i) +
                              ": baseline " + format_key_summary(ea.key) +
                              " vs candidate " + format_key_summary(eb.key);
            } else if (c < 0) {
                div.category = "event.missing";
                div.message = "Baseline event missing or delayed in candidate at beat " + std::to_string(i) +
                              ": baseline " + format_key_summary(ea.key) +
                              " vs candidate " + format_key_summary(eb.key);
            } else {
                div.category = "event.unexpected";
                div.message = "Unexpected or early candidate event at beat " + std::to_string(i) +
                              ": baseline " + format_key_summary(ea.key) +
                              " vs candidate " + format_key_summary(eb.key);
            }
            break;
        }

        if (ea.source != eb.source) {
            auto& div = report.first_divergence;
            div.found = true;
            div.beat_index = i;
            div.category = "event.source_mismatch";
            div.baseline_event = ea;
            div.candidate_event = eb;
            div.field_diffs.push_back(FieldDiff{"source", ea.source, eb.source});
            div.message = "Event source mismatch at beat " + std::to_string(i) + " " +
                          format_key_summary(ea.key) + ": '" + ea.source + "' vs '" + eb.source + "'";
            break;
        }

        std::vector<FieldDiff> reg_diffs;
        diff_json_maps("registers", ea.registers, eb.registers, options.register_rtol, reg_diffs);
        std::vector<FieldDiff> state_diffs;
        diff_json_maps("stateChanges", ea.state_changes, eb.state_changes, options.register_rtol, state_diffs);

        if (!reg_diffs.empty() || !state_diffs.empty()) {
            auto& div = report.first_divergence;
            div.found = true;
            div.beat_index = i;
            div.category = !reg_diffs.empty() ? "event.register_mismatch" : "event.state_mismatch";
            div.baseline_event = ea;
            div.candidate_event = eb;
            div.field_diffs = std::move(reg_diffs);
            div.field_diffs.insert(div.field_diffs.end(),
                                   std::make_move_iterator(state_diffs.begin()),
                                   std::make_move_iterator(state_diffs.end()));
            div.message = "Register/state mismatch at beat " + std::to_string(i) + " " +
                          format_key_summary(ea.key);
            break;
        }
    }

    if (!report.first_divergence.found && events_a.size() != events_b.size()) {
        auto& div = report.first_divergence;
        div.found = true;
        div.beat_index = common_events;
        if (events_a.size() > events_b.size()) {
            div.category = "event.missing";
            div.baseline_event = events_a[common_events];
            div.message = "Candidate run ended early; missing baseline event at beat " +
                          std::to_string(common_events) + " " +
                          format_key_summary(events_a[common_events].key);
        } else {
            div.category = "event.unexpected";
            div.candidate_event = events_b[common_events];
            div.message = "Candidate run has extra trailing event at beat " +
                          std::to_string(common_events) + " " +
                          format_key_summary(events_b[common_events].key);
        }
    }

    // Continuous waveform comparison (independent of discrete event divergence).
    std::unordered_map<std::string, const SignalSeries*> b_map;
    for (const auto& sig : candidate.signals) {
        b_map.emplace(sig.descriptor.id, &sig);
    }
    std::set<std::string> visited_ids;
    bool all_waveforms_ok = true;

    for (const auto& sig_a : baseline.signals) {
        visited_ids.insert(sig_a.descriptor.id);
        const auto it_b = b_map.find(sig_a.descriptor.id);
        if (it_b == b_map.end()) {
            SignalDiffSummary s;
            s.signal_id = sig_a.descriptor.id;
            s.status = "missing_in_candidate";
            s.quantity = std::string(to_string(sig_a.descriptor.quantity));
            s.unit = sig_a.descriptor.unit;
            s.within_tolerance = false;
            all_waveforms_ok = false;
            report.waveform_summary.push_back(std::move(s));
        } else {
            auto s = compare_signal_pair(sig_a, *it_b->second, options);
            if (!s.within_tolerance) all_waveforms_ok = false;
            report.waveform_summary.push_back(std::move(s));
        }
    }

    for (const auto& sig_b : candidate.signals) {
        if (visited_ids.contains(sig_b.descriptor.id)) continue;
        SignalDiffSummary s;
        s.signal_id = sig_b.descriptor.id;
        s.status = "missing_in_baseline";
        s.quantity = std::string(to_string(sig_b.descriptor.quantity));
        s.unit = sig_b.descriptor.unit;
        s.within_tolerance = false;
        all_waveforms_ok = false;
        report.waveform_summary.push_back(std::move(s));
    }

    report.equivalent = !report.first_divergence.found && all_waveforms_ok;
    return report;
}

nlohmann::json to_json(const FieldDiff& diff) {
    return {
        {"field", diff.field},
        {"baseline", diff.baseline},
        {"candidate", diff.candidate},
    };
}

nlohmann::json to_json(const FirstDivergence& div) {
    nlohmann::json diffs = nlohmann::json::array();
    for (const auto& d : div.field_diffs) {
        diffs.push_back(to_json(d));
    }
    nlohmann::json obj{
        {"found", div.found},
        {"beatIndex", div.beat_index},
        {"category", div.category},
        {"message", div.message},
        {"baselineEvent", div.baseline_event.has_value() ? to_json(*div.baseline_event) : nlohmann::json(nullptr)},
        {"candidateEvent", div.candidate_event.has_value() ? to_json(*div.candidate_event) : nlohmann::json(nullptr)},
        {"fieldDiffs", std::move(diffs)},
    };
    return obj;
}

nlohmann::json to_json(const SignalDiffSummary& summary) {
    return {
        {"signalId", summary.signal_id},
        {"status", summary.status},
        {"quantity", summary.quantity},
        {"unit", summary.unit},
        {"withinTolerance", summary.within_tolerance},
        {"maxAbsError", summary.max_abs_error},
        {"maxRelError", summary.max_rel_error},
        {"rmsError", summary.rms_error},
        {"firstExceedTime", summary.first_exceed_time.has_value() ? nlohmann::json(*summary.first_exceed_time) : nlohmann::json(nullptr)},
        {"comparedPoints", summary.compared_points},
    };
}

nlohmann::json to_json(const DiffReport& report) {
    nlohmann::json waveforms = nlohmann::json::array();
    for (const auto& w : report.waveform_summary) {
        waveforms.push_back(to_json(w));
    }
    return {
        {"ok", true},
        {"equivalent", report.equivalent},
        {"sameTimescale", report.same_timescale},
        {"eventCount", {{"baseline", report.baseline_event_count}, {"candidate", report.candidate_event_count}}},
        {"firstDivergence", to_json(report.first_divergence)},
        {"waveformSummary", std::move(waveforms)},
    };
}

std::string format_diff_report_text(const DiffReport& report) {
    std::ostringstream oss;
    oss << std::setprecision(12);
    if (report.first_divergence.found) {
        const auto& div = report.first_divergence;
        oss << "FIRST DIVERGENCE\n"
            << "  beatIndex : " << div.beat_index << '\n'
            << "  category  : " << div.category << '\n'
            << "  message   : " << div.message << '\n';
        if (div.baseline_event.has_value()) {
            oss << "  baseline  : " << format_key_summary(div.baseline_event->key) << '\n';
        }
        if (div.candidate_event.has_value()) {
            oss << "  candidate : " << format_key_summary(div.candidate_event->key) << '\n';
        }
        for (const auto& fd : div.field_diffs) {
            oss << "  diff      : " << fd.field
                << " baseline=" << fd.baseline.dump()
                << " candidate=" << fd.candidate.dump() << '\n';
        }
    } else {
        oss << "FIRST DIVERGENCE\n"
            << "  none (all " << report.baseline_event_count << " discrete events & registers matched)\n";
    }

    oss << "\nWAVEFORM SUMMARY\n";
    for (const auto& w : report.waveform_summary) {
        oss << "  - " << w.signal_id << " [" << w.unit << "] status=" << w.status
            << " withinTolerance=" << (w.within_tolerance ? "true" : "false")
            << " maxAbs=" << w.max_abs_error
            << " rmsErr=" << w.rms_error;
        if (w.first_exceed_time.has_value()) {
            oss << " firstExceedTime=" << *w.first_exceed_time << "s";
        }
        oss << '\n';
    }
    oss << "\nEQUIVALENT: " << (report.equivalent ? "true" : "false") << '\n';
    return oss.str();
}

} // namespace ddea::app
