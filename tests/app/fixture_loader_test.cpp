#include "check.hpp"

#include <ddea/app/fixture_loader.hpp>

#include <algorithm>
#include <cmath>
#include <filesystem>
#include <string>
#include <vector>

namespace {

namespace fs = std::filesystem;
using namespace ddea::app;

fs::path repo_root() {
    return fs::path(DDEA_SOURCE_DIR);
}

const Diagnostic* find_diag(const std::vector<Diagnostic>& diags, std::string_view code) {
    for (const auto& d : diags) {
        if (d.code == code) return &d;
    }
    return nullptr;
}

void test_v01_fixtures() {
    const fs::path fixtures = repo_root() / "tests" / "app" / "fixtures";

    {
        WaveformDataset rc;
        std::vector<Diagnostic> diags;
        CHECK(load_waveform_fixture(fixtures / "v01_rc_analytical.json", rc, diags));
        CHECK(diags.empty());
        CHECK(rc.schema_version == "1.0");
        CHECK(rc.fixture_id == "v01_rc_analytical");
        CHECK(rc.timescale.time_unit == "s");
        CHECK(std::abs(rc.timescale.tick_seconds - 1e-8) < 1e-18);
        CHECK(rc.signals.size() == 1);
        const auto* vc = rc.find_signal("v_c");
        CHECK(vc != nullptr);
        CHECK(vc->descriptor.quantity == SignalQuantity::Voltage);
        CHECK(vc->descriptor.unit == "V");
        CHECK(vc->descriptor.kind == "analog");
        CHECK(vc->samples.size() >= 250);
        CHECK(rc.analytical_reference.has_value());
        CHECK(rc.analytical_reference->curve_type == "rc_discharge");
        CHECK(std::abs(rc.analytical_reference->expected_mean.at("v_c") - 0.6321205588285577) < 1e-12);
        CHECK(std::abs(rc.analytical_reference->expected_rms.at("v_c") - 0.6575198539828996) < 1e-12);
    }

    {
        WaveformDataset rl;
        std::vector<Diagnostic> diags;
        CHECK(load_waveform_fixture(fixtures / "v01_rl_analytical.json", rl, diags));
        CHECK(diags.empty());
        CHECK(rl.fixture_id == "v01_rl_analytical");
        const auto* il = rl.find_signal("i_l");
        CHECK(il != nullptr);
        CHECK(il->descriptor.quantity == SignalQuantity::Current);
        CHECK(il->descriptor.unit == "A");
        CHECK(il->samples.size() >= 250);
        CHECK(rl.analytical_reference.has_value());
        CHECK(rl.analytical_reference->curve_type == "rl_step");
        CHECK(std::abs(rl.analytical_reference->expected_mean.at("i_l") - 0.36787944117144233) < 1e-12);
        CHECK(std::abs(rl.analytical_reference->expected_rms.at("i_l") - 0.40998931781764547) < 1e-12);
    }
}

void test_b0_buck_fixture() {
    const fs::path fixtures = repo_root() / "tests" / "app" / "fixtures";
    WaveformDataset buck;
    std::vector<Diagnostic> diags;
    CHECK(load_waveform_fixture(fixtures / "b0_buck_reference.json", buck, diags));
    CHECK(diags.empty());
    CHECK(buck.fixture_id == "b0_buck_reference");
    CHECK(buck.signals.size() == 4);

    const auto* vsw = buck.find_signal("v_sw");
    const auto* il = buck.find_signal("i_l");
    const auto* vout = buck.find_signal("v_out");
    const auto* duty = buck.find_signal("duty");
    CHECK(vsw != nullptr && il != nullptr && vout != nullptr && duty != nullptr);
    CHECK(vsw->descriptor.unit == "V");
    CHECK(il->descriptor.unit == "A");
    CHECK(vout->descriptor.unit == "V");
    CHECK(duty->descriptor.unit == "1");
    CHECK(duty->descriptor.kind == "register");

    bool saw_jump = false;
    for (std::size_t i = 1; i < vsw->samples.size(); ++i) {
        if (vsw->samples[i - 1].time == vsw->samples[i].time &&
            vsw->samples[i - 1].side == SampleSide::Left &&
            vsw->samples[i].side == SampleSide::Right) {
            saw_jump = true;
            break;
        }
    }
    CHECK(saw_jump);
    CHECK(buck.events.size() >= 8);
    CHECK(buck.events.front().key.stable_id == "buck/pwm/load");
    CHECK(buck.events.front().registers.at("period") == 1000);
}

void test_platform_project_summaries() {
    const fs::path fixtures = repo_root() / "tests" / "platform" / "fixtures";

    {
        ProjectSummary buck_summary;
        std::vector<Diagnostic> diags;
        CHECK(load_project_summary(fixtures / "buck.ddec", buck_summary, diags));
        CHECK(diags.empty());
        CHECK(buck_summary.project_id == "buck-24v");
        CHECK(buck_summary.kind == "circuit");
        CHECK(buck_summary.schema_version == "1.0");
        CHECK(buck_summary.interface_version == "1.0");
        CHECK(buck_summary.clocks.size() == 1);
        CHECK(buck_summary.clocks[0].clock_id == "sample");
        CHECK(std::abs(buck_summary.clocks[0].period - 1e-5) < 1e-15);
        CHECK(buck_summary.ports.size() == 2);
        CHECK(buck_summary.ports[0].port_id == "duty");
        CHECK(buck_summary.ports[0].unit == "1");
        CHECK(buck_summary.ports[1].port_id == "vout");
        CHECK(buck_summary.ports[1].unit == "V");
        CHECK(buck_summary.experiment.contains("endTime"));
    }

    {
        ProjectSummary pi_summary;
        std::vector<Diagnostic> diags;
        CHECK(load_project_summary(fixtures / "pi.ddea", pi_summary, diags));
        CHECK(diags.empty());
        CHECK(pi_summary.project_id == "buck-pi");
        CHECK(pi_summary.kind == "control");
        CHECK(pi_summary.ports.size() == 2);
        CHECK(pi_summary.ports[0].port_id == "vout");
        CHECK(pi_summary.ports[0].direction == "input");
        CHECK(pi_summary.ports[0].unit == "V");
        CHECK(pi_summary.ports[1].port_id == "duty");
        CHECK(pi_summary.ports[1].direction == "output");
        CHECK(pi_summary.ports[1].unit == "1");
    }

    {
        ProjectSummary bad_summary;
        std::vector<Diagnostic> diags;
        CHECK(!load_project_summary(fixtures / "does_not_exist.ddec", bad_summary, diags));
        CHECK(!diags.empty());
    }
}

void test_missing_fields_and_duplicate_keys() {
    {
        const std::string missing_top = R"({
  "schemaVersion": "1.0",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_c",
      "name": "Cap",
      "quantity": "voltage",
      "samples": [
        { "time": 0.0, "side": "continuous", "value": 1.0 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(missing_top, ds, diags));
        const auto* d_fix = find_diag(diags, "field.required");
        CHECK(d_fix != nullptr);
        bool saw_fixture_id = false;
        bool saw_unit = false;
        for (const auto& d : diags) {
            if (d.code == "field.required" && d.pointer == "/fixtureId") {
                CHECK(d.line > 0);
                saw_fixture_id = true;
            }
            if (d.code == "field.required" && d.pointer == "/signals/0/unit") {
                CHECK(d.signal_id == "v_c");
                CHECK(d.line == 8 || d.line > 0);
                saw_unit = true;
            }
        }
        CHECK(saw_fixture_id && saw_unit);
    }

    {
        const std::string dup_keys = R"({
  "schemaVersion": "1.0",
  "fixtureId": "dup_test",
  "fixtureId": "dup_test_2",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(dup_keys, ds, diags));
        const auto* d = find_diag(diags, "input.json");
        CHECK(d != nullptr);
        CHECK(d->pointer == "/fixtureId");
        CHECK(d->line == 4);
    }
}

void test_unit_invalid_vs_mismatch_and_ohm_normalization() {
    // Prefixed/non-SI unit "mV" must trigger unit.invalid FIRST (not unit.mismatch).
    {
        const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "bad_unit_prefix",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_c",
      "name": "Cap Voltage",
      "quantity": "voltage",
      "unit": "mV",
      "samples": [
        { "time": 0.0, "side": "continuous", "value": 1.0 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(json, ds, diags));
        const auto* d = find_diag(diags, "unit.invalid");
        CHECK(d != nullptr);
        CHECK(find_diag(diags, "unit.mismatch") == nullptr);
        CHECK(d->pointer == "/signals/0/unit");
        CHECK(d->signal_id == "v_c");
        CHECK(d->line == 10);
    }

    // Valid SI unit "A" on voltage quantity must trigger unit.mismatch with line/pointer/signalId.
    {
        const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "mismatch_unit",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_out",
      "name": "Output Voltage",
      "quantity": "voltage",
      "unit": "A",
      "samples": [
        { "time": 0.0, "side": "continuous", "value": 12.0 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(json, ds, diags));
        const auto* d = find_diag(diags, "unit.mismatch");
        CHECK(d != nullptr);
        CHECK(d->pointer == "/signals/0/unit");
        CHECK(d->signal_id == "v_out");
        CHECK(d->line == 10);
    }

    // "Ω" and "Ohm" normalize to "ohm" on "other" quantity.
    {
        const std::string json = std::string(R"({
  "schemaVersion": "1.0",
  "fixtureId": "ohm_norm",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "r_load_1",
      "name": "Load R1",
      "quantity": "other",
      "unit": ")") + "\xCE\xA9" + R"(",
      "samples": [ { "time": 0.0, "side": "continuous", "value": 12.0 } ]
    },
    {
      "id": "r_load_2",
      "name": "Load R2",
      "quantity": "other",
      "unit": "Ohm",
      "samples": [ { "time": 0.0, "side": "continuous", "value": 6.0 } ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(parse_waveform_fixture(json, ds, diags));
        CHECK(ds.signals[0].descriptor.unit == "ohm");
        CHECK(ds.signals[1].descriptor.unit == "ohm");
    }
}

void test_side_order_and_unpaired_diagnostics() {
    // Right -> Left at identical timestamp must report side.order with line/pointer/signalId.
    {
        const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "bad_side_order",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_sw",
      "name": "Switch Voltage",
      "quantity": "voltage",
      "unit": "V",
      "samples": [
        { "time": 0.0, "side": "continuous", "value": 24.0 },
        { "time": 5e-6, "side": "right", "value": 0.0 },
        { "time": 5e-6, "side": "left", "value": 24.0 },
        { "time": 10e-6, "side": "continuous", "value": 0.0 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(json, ds, diags));
        const auto* d = find_diag(diags, "side.order");
        CHECK(d != nullptr);
        CHECK(d->pointer == "/signals/0/samples/2/side");
        CHECK(d->signal_id == "v_sw");
        CHECK(d->line == 14);
    }

    // Unpaired Left sample must report side.unpaired with line/pointer/signalId.
    {
        const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "unpaired_left",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "duty",
      "name": "Duty",
      "quantity": "dimensionless",
      "unit": "1",
      "kind": "register",
      "samples": [
        { "time": 0.0, "side": "continuous", "value": 0.5 },
        { "time": 5e-6, "side": "left", "value": 0.5 },
        { "time": 10e-6, "side": "continuous", "value": 0.51 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(json, ds, diags));
        const auto* d = find_diag(diags, "side.unpaired");
        CHECK(d != nullptr);
        CHECK(d->pointer == "/signals/0/samples/1/side");
        CHECK(d->signal_id == "duty");
        CHECK(d->line == 14);
    }

    // Unpaired Right sample at start must report side.unpaired.
    {
        const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "unpaired_right",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_sw",
      "name": "Switch",
      "quantity": "voltage",
      "unit": "V",
      "samples": [
        { "time": 0.0, "side": "right", "value": 24.0 },
        { "time": 5e-6, "side": "continuous", "value": 24.0 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(json, ds, diags));
        const auto* d = find_diag(diags, "side.unpaired");
        CHECK(d != nullptr);
        CHECK(d->pointer == "/signals/0/samples/0/side");
        CHECK(d->signal_id == "v_sw");
        CHECK(d->line == 12);
    }

    // Continuous + Left at same timestamp must report side.order.
    {
        const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "cont_and_left",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_sw",
      "name": "Switch",
      "quantity": "voltage",
      "unit": "V",
      "samples": [
        { "time": 5e-6, "side": "continuous", "value": 24.0 },
        { "time": 5e-6, "side": "left", "value": 24.0 },
        { "time": 5e-6, "side": "right", "value": 0.0 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(json, ds, diags));
        const auto* d = find_diag(diags, "side.order");
        CHECK(d != nullptr);
        CHECK(d->pointer == "/signals/0/samples/1/side");
        CHECK(d->signal_id == "v_sw");
        CHECK(d->line == 13);
    }

    // Invalid side string must report side.invalid.
    {
        const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "bad_side_str",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [
    {
      "id": "v_sw",
      "name": "Switch",
      "quantity": "voltage",
      "unit": "V",
      "samples": [
        { "time": 0.0, "side": "middle", "value": 0.0 }
      ]
    }
  ],
  "events": []
})";
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(!parse_waveform_fixture(json, ds, diags));
        const auto* d = find_diag(diags, "side.invalid");
        CHECK(d != nullptr);
        CHECK(d->pointer == "/signals/0/samples/0/side");
        CHECK(d->signal_id == "v_sw");
        CHECK(d->line == 12);
    }
}

void test_event_timescale_mismatch() {
    const std::string json = R"({
  "schemaVersion": "1.0",
  "fixtureId": "bad_event_ts",
  "timescale": { "timeUnit": "s", "tickSeconds": 1e-8 },
  "signals": [],
  "events": [
    {
      "time": 2.0e-5,
      "tick": 1000,
      "microstep": 0,
      "priority": 0,
      "stableId": "buck/pwm/load",
      "sequence": 0
    }
  ]
})";
    WaveformDataset ds;
    std::vector<Diagnostic> diags;
    CHECK(!parse_waveform_fixture(json, ds, diags));
    const auto* d = find_diag(diags, "event.timescale_mismatch");
    CHECK(d != nullptr);
    CHECK(d->pointer == "/events/0/time");
    CHECK(d->line == 8);
}

} // namespace

int main() {
    test_v01_fixtures();
    test_b0_buck_fixture();
    test_platform_project_summaries();
    test_missing_fields_and_duplicate_keys();
    test_unit_invalid_vs_mismatch_and_ohm_normalization();
    test_side_order_and_unpaired_diagnostics();
    test_event_timescale_mismatch();
    return 0;
}
