#include "check.hpp"

#include <ddea/app/metrics.hpp>
#include <ddea/app/regression.hpp>
#include <ddea/app/run_reader.hpp>
#include <ddea/platform/project.hpp>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <numbers>
#include <sstream>
#include <string>
#include <vector>

namespace {

namespace fs = std::filesystem;
using namespace ddea::app;

fs::path repo_root() {
    return fs::path(DDEA_SOURCE_DIR);
}

struct TempDir {
    fs::path path;
    explicit TempDir(const std::string& name) {
        path = fs::temp_directory_path() / ("ddea_regression_test_" + name);
        std::error_code ec;
        fs::remove_all(path, ec);
        fs::create_directories(path);
    }
    ~TempDir() {
        std::error_code ec;
        fs::remove_all(path, ec);
    }
};

void write_text(const fs::path& path, std::string_view text) {
    fs::create_directories(path.parent_path());
    std::ofstream out(path, std::ios::binary);
    CHECK(static_cast<bool>(out));
    out.write(text.data(), static_cast<std::streamsize>(text.size()));
    CHECK(static_cast<bool>(out));
}

void write_bytes(const fs::path& path, const std::vector<std::uint8_t>& bytes) {
    fs::create_directories(path.parent_path());
    std::ofstream out(path, std::ios::binary);
    CHECK(static_cast<bool>(out));
    if (!bytes.empty()) {
        out.write(reinterpret_cast<const char*>(bytes.data()),
                  static_cast<std::streamsize>(bytes.size()));
    }
    CHECK(static_cast<bool>(out));
}

ddea::platform::Snapshot build_buck_snapshot() {
    ddea::platform::Diagnostics diags;
    const fs::path proj = repo_root() / "tests" / "platform" / "fixtures" / "buck.ddec";
    const auto snap = ddea::platform::prepare_project(proj, diags);
    CHECK(diags.empty());
    CHECK(!snap.digest.empty());
    return snap;
}

std::string format_block_filename(std::uint64_t seq) {
    char buf[32]{};
    std::snprintf(buf, sizeof(buf), "block_%06llu.bin",
                  static_cast<unsigned long long>(seq));
    return std::string(buf);
}

std::vector<std::uint8_t> encode_wave_block(std::uint64_t block_seq,
                                            std::uint64_t commit_start,
                                            std::uint64_t commit_end,
                                            std::uint32_t signal_count,
                                            std::uint32_t flags,
                                            const std::vector<WaveSampleRecord>& samples) {
    const std::size_t payload_bytes = samples.size() * sizeof(WaveSampleRecord);
    std::vector<std::uint8_t> buf(sizeof(WaveBlockHeader) + payload_bytes, 0);
    if (!samples.empty()) {
        std::memcpy(buf.data() + sizeof(WaveBlockHeader), samples.data(), payload_bytes);
    }

    WaveBlockHeader hdr{};
    std::memcpy(hdr.magic, kWaveBlockMagic, sizeof(kWaveBlockMagic));
    hdr.version = kWaveBlockVersion;
    hdr.flags = flags;
    hdr.block_seq = block_seq;
    hdr.commit_seq_start = commit_start;
    hdr.commit_seq_end = commit_end;
    hdr.signal_count = signal_count;
    hdr.sample_count = static_cast<std::uint32_t>(samples.size());
    hdr.payload_crc32 = compute_crc32(buf.data() + sizeof(WaveBlockHeader), payload_bytes);
    std::memcpy(buf.data(), &hdr, sizeof(hdr));
    hdr.header_crc32 = compute_crc32(buf.data(), 60);
    std::memcpy(buf.data() + 60, &hdr.header_crc32, sizeof(hdr.header_crc32));
    return buf;
}

struct RunGenOptions {
    double v_out_scale = 1.0;
    double third_harmonic_amp = 0.30;
    double online_vout_rms_scale = 1.0;
    int event_register_period = 1000;
    bool drop_block_2 = false;
};

void write_synthetic_formal_run(const fs::path& run_dir,
                                const ddea::platform::Snapshot& snap,
                                const std::string& run_id,
                                const RunGenOptions& opts = {}) {
    write_text(run_dir / "snapshot" / "input.json",
               ddea::platform::encode_snapshot(snap).dump(2) + "\n");

    const nlohmann::json dict{
        {"schemaVersion", "1.0"},
        {"timescale", {{"timeUnit", "s"}, {"tickSeconds", 1e-8}, {"epochSeconds", 0.0}}},
        {"signals", nlohmann::json::array({
            {{"id", "v_in"}, {"name", "Vin"}, {"quantity", "voltage"}, {"unit", "V"}, {"kind", "analog"}},
            {{"id", "i_in"}, {"name", "Iin"}, {"quantity", "current"}, {"unit", "A"}, {"kind", "analog"}},
            {{"id", "v_out"}, {"name", "Vout"}, {"quantity", "voltage"}, {"unit", "V"}, {"kind", "analog"}},
            {{"id", "i_out"}, {"name", "Iout"}, {"quantity", "current"}, {"unit", "A"}, {"kind", "analog"}},
            {{"id", "i_ac"}, {"name", "IAC"}, {"quantity", "current"}, {"unit", "A"}, {"kind", "analog"}},
        })},
    };
    write_text(run_dir / "waves" / "dictionary.json", dict.dump(2) + "\n");

    // Span [0.0, 0.2] s (10 cycles at 50 Hz) across 2 wave blocks (commit 1..50 and 51..100).
    // V_in = 24 V, I_in = 1 A (P_in = 24 W), V_out = 12*scale V, I_out = 2*scale A.
    const std::size_t n_pts = 1001;
    std::vector<WaveSampleRecord> b1;
    std::vector<WaveSampleRecord> b2;

    WaveformDataset ds;
    ds.timescale = {"s", 1e-8, 0.0};
    ds.signals = {
        {{"v_in", "Vin", SignalQuantity::Voltage, "V", "analog"}, {}},
        {{"i_in", "Iin", SignalQuantity::Current, "A", "analog"}, {}},
        {{"v_out", "Vout", SignalQuantity::Voltage, "V", "analog"}, {}},
        {{"i_out", "Iout", SignalQuantity::Current, "A", "analog"}, {}},
        {{"i_ac", "IAC", SignalQuantity::Current, "A", "analog"}, {}},
    };

    for (std::size_t k = 0; k < n_pts; ++k) {
        const double t = 0.2 * (static_cast<double>(k) / static_cast<double>(n_pts - 1));
        const double v_in = 24.0;
        const double i_in = 1.0;
        const double v_out = (12.0 + 0.05 * std::sin(2.0 * std::numbers::pi * 50.0 * t)) * opts.v_out_scale;
        const double i_out = 2.0 * opts.v_out_scale;
        const double i_ac = 10.0 * std::sin(2.0 * std::numbers::pi * 50.0 * t) +
                            opts.third_harmonic_amp * std::sin(2.0 * std::numbers::pi * 150.0 * t);

        ds.signals[0].samples.push_back({t, SampleSide::Continuous, v_in});
        ds.signals[1].samples.push_back({t, SampleSide::Continuous, i_in});
        ds.signals[2].samples.push_back({t, SampleSide::Continuous, v_out});
        ds.signals[3].samples.push_back({t, SampleSide::Continuous, i_out});
        ds.signals[4].samples.push_back({t, SampleSide::Continuous, i_ac});

        auto& dst = (k < 500) ? b1 : b2;
        dst.push_back({0, 0, {}, t, v_in});
        dst.push_back({1, 0, {}, t, i_in});
        dst.push_back({2, 0, {}, t, v_out});
        dst.push_back({3, 0, {}, t, i_out});
        dst.push_back({4, 0, {}, t, i_ac});
    }

    const auto b1_bytes = encode_wave_block(1, 1, 50, 5, 0, b1);
    const auto b2_bytes = encode_wave_block(2, 51, 100, 5, kWaveBlockTail, b2);
    write_bytes(run_dir / "waves" / format_block_filename(1), b1_bytes);
    if (!opts.drop_block_2) {
        write_bytes(run_dir / "waves" / format_block_filename(2), b2_bytes);
    }

    const nlohmann::json index_json{
        {"schemaVersion", "1.0"},
        {"publishedSeq", 100},
    };
    write_text(run_dir / "waves" / "index.json", index_json.dump(2) + "\n");

    std::ostringstream ev_ss;
    ev_ss << R"({"time":0.005,"tick":500000,"microstep":0,"priority":0,"stableId":"buck/pwm/load","sequence":0,"commitSeq":25,"registers":{"period":)"
          << opts.event_register_period << "}}\n"
          << R"({"recordType":"coverage","coveredCommitSeq":100,"time":0.2})" << '\n';
    write_text(run_dir / "events.jsonl", ev_ss.str());
    write_text(run_dir / "diagnostics.jsonl",
               R"({"severity":"info","code":"run.completed","message":"Completed"})" "\n");

    const StatisticalWindow win{0.0, 0.2, "variable_timestep_trapezoidal"};
    std::map<std::string, SignalMetrics> sig_metrics;
    std::vector<Diagnostic> diags;
    CHECK(compute_dataset_metrics(ds, win, sig_metrics, diags));
    sig_metrics["v_out"].rms *= opts.online_vout_rms_scale;

    ThdConfig thd_cfg;
    thd_cfg.fundamental_hz = 50.0;
    thd_cfg.steady_start_time = 0.0;
    thd_cfg.cycle_count = 10;
    thd_cfg.min_harmonic = 2;
    thd_cfg.max_harmonic = 40;
    ThdResult thd_res;
    CHECK(compute_thd(ds.signals[4], thd_cfg, thd_res, diags));

    EnergyConfig ecfg;
    ecfg.window = win;
    ecfg.inputs = {{"", "v_in", "i_in"}};
    ecfg.outputs = {{"", "v_out", "i_out"}};
    EnergyBreakdown eb;
    CHECK(compute_energy_breakdown(ds, ecfg, eb, diags));

    nlohmann::json sigs_json = nlohmann::json::object();
    for (const auto& [id, m] : sig_metrics) sigs_json[id] = to_json(m);

    nlohmann::json energy_json = to_json(eb);
    energy_json["config"] = to_json(ecfg);

    const nlohmann::json metrics_json{
        {"schemaVersion", "1.0"},
        {"statisticalWindow", to_json(win)},
        {"signals", std::move(sigs_json)},
        {"thd", {{"i_ac", to_json(thd_res)}}},
        {"energy", std::move(energy_json)},
    };
    write_text(run_dir / "metrics.json", metrics_json.dump(2) + "\n");

    const nlohmann::json manifest{
        {"format", "ddea.run/1"},
        {"runId", run_id},
        {"digest", snap.digest},
        {"simulated", true},
        {"status", "completed"},
        {"terminationReason", "normal"},
        {"lastCommitSeq", 100},
        {"publishedPrefixSeq", 100},
    };
    write_text(run_dir / "manifest.json", manifest.dump(2) + "\n");
}

void write_p1_run(const fs::path& run_dir, const ddea::platform::Snapshot& snap) {
    write_text(run_dir / "snapshot" / "input.json",
               ddea::platform::encode_snapshot(snap).dump(2) + "\n");
    const nlohmann::json manifest{
        {"format", "ddea.p1.test/1"},
        {"runId", "p1run000000000000000000000000001"},
        {"executor", "test"},
        {"simulated", false},
        {"status", "completed"},
        {"digest", snap.digest},
        {"authorization", "none"},
    };
    write_text(run_dir / "manifest.json", manifest.dump(2) + "\n");
}

const RegressionExceedance* find_exceedance(const std::vector<RegressionExceedance>& list,
                                            std::string_view category) {
    for (const auto& e : list) {
        if (e.category == category) return &e;
    }
    return nullptr;
}

void test_complete_matching_runs_pass() {
    TempDir tmp("pass");
    const auto snap = build_buck_snapshot();
    const fs::path dir_a = tmp.path / "run_a";
    const fs::path dir_b = tmp.path / "run_b";
    write_synthetic_formal_run(dir_a, snap, "run_a");
    write_synthetic_formal_run(dir_b, snap, "run_b");

    RunTarget ta;
    RunTarget tb;
    std::vector<Diagnostic> diags;
    CHECK(load_run_target(dir_a, ta, diags));
    CHECK(load_run_target(dir_b, tb, diags));
    CHECK(diags.empty());

    const RegressionReport rep = run_regression(ta, tb);
    CHECK(rep.passed);
    CHECK(rep.diff.equivalent);
    CHECK(rep.exceedances.empty());
    CHECK(rep.baseline.is_complete && rep.candidate.is_complete);
    CHECK(rep.metrics_comparison.computed);
    CHECK(rep.metrics_comparison.signals.size() == 5);
    CHECK(rep.metrics_comparison.thd.size() == 1);
    CHECK(rep.metrics_comparison.energy.has_value());
    CHECK(rep.metrics_comparison.energy->within_tolerance);
    CHECK(rep.metrics_comparison.energy->online_energy_within_tolerance);

    const nlohmann::json j = to_json(rep);
    CHECK(j.at("reportType") == "ddea.regression/1");
    CHECK(j.at("passed") == true);
    CHECK(j.at("equivalent") == true);
    CHECK(j.at("exceedances").is_array() && j.at("exceedances").empty());
    CHECK(j.contains("baseline") && j.contains("candidate") && j.contains("metricsComparison"));
}

void test_incomplete_and_p1_run_rejection() {
    TempDir tmp("guards");
    const auto snap = build_buck_snapshot();
    const fs::path dir_base = tmp.path / "base";
    const fs::path dir_gap = tmp.path / "gap";
    const fs::path dir_p1 = tmp.path / "p1";

    write_synthetic_formal_run(dir_base, snap, "base");
    RunGenOptions gap_opts;
    gap_opts.drop_block_2 = true;
    write_synthetic_formal_run(dir_gap, snap, "gap", gap_opts);
    write_p1_run(dir_p1, snap);

    RunTarget t_base;
    RunTarget t_gap;
    RunTarget t_p1;
    std::vector<Diagnostic> diags;
    CHECK(load_run_target(dir_base, t_base, diags));
    CHECK(load_run_target(dir_gap, t_gap, diags));
    CHECK(load_run_target(dir_p1, t_p1, diags));

    {
        const RegressionReport rep = run_regression(t_base, t_gap);
        CHECK(!rep.passed);
        const auto* exc = find_exceedance(rep.exceedances, "run.incomplete");
        CHECK(exc != nullptr);
        CHECK(!exc->evidence_path.empty());
    }

    {
        const RegressionReport rep = run_regression(t_base, t_p1);
        CHECK(!rep.passed);
        const auto* exc = find_exceedance(rep.exceedances, "run.no_waveforms");
        CHECK(exc != nullptr);
        CHECK(!exc->evidence_path.empty());
    }
}

void test_phase1_divergence_and_phase2_metric_exceedances() {
    TempDir tmp("exceedances");
    const auto snap = build_buck_snapshot();
    const fs::path dir_base = tmp.path / "base";
    write_synthetic_formal_run(dir_base, snap, "base");

    // 1) Phase 1 event/register divergence + Phase 2 V05 steady mean & peak (1% > 0.5%) + THD + energy
    {
        const fs::path dir_cand = tmp.path / "cand_drift";
        RunGenOptions opts;
        opts.v_out_scale = 1.01;          // +1% (> 0.5% metric_rtol)
        opts.third_harmonic_amp = 0.60;   // THD 6% vs 3%
        opts.event_register_period = 950; // Register mismatch at beat 0
        write_synthetic_formal_run(dir_cand, snap, "cand_drift", opts);

        RunTarget t_base;
        RunTarget t_cand;
        std::vector<Diagnostic> diags;
        CHECK(load_run_target(dir_base, t_base, diags));
        CHECK(load_run_target(dir_cand, t_cand, diags));

        const RegressionReport rep = run_regression(t_base, t_cand);
        CHECK(!rep.passed);
        CHECK(rep.diff.first_divergence.found);

        const auto* ev_exc = find_exceedance(rep.exceedances, "event.divergence");
        CHECK(ev_exc != nullptr);
        CHECK(!ev_exc->evidence_path.empty());
        CHECK(ev_exc->evidence_path.find("events.jsonl") != std::string::npos);

        const auto* mean_exc = find_exceedance(rep.exceedances, "metric.mean_exceeded");
        const auto* peak_exc = find_exceedance(rep.exceedances, "metric.peak_exceeded");
        const auto* thd_exc = find_exceedance(rep.exceedances, "metric.thd_exceeded");
        const auto* energy_exc = find_exceedance(rep.exceedances, "metric.energy_exceeded");
        CHECK(mean_exc != nullptr && !mean_exc->evidence_path.empty());
        CHECK(peak_exc != nullptr && !peak_exc->evidence_path.empty());
        CHECK(thd_exc != nullptr && !thd_exc->evidence_path.empty());
        CHECK(energy_exc != nullptr && !energy_exc->evidence_path.empty());
    }

    // 2) Identical waveforms, but candidate metrics.json online RMS mismatches recalc by 0.05% (> 0.01%)
    {
        const fs::path dir_rms_bad = tmp.path / "cand_online_rms_bad";
        RunGenOptions opts;
        opts.online_vout_rms_scale = 1.0005; // +0.05% > 0.01% (1e-4)
        write_synthetic_formal_run(dir_rms_bad, snap, "cand_online_rms_bad", opts);

        RunTarget t_base;
        RunTarget t_cand;
        std::vector<Diagnostic> diags;
        CHECK(load_run_target(dir_base, t_base, diags));
        CHECK(load_run_target(dir_rms_bad, t_cand, diags));

        const RegressionReport rep = run_regression(t_base, t_cand);
        CHECK(!rep.passed);
        CHECK(rep.diff.equivalent); // Waveforms & events match, only online RMS recalc fails!
        const auto* rms_exc = find_exceedance(rep.exceedances, "metric.online_rms_recalc_exceeded");
        CHECK(rms_exc != nullptr);
        CHECK(rms_exc->signal_id == "v_out");
        CHECK(rms_exc->evidence_path.find("metrics.json") != std::string::npos);
    }
}

} // namespace

int main() {
    test_complete_matching_runs_pass();
    test_incomplete_and_p1_run_rejection();
    test_phase1_divergence_and_phase2_metric_exceedances();
    return 0;
}
