#include "check.hpp"

#include <ddea/app/diff_engine.hpp>
#include <ddea/app/fixture_loader.hpp>

#include <algorithm>
#include <cmath>
#include <exception>
#include <filesystem>
#include <iostream>
#include <string>
#include <vector>

namespace {

namespace fs = std::filesystem;
using namespace ddea::app;

fs::path fixtures_dir() {
    return fs::path(DDEA_SOURCE_DIR) / "tests" / "app" / "fixtures";
}

const SignalDiffSummary* find_signal_summary(const DiffReport& report, std::string_view id) {
    for (const auto& s : report.waveform_summary) {
        if (s.signal_id == id) return &s;
    }
    return nullptr;
}

void test_identical_run_equivalence() {
    WaveformDataset buck;
    std::vector<Diagnostic> diags;
    CHECK(load_waveform_fixture(fixtures_dir() / "b0_buck_reference.json", buck, diags));

    const DiffReport report = compare_runs(buck, buck);
    CHECK(report.equivalent);
    CHECK(report.same_timescale);
    CHECK(!report.first_divergence.found);
    CHECK(report.baseline_event_count == buck.events.size());
    CHECK(report.candidate_event_count == buck.events.size());
    CHECK(report.waveform_summary.size() == 4);
    for (const auto& s : report.waveform_summary) {
        CHECK(s.status == "matched");
        CHECK(s.within_tolerance);
        CHECK(s.max_abs_error == 0.0);
    }
}

void test_first_divergence_immune_to_continuous_drift() {
    WaveformDataset a;
    WaveformDataset b;
    std::vector<Diagnostic> diags;
    CHECK(load_waveform_fixture(fixtures_dir() / "diff_event_diverge_a.json", a, diags));
    CHECK(load_waveform_fixture(fixtures_dir() / "diff_event_diverge_b.json", b, diags));

    const DiffReport report = compare_runs(a, b);
    CHECK(!report.equivalent);
    CHECK(report.same_timescale);
    CHECK(report.first_divergence.found);
    CHECK(report.first_divergence.beat_index == 4);
    CHECK(report.first_divergence.category == "event.register_mismatch");
    CHECK(report.first_divergence.baseline_event.has_value());
    CHECK(report.first_divergence.candidate_event.has_value());
    CHECK(report.first_divergence.baseline_event->key.tick == 1030);
    CHECK(report.first_divergence.baseline_event->key.microstep == 0);
    CHECK(report.first_divergence.baseline_event->key.priority == 2);
    CHECK(report.first_divergence.baseline_event->key.stable_id == "buck/pi/ready");
    CHECK(report.first_divergence.baseline_event->key.sequence == 1);

    bool saw_shadow = false;
    bool saw_duty = false;
    for (const auto& fd : report.first_divergence.field_diffs) {
        if (fd.field == "registers.shadow") {
            CHECK(fd.baseline == 510 && fd.candidate == 490);
            saw_shadow = true;
        }
        if (fd.field == "registers.duty") {
            CHECK(std::abs(fd.baseline.get<double>() - 0.51) < 1e-12);
            CHECK(std::abs(fd.candidate.get<double>() - 0.49) < 1e-12);
            saw_duty = true;
        }
    }
    CHECK(saw_shadow && saw_duty);

    // Waveform summary still reports downstream continuous drift independently.
    const auto* vout = find_signal_summary(report, "v_out");
    const auto* il = find_signal_summary(report, "i_l");
    const auto* vsw = find_signal_summary(report, "v_sw");
    CHECK(vout != nullptr && il != nullptr && vsw != nullptr);
    CHECK(!vout->within_tolerance && vout->status == "exceeded" && vout->max_abs_error > 1.0);
    CHECK(!il->within_tolerance && il->status == "exceeded" && il->max_abs_error > 0.5);
    CHECK(!vsw->within_tolerance && vsw->status == "exceeded");
}

void test_canonical_event_sorting_and_state_diff() {
    WaveformDataset a;
    a.fixture_id = "sort_a";
    a.timescale = {"s", 1e-8, 0.0};
    a.signals = {
        {{"v", "V", SignalQuantity::Voltage, "V", "analog"},
         {{0.0, SampleSide::Continuous, 1.0}, {1e-5, SampleSide::Continuous, 1.0}}},
    };
    a.events = {
        {{1e-5, 1000, 1, 1, "adc/sample", 1}, "adc", {{"code", 2048}}, {{"armed", true}}},
        {{1e-5, 1000, 0, 0, "pwm/load", 1}, "pwm", {{"active", 500}}, {}},
    };

    // Reverse input order in candidate; canonical sort must match beat 0 and beat 1.
    WaveformDataset b = a;
    std::reverse(b.events.begin(), b.events.end());
    CHECK(compare_runs(a, b).equivalent);

    // State change difference at beat 1 (after sorting): target "adc/sample" explicitly.
    auto adc_it = std::find_if(b.events.begin(), b.events.end(), [](const DiscreteEventRecord& ev) {
        return ev.key.stable_id == "adc/sample";
    });
    CHECK(adc_it != b.events.end());
    adc_it->state_changes["armed"] = false;
    const DiffReport r_state = compare_runs(a, b);
    CHECK(!r_state.equivalent);
    CHECK(r_state.first_divergence.found);
    CHECK(r_state.first_divergence.beat_index == 1);
    CHECK(r_state.first_divergence.category == "event.state_mismatch");
    CHECK(r_state.first_divergence.field_diffs.size() == 1);
    CHECK(r_state.first_divergence.field_diffs[0].field == "stateChanges.armed");
}

void test_cross_timescale_time_tol() {
    WaveformDataset a;
    a.fixture_id = "ts_a";
    a.timescale = {"s", 1e-8, 0.0};
    a.signals = {
        {{"v", "V", SignalQuantity::Voltage, "V", "analog"},
         {{0.0, SampleSide::Continuous, 5.0}, {2e-5, SampleSide::Continuous, 5.0}}},
    };
    a.events = {
        {{1.0e-5, 1000, 0, 0, "pwm/load", 0}, "pwm", {{"active", 500}}, {}},
    };

    WaveformDataset b = a;
    b.timescale = {"s", 1e-7, 0.0}; // Different tickSeconds -> physical-time alignment
    b.events[0].key.tick = 100;
    b.events[0].key.time_s = 1.0e-5 + 0.5e-12; // Within default 1e-12 s tolerance

    DiffOptions loose;
    loose.time_tol = 1e-12;
    const DiffReport r_match = compare_runs(a, b, loose);
    CHECK(!r_match.same_timescale);
    CHECK(r_match.equivalent);
    CHECK(!r_match.first_divergence.found);

    DiffOptions strict;
    strict.time_tol = 1e-13;
    const DiffReport r_div = compare_runs(a, b, strict);
    CHECK(!r_div.same_timescale);
    CHECK(!r_div.equivalent);
    CHECK(r_div.first_divergence.found);
    CHECK(r_div.first_divergence.beat_index == 0);
    CHECK(r_div.first_divergence.category == "event.timing_or_order_mismatch");
}

void test_tail_length_and_missing_unexpected_events() {
    WaveformDataset base;
    base.fixture_id = "tail";
    base.timescale = {"s", 1e-8, 0.0};
    base.signals = {
        {{"v", "V", SignalQuantity::Voltage, "V", "analog"},
         {{0.0, SampleSide::Continuous, 1.0}, {2e-5, SampleSide::Continuous, 1.0}}},
    };
    base.events = {
        {{0.0, 0, 0, 0, "ev/0", 0}, "pwm", {}, {}},
        {{1e-5, 1000, 0, 0, "ev/1", 1}, "pwm", {}, {}},
    };

    // Candidate missing trailing event -> beat_index = 1, event.missing
    {
        WaveformDataset cand = base;
        cand.events.pop_back();
        const DiffReport r = compare_runs(base, cand);
        CHECK(!r.equivalent);
        CHECK(r.first_divergence.found);
        CHECK(r.first_divergence.beat_index == 1);
        CHECK(r.first_divergence.category == "event.missing");
        CHECK(r.first_divergence.baseline_event.has_value());
        CHECK(!r.first_divergence.candidate_event.has_value());
        CHECK(r.first_divergence.baseline_event->key.stable_id == "ev/1");
    }

    // Candidate has extra trailing event -> beat_index = 2, event.unexpected
    {
        WaveformDataset cand = base;
        cand.events.push_back({{2e-5, 2000, 0, 0, "ev/2", 2}, "pwm", {}, {}});
        const DiffReport r = compare_runs(base, cand);
        CHECK(!r.equivalent);
        CHECK(r.first_divergence.found);
        CHECK(r.first_divergence.beat_index == 2);
        CHECK(r.first_divergence.category == "event.unexpected");
        CHECK(!r.first_divergence.baseline_event.has_value());
        CHECK(r.first_divergence.candidate_event.has_value());
        CHECK(r.first_divergence.candidate_event->key.stable_id == "ev/2");
    }

    // Priority mismatch at same tick & microstep -> event.timing_or_order_mismatch
    {
        WaveformDataset cand = base;
        cand.events[1].key.priority = 3;
        const DiffReport r = compare_runs(base, cand);
        CHECK(!r.equivalent);
        CHECK(r.first_divergence.found);
        CHECK(r.first_divergence.beat_index == 1);
        CHECK(r.first_divergence.category == "event.timing_or_order_mismatch");
    }
}

void test_waveform_summary_mismatches_and_grids() {
    WaveformDataset a;
    a.fixture_id = "wf_a";
    a.timescale = {"s", 1e-8, 0.0};
    a.signals = {
        {{"v_lin", "Linear", SignalQuantity::Voltage, "V", "analog"},
         {{0.0, SampleSide::Continuous, 0.0}, {1e-3, SampleSide::Continuous, 10.0}}},
        {{"i_only_a", "Only A", SignalQuantity::Current, "A", "analog"},
         {{0.0, SampleSide::Continuous, 1.0}, {1e-3, SampleSide::Continuous, 1.0}}},
        {{"p_mismatch", "Power", SignalQuantity::Power, "W", "analog"},
         {{0.0, SampleSide::Continuous, 12.0}, {1e-3, SampleSide::Continuous, 12.0}}},
    };

    WaveformDataset b;
    b.fixture_id = "wf_b";
    b.timescale = {"s", 1e-8, 0.0};
    b.signals = {
        // Different grid points on exact same linear line -> matched!
        {{"v_lin", "Linear", SignalQuantity::Voltage, "V", "analog"},
         {{0.0, SampleSide::Continuous, 0.0},
          {3e-4, SampleSide::Continuous, 3.0},
          {7e-4, SampleSide::Continuous, 7.0},
          {1e-3, SampleSide::Continuous, 10.0}}},
        {{"v_only_b", "Only B", SignalQuantity::Voltage, "V", "analog"},
         {{0.0, SampleSide::Continuous, 2.0}, {1e-3, SampleSide::Continuous, 2.0}}},
        {{"p_mismatch", "Power", SignalQuantity::Energy, "J", "analog"},
         {{0.0, SampleSide::Continuous, 12.0}, {1e-3, SampleSide::Continuous, 12.0}}},
    };

    const DiffReport r = compare_runs(a, b);
    CHECK(!r.equivalent);
    CHECK(!r.first_divergence.found);

    const auto* v_lin = find_signal_summary(r, "v_lin");
    const auto* only_a = find_signal_summary(r, "i_only_a");
    const auto* only_b = find_signal_summary(r, "v_only_b");
    const auto* p_mis = find_signal_summary(r, "p_mismatch");
    CHECK(v_lin != nullptr && only_a != nullptr && only_b != nullptr && p_mis != nullptr);
    CHECK(v_lin->status == "matched" && v_lin->within_tolerance && v_lin->max_abs_error < 1e-12);
    CHECK(only_a->status == "missing_in_candidate" && !only_a->within_tolerance);
    CHECK(only_b->status == "missing_in_baseline" && !only_b->within_tolerance);
    CHECK(p_mis->status == "quantity_mismatch" && !p_mis->within_tolerance);
}

void test_analog_jump_rms_error_regression() {
    WaveformDataset a;
    a.fixture_id = "jump_rms_a";
    a.timescale = {"s", 1e-8, 0.0};
    a.signals = {
        {{"v_step", "Step Voltage", SignalQuantity::Voltage, "V", "analog"},
         {
             {0.0, SampleSide::Continuous, 0.0},
             {1.0, SampleSide::Left, 0.0},
             {1.0, SampleSide::Right, 10.0},
             {2.0, SampleSide::Continuous, 10.0},
         }},
    };

    WaveformDataset b = a;
    b.fixture_id = "jump_rms_b";
    b.signals[0].samples[2].value = 20.0; // Right at t=1.0
    b.signals[0].samples[3].value = 20.0; // Continuous at t=2.0

    const DiffReport r = compare_runs(a, b);
    CHECK(!r.equivalent);
    const auto* sig = find_signal_summary(r, "v_step");
    CHECK(sig != nullptr);
    CHECK(sig->status == "exceeded");
    CHECK(!sig->within_tolerance);
    CHECK(sig->first_exceed_time.has_value());
    CHECK(std::abs(*sig->first_exceed_time - 1.0) < 1e-12);
    CHECK(std::abs(sig->max_abs_error - 10.0) < 1e-12);
    // Error is 0 on [0, 1] and 10 on [1, 2] -> RMS = sqrt((0*1 + 100*1)/2) = sqrt(50) ~ 7.0710678.
    CHECK(std::abs(sig->rms_error - std::sqrt(50.0)) < 1e-9);
}

void test_cross_timescale_intra_run_sorting_regression() {
    WaveformDataset a;
    a.fixture_id = "intra_sort_a";
    a.timescale = {"s", 1e-8, 0.0};
    a.signals = {
        {{"v", "V", SignalQuantity::Voltage, "V", "analog"},
         {{0.0, SampleSide::Continuous, 5.0}, {1e-4, SampleSide::Continuous, 5.0}}},
    };
    a.events = {
        {{1.0e-5, 1000, 0, 0, "ev/a", 0}, "pwm", {}, {}},
        {{1.2e-5, 1200, 0, 0, "ev/b", 1}, "adc", {}, {}},
        {{1.5e-5, 1500, 0, 0, "ev/c", 2}, "isr", {}, {}},
    };

    // Unsorted candidate on a different timescale where all 3 events lie within coarse time_tol.
    WaveformDataset b;
    b.fixture_id = "intra_sort_b";
    b.timescale = {"s", 1e-7, 0.0};
    b.signals = a.signals;
    b.events = {
        {{1.5e-5, 150, 0, 0, "ev/c", 2}, "isr", {}, {}},
        {{1.0e-5, 100, 0, 0, "ev/a", 0}, "pwm", {}, {}},
        {{1.2e-5, 120, 0, 0, "ev/b", 1}, "adc", {}, {}},
    };

    DiffOptions opts;
    opts.time_tol = 1e-4;
    const DiffReport r = compare_runs(a, b, opts);
    CHECK(!r.same_timescale);
    CHECK(r.equivalent);
    CHECK(!r.first_divergence.found);
}

} // namespace

int main() {
    try {
        test_identical_run_equivalence();
        test_first_divergence_immune_to_continuous_drift();
        test_canonical_event_sorting_and_state_diff();
        test_cross_timescale_time_tol();
        test_tail_length_and_missing_unexpected_events();
        test_waveform_summary_mismatches_and_grids();
        test_analog_jump_rms_error_regression();
        test_cross_timescale_intra_run_sorting_regression();
    } catch (const std::exception& e) {
        std::cerr << "app_diff_engine_test failure: " << e.what() << '\n';
        return 1;
    }
    return 0;
}
