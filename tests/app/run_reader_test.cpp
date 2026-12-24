#include "check.hpp"

#include <ddea/app/minmax_envelope.hpp>
#include <ddea/app/run_reader.hpp>
#include <ddea/platform/project.hpp>
#include <ddea/platform/record.hpp>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <map>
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
        path = fs::temp_directory_path() / ("ddea_run_reader_test_" + name);
        std::error_code ec;
        fs::remove_all(path, ec);
        fs::create_directories(path);
    }
    ~TempDir() {
        std::error_code ec;
        fs::remove_all(path, ec);
    }
};

struct FileSnapshot {
    std::vector<std::uint8_t> bytes;
    fs::file_time_type mtime;
};

std::map<std::string, FileSnapshot> capture_directory_tree(const fs::path& root) {
    std::map<std::string, FileSnapshot> out;
    for (const auto& entry : fs::recursive_directory_iterator(root)) {
        const std::string rel = fs::relative(entry.path(), root).generic_string();
        if (entry.is_regular_file()) {
            std::ifstream in(entry.path(), std::ios::binary);
            CHECK(static_cast<bool>(in));
            std::vector<std::uint8_t> data(
                (std::istreambuf_iterator<char>(in)),
                std::istreambuf_iterator<char>());
            out.emplace(rel, FileSnapshot{std::move(data), fs::last_write_time(entry.path())});
        }
    }
    return out;
}

void assert_read_only_unchanged(const fs::path& root,
                                const std::map<std::string, FileSnapshot>& before) {
    const auto after = capture_directory_tree(root);
    CHECK(after.size() == before.size());
    for (const auto& [rel, snap_before] : before) {
        const auto it = after.find(rel);
        CHECK(it != after.end());
        CHECK(it->second.bytes == snap_before.bytes);
        CHECK(it->second.mtime == snap_before.mtime);
    }
}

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

std::vector<std::uint8_t> read_bytes(const fs::path& path) {
    std::ifstream in(path, std::ios::binary);
    CHECK(static_cast<bool>(in));
    return std::vector<std::uint8_t>(
        (std::istreambuf_iterator<char>(in)),
        std::istreambuf_iterator<char>());
}

const RunDiagnosticEntry* find_diag(const std::vector<RunDiagnosticEntry>& diags,
                                    std::string_view code) {
    for (const auto& d : diags) {
        if (d.code == code) return &d;
    }
    return nullptr;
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

nlohmann::json make_dictionary_json() {
    return {
        {"schemaVersion", "1.0"},
        {"timescale", {{"timeUnit", "s"}, {"tickSeconds", 1e-8}, {"epochSeconds", 0.0}}},
        {"signals", nlohmann::json::array({
            {{"id", "v_out"}, {"name", "Output Voltage"}, {"quantity", "voltage"}, {"unit", "V"}, {"kind", "analog"}},
            {{"id", "i_l"}, {"name", "Inductor Current"}, {"quantity", "current"}, {"unit", "A"}, {"kind", "analog"}},
        })},
    };
}

void write_complete_formal_run(const fs::path& run_dir,
                               const ddea::platform::Snapshot& snap,
                               const std::string& run_id) {
    write_text(run_dir / "snapshot" / "input.json",
               ddea::platform::encode_snapshot(snap).dump(2) + "\n");
    write_text(run_dir / "waves" / "dictionary.json", make_dictionary_json().dump(2) + "\n");

    const std::vector<WaveSampleRecord> b1_samples{
        {0, 0, {}, 0.0, 11.95},
        {1, 0, {}, 0.0, 1.80},
        {0, 0, {}, 1e-4, 12.00},
        {1, 0, {}, 1e-4, 2.00},
    };
    const std::vector<WaveSampleRecord> b2_samples{
        {0, 0, {}, 2e-4, 12.02},
        {1, 0, {}, 2e-4, 2.10},
        {0, 0, {}, 3e-4, 12.01},
        {1, 0, {}, 3e-4, 2.05},
    };
    const std::vector<WaveSampleRecord> b3_samples{
        {0, 0, {}, 4e-4, 12.00},
        {1, 0, {}, 4e-4, 2.00},
    };

    const auto b1_bytes = encode_wave_block(1, 1, 40, 2, 0, b1_samples);
    const auto b2_bytes = encode_wave_block(2, 41, 80, 2, 0, b2_samples);
    const auto b3_bytes = encode_wave_block(
        3, 81, 100, 2, kWaveBlockTail | kWaveBlockPartialTail, b3_samples);

    write_bytes(run_dir / "waves" / format_block_filename(1), b1_bytes);
    write_bytes(run_dir / "waves" / format_block_filename(2), b2_bytes);
    write_bytes(run_dir / "waves" / format_block_filename(3), b3_bytes);

    auto crc_of_payload = [](const std::vector<std::uint8_t>& blk) {
        WaveBlockHeader hdr{};
        std::memcpy(&hdr, blk.data(), sizeof(hdr));
        return hdr.payload_crc32;
    };

    const nlohmann::json index_json{
        {"schemaVersion", "1.0"},
        {"publishedSeq", 100},
        {"blocks", nlohmann::json::array({
            {{"blockSeq", 1}, {"file", format_block_filename(1)}, {"commitSeqStart", 1}, {"commitSeqEnd", 40}, {"sampleCount", 4}, {"crc32", crc_of_payload(b1_bytes)}},
            {{"blockSeq", 2}, {"file", format_block_filename(2)}, {"commitSeqStart", 41}, {"commitSeqEnd", 80}, {"sampleCount", 4}, {"crc32", crc_of_payload(b2_bytes)}},
            {{"blockSeq", 3}, {"file", format_block_filename(3)}, {"commitSeqStart", 81}, {"commitSeqEnd", 100}, {"sampleCount", 2}, {"crc32", crc_of_payload(b3_bytes)}},
        })},
    };
    write_text(run_dir / "waves" / "index.json", index_json.dump(2) + "\n");

    std::ostringstream ev_ss;
    ev_ss << R"({"time":0.0001,"tick":10000,"microstep":0,"priority":0,"stableId":"buck/pwm/load","sequence":0,"commitSeq":25,"registers":{"period":1000}})" << '\n'
          << R"({"recordType":"coverage","coveredCommitSeq":100,"time":0.0004})" << '\n';
    write_text(run_dir / "events.jsonl", ev_ss.str());

    write_text(run_dir / "diagnostics.jsonl",
               R"({"severity":"info","code":"run.started","message":"Simulation started"})" "\n");

    const nlohmann::json metrics_json{
        {"schemaVersion", "1.0"},
        {"statisticalWindow", {{"startTime", 0.0}, {"endTime", 4e-4}, {"integrationMethod", "variable_timestep_trapezoidal"}}},
        {"signals", {
            {"v_out", {{"sampleCount", 5}, {"mean", 12.00125}, {"rms", 12.00125}, {"min", 11.95}, {"max", 12.02}}},
            {"i_l", {{"sampleCount", 5}, {"mean", 2.0125}, {"rms", 2.01494}, {"min", 1.80}, {"max", 2.10}}},
        }},
    };
    write_text(run_dir / "metrics.json", metrics_json.dump(2) + "\n");

    const nlohmann::json manifest{
        {"format", "ddea.run/1"},
        {"runId", run_id},
        {"engineVersion", "0.2.0"},
        {"digest", snap.digest},
        {"projectRoot", (repo_root() / "tests" / "platform" / "fixtures").generic_string()},
        {"simulated", true},
        {"status", "completed"},
        {"terminationReason", "normal"},
        {"lastCommitSeq", 100},
        {"publishedPrefixSeq", 100},
    };
    write_text(run_dir / "manifest.json", manifest.dump(2) + "\n");
}

void test_cancelled_p2_multirate_prefix() {
    using namespace ddea::platform;
    TempDir tmp("p2_multirate");
    Diagnostics errors;
    auto project = read_project(repo_root() / "tests/platform/fixtures/buck.ddec", errors);
    project.document["experiment"]["workload"] = {{"kind", "buck-g1"}, {"mode", "open"}};
    validate_project(project, errors);
    const auto snap = lock_project(project, errors);
    CHECK(errors.empty());
    write_text(tmp.path / "snapshot/input.json", encode_snapshot(snap).dump());

    // A spike and gate transitions strictly inside a cycle are invisible in
    // the endpoint values. Recording two separate blocks also checks the join.
    constexpr double dt = 1e-7;
    {
        Recorder writer(tmp.path, 1);
        for (int i = 0; i < 2; ++i) {
            auto trace = Json::array();
            for (int tick = i; tick <= i * 100; ++tick) {
                trace.push_back(Json::array({tick * dt, tick == 50 ? 15 : 12, tick == 60 ? 4 : 1,
                                             int(tick >= 30 && tick < 55)}));
            }
            auto events = Json::array();
            if (i) {
                events.push_back({{"tick", 30}, {"source", "gate"}, {"left", 0}, {"right", 1}});
                events.push_back({{"tick", 55}, {"source", "gate"}, {"left", 1}, {"right", 0}});
            }
            writer.push({{"s", i + 1}, {"time", i * 100 * dt}, {"microstep", 0},
                         {"values", {{"vout", 12}, {"iL", 1}, {"gate", 0}, {"duty", 0.25}}},
                         {"units", {{"vout", "V"}, {"iL", "A"}, {"gate", "1"}, {"duty", "1"}}},
                         {"events", events}, {"trace", trace}});
        }
        writer.flush();
    }
    publish_record(tmp.path, "cancelled", "", snap, {"cancelled", "", 2, 2, true, true},
                   {{"workload", "buck-g1"}, {"steps", 2001}, {"mode", "open"}}, {"accepted", "cancelled"});
    const auto before = capture_directory_tree(tmp.path);
    RunDirectoryResult run;
    CHECK(load_run_directory(tmp.path, run));
    CHECK(!run.is_complete && run.has_waveforms && !run.recorded_metrics);
    CHECK(run.verified_prefix_d == 2 && run.verified_block_count == 2);
    const auto& ds = run.dataset;
    CHECK(ds.events.size() == 2 && ds.events[0].key.tick == 30 && ds.events[0].key.time_s == 30 * dt);
    CHECK(ds.events[1].state_changes.at("right") == 0);
    const auto window = default_statistical_window(ds);
    CHECK(window.has_value());
    std::map<std::string, SignalMetrics> metrics;
    std::vector<ddea::app::Diagnostic> diags;
    CHECK(compute_dataset_metrics(ds, *window, metrics, diags));
    CHECK(metrics.at("vout").sample_count == 101 && metrics.at("vout").max == 15);
    CHECK(metrics.at("iL").sample_count == 101 && metrics.at("iL").max == 4);
    CHECK(metrics.at("gate").sample_count == 101 && std::abs(metrics.at("gate").mean - 0.25) < 1e-12);
    CHECK(metrics.at("duty").sample_count == 2);
    MultiResEnvelopeCache cache;
    cache.ingest_dataset(ds);
    const auto screen = cache.build_screen_envelope(0, 100 * dt, 8);
    const auto it = std::ranges::find_if(screen.signals, [](const auto& s) { return s.descriptor.id == "vout"; });
    CHECK(it != screen.signals.end());
    CHECK(std::ranges::any_of(it->buckets, [](const auto& b) { return b.v_max == 15; }));
    assert_read_only_unchanged(tmp.path, before);
}

void test_p1_run_directory_readonly() {
    TempDir tmp("p1");
    const auto snap = build_buck_snapshot();
    const fs::path proj_root = repo_root() / "tests" / "platform" / "fixtures";

    write_text(tmp.path / "snapshot" / "input.json",
               ddea::platform::encode_snapshot(snap).dump(2) + "\n");
    const nlohmann::json manifest{
        {"format", "ddea.p1.test/1"},
        {"runId", "0123456789abcdef0123456789abcdef"},
        {"executor", "test"},
        {"simulated", false},
        {"status", "completed"},
        {"digest", snap.digest},
        {"projectRoot", proj_root.generic_string()},
        {"authorization", "none"},
    };
    write_text(tmp.path / "manifest.json", manifest.dump(2) + "\n");

    const auto before = capture_directory_tree(tmp.path);
    RunDirectoryResult res;
    CHECK(load_run_directory(tmp.path, res));
    assert_read_only_unchanged(tmp.path, before);

    CHECK(res.ok);
    CHECK(res.manifest.format == "ddea.p1.test/1");
    CHECK(!res.simulated);
    CHECK(!res.has_waveforms);
    CHECK(res.snapshot_valid);
    CHECK(res.is_complete);
    CHECK(!res.s_known);
    CHECK(!res.last_commit_s.has_value());
    CHECK(res.verified_prefix_d == 0);
}

void test_complete_formal_run_with_partial_tail() {
    TempDir tmp("complete");
    const auto snap = build_buck_snapshot();
    write_complete_formal_run(tmp.path, snap, "run_complete_01");

    const auto before = capture_directory_tree(tmp.path);
    RunDirectoryResult res;
    CHECK(load_run_directory(tmp.path, res));
    assert_read_only_unchanged(tmp.path, before);

    CHECK(res.ok);
    CHECK(res.manifest.format == "ddea.run/1");
    CHECK(res.simulated);
    CHECK(res.has_waveforms);
    CHECK(res.snapshot_valid);
    CHECK(res.is_complete);
    CHECK(!res.inferred_crash);
    CHECK(res.s_known);
    CHECK(res.last_commit_s.has_value() && *res.last_commit_s == 100);
    CHECK(res.verified_wave_seq == 100);
    CHECK(res.verified_event_seq == 100);
    CHECK(res.indexed_seq == 100);
    CHECK(res.verified_prefix_d == 100);
    CHECK(res.verified_block_count == 3);
    CHECK(!res.wave_gap_detected);
    CHECK(!res.first_gap_block_seq.has_value());
    CHECK(res.has_partial_tail);
    CHECK(res.dataset.signals.size() == 2);
    CHECK(res.dataset.signals[0].samples.size() == 5);
    CHECK(res.dataset.signals[1].samples.size() == 5);
    CHECK(res.dataset.events.size() == 1);
    CHECK(res.recorded_metrics.has_value());
}

void test_block_gap_block2_missing() {
    TempDir tmp("gap");
    const auto snap = build_buck_snapshot();
    write_complete_formal_run(tmp.path, snap, "run_gap_01");
    CHECK(fs::remove(tmp.path / "waves" / format_block_filename(2)));

    const auto before = capture_directory_tree(tmp.path);
    RunDirectoryResult res;
    CHECK(load_run_directory(tmp.path, res));
    assert_read_only_unchanged(tmp.path, before);

    CHECK(res.ok);
    CHECK(!res.is_complete);
    CHECK(res.wave_gap_detected);
    CHECK(res.first_gap_block_seq.has_value() && *res.first_gap_block_seq == 2);
    CHECK(res.verified_wave_seq == 40);
    CHECK(res.verified_prefix_d == 40);
    CHECK(res.verified_block_count == 1);
    CHECK(find_diag(res.diagnostics, "run.wave_gap") != nullptr);
    // Block 3 must NOT be ingested past the gap at block 2.
    CHECK(res.dataset.signals[0].samples.size() == 2);
}

void test_header_and_payload_crc_corruption() {
    const auto snap = build_buck_snapshot();

    // Header CRC corruption in block 2
    {
        TempDir tmp("hdr_crc");
        write_complete_formal_run(tmp.path, snap, "run_hdr_crc");
        const fs::path b2 = tmp.path / "waves" / format_block_filename(2);
        auto bytes = read_bytes(b2);
        bytes[12] ^= 0x01u; // Flip bit in flags without updating header_crc32
        write_bytes(b2, bytes);

        const auto before = capture_directory_tree(tmp.path);
        RunDirectoryResult res;
        CHECK(load_run_directory(tmp.path, res));
        assert_read_only_unchanged(tmp.path, before);

        CHECK(!res.is_complete);
        CHECK(res.wave_gap_detected);
        CHECK(res.first_gap_block_seq.has_value() && *res.first_gap_block_seq == 2);
        CHECK(res.verified_wave_seq == 40);
        CHECK(res.verified_prefix_d == 40);
        CHECK(find_diag(res.diagnostics, "run.wave_block_corrupt") != nullptr);
    }

    // Payload CRC corruption in block 2
    {
        TempDir tmp("pay_crc");
        write_complete_formal_run(tmp.path, snap, "run_pay_crc");
        const fs::path b2 = tmp.path / "waves" / format_block_filename(2);
        auto bytes = read_bytes(b2);
        bytes[sizeof(WaveBlockHeader) + 16] ^= 0x80u;
        write_bytes(b2, bytes);

        const auto before = capture_directory_tree(tmp.path);
        RunDirectoryResult res;
        CHECK(load_run_directory(tmp.path, res));
        assert_read_only_unchanged(tmp.path, before);

        CHECK(!res.is_complete);
        CHECK(res.wave_gap_detected);
        CHECK(res.first_gap_block_seq.has_value() && *res.first_gap_block_seq == 2);
        CHECK(res.verified_wave_seq == 40);
        CHECK(res.verified_prefix_d == 40);
        CHECK(find_diag(res.diagnostics, "run.wave_block_corrupt") != nullptr);
    }
}

void test_cancelled_force_kill_run() {
    TempDir tmp("cancelled");
    const auto snap = build_buck_snapshot();
    write_complete_formal_run(tmp.path, snap, "run_cancelled_01");

    // Remove block 3, make block 2 a partial tail covering 41..80, publish S=100, status="cancelled".
    CHECK(fs::remove(tmp.path / "waves" / format_block_filename(3)));
    const std::vector<WaveSampleRecord> b2_samples{
        {0, 0, {}, 2e-4, 12.02},
        {1, 0, {}, 2e-4, 2.10},
        {0, 0, {}, 3e-4, 12.01},
        {1, 0, {}, 3e-4, 2.05},
    };
    const auto b2_bytes = encode_wave_block(2, 41, 80, 2, kWaveBlockPartialTail, b2_samples);
    write_bytes(tmp.path / "waves" / format_block_filename(2), b2_bytes);

    const nlohmann::json index_json{
        {"schemaVersion", "1.0"},
        {"publishedSeq", 80},
    };
    write_text(tmp.path / "waves" / "index.json", index_json.dump(2) + "\n");
    write_text(tmp.path / "events.jsonl",
               R"({"recordType":"coverage","coveredCommitSeq":80,"time":0.0003})" "\n");

    const nlohmann::json manifest{
        {"format", "ddea.run/1"},
        {"runId", "run_cancelled_01"},
        {"digest", snap.digest},
        {"simulated", true},
        {"status", "cancelled"},
        {"terminationReason", "force_kill"},
        {"lastCommitSeq", 100},
        {"publishedPrefixSeq", 80},
    };
    write_text(tmp.path / "manifest.json", manifest.dump(2) + "\n");

    RunDirectoryResult res;
    CHECK(load_run_directory(tmp.path, res));
    CHECK(res.ok);
    CHECK(!res.is_complete);
    CHECK(res.manifest.status == "cancelled");
    CHECK(res.manifest.termination_reason == "force_kill");
    CHECK(res.last_commit_s.has_value() && *res.last_commit_s == 100);
    CHECK(res.verified_wave_seq == 80);
    CHECK(res.verified_event_seq == 80);
    CHECK(res.indexed_seq == 80);
    CHECK(res.verified_prefix_d == 80);
    CHECK(res.has_partial_tail);
}

void test_process_crash_mixed_watermarks_d_equals_100() {
    TempDir tmp("crash");
    const auto snap = build_buck_snapshot();
    write_text(tmp.path / "snapshot" / "input.json",
               ddea::platform::encode_snapshot(snap).dump(2) + "\n");
    write_text(tmp.path / "waves" / "dictionary.json", make_dictionary_json().dump(2) + "\n");

    // Wave blocks up to 104: block 1 (1..50), block 2 (51..100), block 3 (101..104).
    const std::vector<WaveSampleRecord> b1{
        {0, 0, {}, 0.0, 12.0}, {1, 0, {}, 0.0, 2.0},
    };
    const std::vector<WaveSampleRecord> b2{
        {0, 0, {}, 1e-4, 12.1}, {1, 0, {}, 1e-4, 2.1},
    };
    const std::vector<WaveSampleRecord> b3{
        {0, 0, {}, 2e-4, 12.2}, {1, 0, {}, 2e-4, 2.2},
    };
    write_bytes(tmp.path / "waves" / format_block_filename(1), encode_wave_block(1, 1, 50, 2, 0, b1));
    write_bytes(tmp.path / "waves" / format_block_filename(2), encode_wave_block(2, 51, 100, 2, 0, b2));
    write_bytes(tmp.path / "waves" / format_block_filename(3), encode_wave_block(3, 101, 104, 2, 0, b3));

    // index.json publishedSeq = 100
    write_text(tmp.path / "waves" / "index.json",
               nlohmann::json{{"schemaVersion", "1.0"}, {"publishedSeq", 100}}.dump(2) + "\n");

    // events.jsonl: covered to 102, plus truncated crash tail
    std::ostringstream ev_ss;
    ev_ss << R"({"time":0.0001,"tick":10000,"microstep":0,"priority":0,"stableId":"buck/pwm/load","sequence":0,"commitSeq":90})" << '\n'
          << R"({"recordType":"coverage","coveredCommitSeq":102,"time":0.00015})" << '\n'
          << R"({"recordType":"event","commitSeq":103)"; // Truncated mid-write
    write_text(tmp.path / "events.jsonl", ev_ss.str());

    // diagnostics.jsonl: 1 valid entry + truncated crash tail
    std::ostringstream diag_ss;
    diag_ss << R"({"severity":"warning","code":"solver.step_cut","message":"Step size reduced"})" << '\n'
            << R"({"severity":"error","code":"truncated)";
    write_text(tmp.path / "diagnostics.jsonl", diag_ss.str());

    // manifest.json: status="running", lastCommitSeq S = 105
    const nlohmann::json manifest{
        {"format", "ddea.run/1"},
        {"runId", "run_crash_105"},
        {"digest", snap.digest},
        {"simulated", true},
        {"status", "running"},
        {"terminationReason", "process_crash"},
        {"lastCommitSeq", 105},
    };
    write_text(tmp.path / "manifest.json", manifest.dump(2) + "\n");

    const auto before = capture_directory_tree(tmp.path);
    RunDirectoryResult res;
    CHECK(load_run_directory(tmp.path, res));
    assert_read_only_unchanged(tmp.path, before);

    CHECK(res.ok);
    CHECK(!res.is_complete);
    CHECK(res.inferred_crash);
    CHECK(res.events_truncated_tail);
    CHECK(res.diagnostics_truncated_tail);
    CHECK(res.s_known);
    CHECK(res.last_commit_s.has_value() && *res.last_commit_s == 105);
    CHECK(res.verified_wave_seq == 104);
    CHECK(res.verified_event_seq == 102);
    CHECK(res.indexed_seq == 100);
    // D = min(104, 102, 100) = 100; block 3 (101..104) trimmed out of dataset.
    CHECK(res.verified_prefix_d == 100);
    CHECK(res.dataset.signals[0].samples.size() == 2);
    CHECK(res.dataset.signals[1].samples.size() == 2);
    CHECK(find_diag(res.diagnostics, "run.inferred_crash") != nullptr);
    CHECK(find_diag(res.diagnostics, "run.events_truncated_tail") != nullptr);
    CHECK(find_diag(res.diagnostics, "run.diagnostics_truncated_tail") != nullptr);
}

void test_corrupt_index_and_missing_dictionary() {
    const auto snap = build_buck_snapshot();

    // Corrupt index.json -> must NOT fall back to verified_wave_seq
    {
        TempDir tmp("corrupt_idx");
        write_complete_formal_run(tmp.path, snap, "run_corrupt_idx");
        write_text(tmp.path / "waves" / "index.json", "{ \"schemaVersion\": \"1.0\", \"publishedSeq\": ");

        RunDirectoryResult res;
        CHECK(load_run_directory(tmp.path, res));
        CHECK(!res.is_complete);
        CHECK(res.index_invalid);
        CHECK(res.indexed_seq == 0);
        CHECK(res.verified_prefix_d == 0);
        CHECK(find_diag(res.diagnostics, "run.index_invalid") != nullptr);
    }

    // Missing dictionary.json -> dictionary_invalid, D == 0, is_complete == false
    {
        TempDir tmp("missing_dict");
        write_complete_formal_run(tmp.path, snap, "run_missing_dict");
        CHECK(fs::remove(tmp.path / "waves" / "dictionary.json"));

        RunDirectoryResult res;
        CHECK(load_run_directory(tmp.path, res));
        CHECK(!res.is_complete);
        CHECK(res.dictionary_invalid);
        CHECK(res.verified_wave_seq == 0);
        CHECK(res.verified_prefix_d == 0);
        CHECK(find_diag(res.diagnostics, "run.dictionary_invalid") != nullptr);
    }

    // Malformed optional thd field in metrics.json (windowStart = "bad") -> run.metrics_invalid & is_complete == false
    {
        TempDir tmp("bad_metrics_thd");
        write_complete_formal_run(tmp.path, snap, "run_bad_metrics_thd");
        const nlohmann::json bad_metrics{
            {"schemaVersion", "1.0"},
            {"statisticalWindow", {{"startTime", 0.0}, {"endTime", 4e-4}, {"integrationMethod", "variable_timestep_trapezoidal"}}},
            {"signals", {
                {"v_out", {{"sampleCount", 5}, {"mean", 12.00125}, {"rms", 12.00125}, {"min", 11.95}, {"max", 12.02}}},
            }},
            {"thd", {
                {"i_ac", {
                    {"fundamentalHz", 50.0},
                    {"cycleCount", 10},
                    {"minHarmonic", 2},
                    {"maxHarmonic", 40},
                    {"resampleRateHz", 20000.0},
                    {"fundamentalRms", 10.0},
                    {"thdRatio", 0.03},
                    {"windowStart", "bad"},
                }},
            }},
        };
        write_text(tmp.path / "metrics.json", bad_metrics.dump(2) + "\n");

        RunDirectoryResult res;
        CHECK(load_run_directory(tmp.path, res));
        CHECK(!res.is_complete);
        CHECK(!res.recorded_metrics.has_value());
        CHECK(find_diag(res.diagnostics, "run.metrics_invalid") != nullptr);
    }
}

} // namespace

int main() {
    test_p1_run_directory_readonly();
    test_cancelled_p2_multirate_prefix();
    test_complete_formal_run_with_partial_tail();
    test_block_gap_block2_missing();
    test_header_and_payload_crc_corruption();
    test_cancelled_force_kill_run();
    test_process_crash_mixed_watermarks_d_equals_100();
    test_corrupt_index_and_missing_dictionary();
    return 0;
}
