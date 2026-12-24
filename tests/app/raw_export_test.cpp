#include "check.hpp"

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/raw_export.hpp>

#include <cmath>
#include <filesystem>
#include <fstream>
#include <limits>
#include <sstream>
#include <string>
#include <vector>

namespace {

namespace fs = std::filesystem;
using namespace ddea::app;

fs::path fixtures_dir() {
    return fs::path(DDEA_SOURCE_DIR) / "tests" / "app" / "fixtures";
}

struct TempDir {
    fs::path path;
    explicit TempDir(const std::string& name) {
        path = fs::temp_directory_path() / ("ddea_raw_export_test_" + name);
        std::error_code ec;
        fs::remove_all(path, ec);
        fs::create_directories(path);
    }
    ~TempDir() {
        std::error_code ec;
        fs::remove_all(path, ec);
    }
};

std::string read_text(const fs::path& p) {
    std::ifstream in(p, std::ios::binary);
    CHECK(static_cast<bool>(in));
    std::ostringstream ss;
    ss << in.rdbuf();
    return ss.str();
}

void test_narrowed_window_preserves_full_raw_samples() {
    WaveformDataset rc;
    std::vector<Diagnostic> diags;
    CHECK(load_waveform_fixture(fixtures_dir() / "v01_rc_analytical.json", rc, diags));
    const std::size_t full_count = rc.signals[0].samples.size();
    CHECK(full_count >= 250);

    TempDir tmp("narrow");
    const fs::path out_file = tmp.path / "rc_narrow.raw.json";

    RawExportOptions opts;
    opts.format = RawExportFormat::Json;
    opts.statistical_window = StatisticalWindow{0.0002, 0.0008, "variable_timestep_trapezoidal"};

    RawExportResult res;
    CHECK(export_raw_waveform(rc, out_file, opts, res, diags));
    CHECK(diags.empty());
    CHECK(res.total_raw_samples == full_count);
    CHECK(!res.sidecar_meta_path.has_value());

    const auto exported = nlohmann::json::parse(read_text(out_file));
    CHECK(exported.at("schemaVersion") == "1.0");
    CHECK(exported.at("exportType") == "raw_uncompressed");
    CHECK(exported.at("fixtureId") == "v01_rc_analytical");
    CHECK(exported.at("timescale").at("timeUnit") == "s");
    CHECK(std::abs(exported.at("statisticalWindow").at("startTime").get<double>() - 0.0002) < 1e-15);
    CHECK(std::abs(exported.at("statisticalWindow").at("endTime").get<double>() - 0.0008) < 1e-15);
    CHECK(exported.at("statisticalWindow").at("integrationMethod") == "variable_timestep_trapezoidal");

    // Raw samples must NEVER be truncated to the statistical window.
    CHECK(exported.at("signalDictionary").size() == 1);
    CHECK(exported.at("signalDictionary")[0].at("id") == "v_c");
    CHECK(exported.at("signalDictionary")[0].at("unit") == "V");
    CHECK(exported.at("signalDictionary")[0].at("rawSampleCount") == full_count);
    CHECK(exported.at("signals")[0].at("samples").size() == full_count);
    CHECK(exported.contains("analyticalReference"));

    // Online metrics reflect only [0.0002, 0.0008], not [0, 0.001].
    const auto& m = exported.at("onlineMetrics").at("v_c");
    const double tau = 0.001;
    const double expected_mean = (tau / 0.0006) * (std::exp(-0.2) - std::exp(-0.8));
    const double expected_rms = std::sqrt((tau / (2.0 * 0.0006)) * (std::exp(-0.4) - std::exp(-1.6)));
    CHECK(m.at("sampleCount").get<std::size_t>() < full_count);
    CHECK(std::abs(m.at("mean").get<double>() - expected_mean) <= 1e-6 + 1e-5 * std::abs(expected_mean));
    CHECK(std::abs(m.at("rms").get<double>() - expected_rms) <= 1e-6 + 1e-5 * std::abs(expected_rms));
}

void test_v01_full_window_metrics() {
    for (const auto* name : {"v01_rc_analytical.json", "v01_rl_analytical.json"}) {
        WaveformDataset ds;
        std::vector<Diagnostic> diags;
        CHECK(load_waveform_fixture(fixtures_dir() / name, ds, diags));
        const auto win = default_statistical_window(ds);
        CHECK(win.has_value());
        std::map<std::string, SignalMetrics> metrics;
        CHECK(compute_dataset_metrics(ds, *win, metrics, diags));
        CHECK(ds.analytical_reference.has_value());
        for (const auto& [sig_id, exp_mean] : ds.analytical_reference->expected_mean) {
            const auto& m = metrics.at(sig_id);
            const double exp_rms = ds.analytical_reference->expected_rms.at(sig_id);
            CHECK(std::abs(m.mean - exp_mean) <= 1e-6 + 1e-5 * std::abs(exp_mean));
            CHECK(std::abs(m.rms - exp_rms) <= 1e-6 + 1e-5 * std::abs(exp_rms));
        }
    }
}

void test_jump_boundary_slicing_and_zoh() {
    // Signal with step jump at t = 1.0 s: Left = 10.0, Right = 2.0, holding 2.0 until t = 3.0 s.
    SignalSeries analog_sig{
        {"v_jump", "Jump Voltage", SignalQuantity::Voltage, "V", "analog"},
        {
            {0.0, SampleSide::Continuous, 10.0},
            {1.0, SampleSide::Left, 10.0},
            {1.0, SampleSide::Right, 2.0},
            {3.0, SampleSide::Continuous, 2.0},
        },
    };

    std::vector<Diagnostic> diags;
    // Start at t_jump -> must start at Right (2.0), excluding Left (10.0).
    {
        SignalMetrics m;
        CHECK(compute_signal_metrics(analog_sig, {1.0, 3.0, "variable_timestep_trapezoidal"}, m, diags));
        CHECK(m.sample_count == 2);
        CHECK(std::abs(m.min - 2.0) < 1e-12);
        CHECK(std::abs(m.max - 2.0) < 1e-12);
        CHECK(std::abs(m.mean - 2.0) < 1e-12);
        CHECK(std::abs(m.rms - 2.0) < 1e-12);
    }

    // End at t_jump -> must end at Left (10.0), excluding Right (2.0).
    {
        SignalMetrics m;
        CHECK(compute_signal_metrics(analog_sig, {0.0, 1.0, "variable_timestep_trapezoidal"}, m, diags));
        CHECK(m.sample_count == 2);
        CHECK(std::abs(m.min - 10.0) < 1e-12);
        CHECK(std::abs(m.max - 10.0) < 1e-12);
        CHECK(std::abs(m.mean - 10.0) < 1e-12);
        CHECK(std::abs(m.rms - 10.0) < 1e-12);
    }

    // Enclosing t_jump -> retains both Left & Right in sample_count (4) and min/max [2, 10],
    // mean = (10*1 + 2*2) / 3 = 14/3, rms = sqrt((100*1 + 4*2) / 3) = sqrt(36) = 6.
    {
        SignalMetrics m;
        CHECK(compute_signal_metrics(analog_sig, {0.0, 3.0, "variable_timestep_trapezoidal"}, m, diags));
        CHECK(m.sample_count == 4);
        CHECK(std::abs(m.min - 2.0) < 1e-12);
        CHECK(std::abs(m.max - 10.0) < 1e-12);
        CHECK(std::abs(m.mean - (14.0 / 3.0)) < 1e-12);
        CHECK(std::abs(m.rms - 6.0) < 1e-12);
    }

    // Discrete/register ZOH integration without explicit jump pairs:
    // 0..1s -> value 1.0, 1..4s -> value 3.0 => mean = (1*1 + 3*3)/4 = 2.5, rms = sqrt((1 + 27)/4) = sqrt(7).
    {
        SignalSeries reg_sig{
            {"reg", "Register", SignalQuantity::Register, "1", "register"},
            {
                {0.0, SampleSide::Continuous, 1.0},
                {1.0, SampleSide::Continuous, 3.0},
                {4.0, SampleSide::Continuous, 5.0},
            },
        };
        SignalMetrics m;
        CHECK(compute_signal_metrics(reg_sig, {0.0, 4.0, "variable_timestep_trapezoidal"}, m, diags));
        CHECK(std::abs(m.mean - 2.5) < 1e-12);
        CHECK(std::abs(m.rms - std::sqrt(7.0)) < 1e-12);
    }
}

void test_csv_export_and_sidecar_meta() {
    WaveformDataset buck;
    std::vector<Diagnostic> diags;
    CHECK(load_waveform_fixture(fixtures_dir() / "b0_buck_reference.json", buck, diags));

    TempDir tmp("csv");
    const fs::path csv_path = tmp.path / "b0_buck.csv";
    RawExportOptions opts;
    opts.format = RawExportFormat::Csv;

    RawExportResult res;
    CHECK(export_raw_waveform(buck, csv_path, opts, res, diags));
    CHECK(diags.empty());
    CHECK(res.sidecar_meta_path.has_value());
    CHECK(fs::exists(csv_path));
    CHECK(fs::exists(*res.sidecar_meta_path));

    const auto meta = nlohmann::json::parse(read_text(*res.sidecar_meta_path));
    CHECK(meta.at("exportType") == "raw_uncompressed");
    CHECK(meta.at("csvLayout") == "per_signal_rows");
    CHECK(meta.at("signalDictionary").size() == 4);
    CHECK(meta.at("events").size() == buck.events.size());
    CHECK(meta.at("onlineMetrics").contains("v_sw"));

    const std::string csv_text = read_text(csv_path);
    std::size_t line_count = 0;
    for (char ch : csv_text) {
        if (ch == '\n') ++line_count;
    }
    // 1 header line + total_raw_samples data rows
    CHECK(line_count == 1 + res.total_raw_samples);
}

void test_invalid_and_out_of_range_window_errors() {
    WaveformDataset rc;
    std::vector<Diagnostic> diags;
    CHECK(load_waveform_fixture(fixtures_dir() / "v01_rc_analytical.json", rc, diags));

    TempDir tmp("invalid_win");
    RawExportResult res;

    // Inverted window -> window.invalid
    {
        std::vector<Diagnostic> errs;
        RawExportOptions opts;
        opts.statistical_window = StatisticalWindow{0.0005, 0.0002, "variable_timestep_trapezoidal"};
        CHECK(!export_raw_waveform(rc, tmp.path / "bad1.raw.json", opts, res, errs));
        CHECK(!errs.empty());
        CHECK(errs.front().code == "window.invalid");
        CHECK(errs.front().signal_id == "v_c");
    }

    // NaN window -> window.invalid
    {
        std::vector<Diagnostic> errs;
        RawExportOptions opts;
        opts.statistical_window = StatisticalWindow{
            std::numeric_limits<double>::quiet_NaN(), 0.0005, "variable_timestep_trapezoidal"};
        CHECK(!export_raw_waveform(rc, tmp.path / "bad2.raw.json", opts, res, errs));
        CHECK(!errs.empty());
        CHECK(errs.front().code == "window.invalid");
    }

    // Out-of-range window -> window.out_of_range
    {
        std::vector<Diagnostic> errs;
        RawExportOptions opts;
        opts.statistical_window = StatisticalWindow{0.0, 0.002, "variable_timestep_trapezoidal"};
        CHECK(!export_raw_waveform(rc, tmp.path / "bad3.raw.json", opts, res, errs));
        CHECK(!errs.empty());
        CHECK(errs.front().code == "window.out_of_range");
        CHECK(errs.front().signal_id == "v_c");
    }
}

} // namespace

int main() {
    test_narrowed_window_preserves_full_raw_samples();
    test_v01_full_window_metrics();
    test_jump_boundary_slicing_and_zoh();
    test_csv_export_and_sidecar_meta();
    test_invalid_and_out_of_range_window_errors();
    return 0;
}
