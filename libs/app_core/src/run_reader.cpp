#include <ddea/app/run_reader.hpp>

#include <ddea/platform/project.hpp>
#include <ddea/platform/record.hpp>

#include <algorithm>
#include <array>
#include <charconv>
#include <cmath>
#include <cstring>
#include <fstream>
#include <limits>
#include <set>
#include <sstream>
#include <stdexcept>
#include <unordered_map>
#include <unordered_set>

namespace ddea::app {
namespace {

namespace fs = std::filesystem;

constexpr std::array<std::uint32_t, 256> make_crc32_table() noexcept {
    std::array<std::uint32_t, 256> table{};
    for (std::uint32_t i = 0; i < 256; ++i) {
        std::uint32_t c = i;
        for (int b = 0; b < 8; ++b) {
            c = (c & 1u) ? (0xEDB88320u ^ (c >> 1)) : (c >> 1);
        }
        table[i] = c;
    }
    return table;
}

constexpr auto kCrc32Table = make_crc32_table();

std::string path_to_utf8(const fs::path& p) {
    const auto u8 = p.generic_u8string();
    return std::string(u8.begin(), u8.end());
}

fs::path utf8_to_path(std::string_view text) {
    return fs::path(std::u8string(text.begin(), text.end()));
}

bool is_nonblank(const nlohmann::json& v) noexcept {
    if (!v.is_string()) return false;
    const auto& s = v.get_ref<const std::string&>();
    return s.find_first_not_of(" \t\r\n") != std::string::npos;
}

std::string normalize_hex64(std::string_view text) {
    if (text.size() != 64) return {};
    std::string out(text);
    for (char& ch : out) {
        if (ch >= 'A' && ch <= 'F') {
            ch = static_cast<char>(ch + ('a' - 'A'));
        } else if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f'))) {
            return {};
        }
    }
    return out;
}

bool parse_u64(const nlohmann::json& v, std::uint64_t& out) noexcept {
    if (v.is_number_unsigned()) {
        out = v.get<std::uint64_t>();
        return true;
    }
    if (v.is_number_integer()) {
        const auto s = v.get<std::int64_t>();
        if (s >= 0) {
            out = static_cast<std::uint64_t>(s);
            return true;
        }
    }
    return false;
}

bool parse_u32(const nlohmann::json& v, std::uint32_t& out) noexcept {
    std::uint64_t val = 0;
    if (!parse_u64(v, val) || val > UINT32_MAX) return false;
    out = static_cast<std::uint32_t>(val);
    return true;
}

bool parse_finite_double(const nlohmann::json& v, double& out) noexcept {
    if (!v.is_number()) return false;
    const double d = v.get<double>();
    if (!std::isfinite(d)) return false;
    out = d;
    return true;
}

bool parse_json_strict(std::string_view text, nlohmann::json& out, std::string& error_out) {
    std::vector<std::set<std::string>> objects;
    auto check = [&](int depth, nlohmann::json::parse_event_t event, nlohmann::json& value) {
        if (depth > 128) throw std::invalid_argument("JSON nesting exceeds 128");
        if (event == nlohmann::json::parse_event_t::object_start) objects.emplace_back();
        if (event == nlohmann::json::parse_event_t::object_end) objects.pop_back();
        if (event == nlohmann::json::parse_event_t::key &&
            !objects.back().insert(value.get<std::string>()).second) {
            throw std::invalid_argument("Duplicate JSON key: " + value.dump());
        }
        return true;
    };
    try {
        out = nlohmann::json::parse(text.begin(), text.end(), check, true);
        return true;
    } catch (const std::exception& e) {
        error_out = e.what();
        return false;
    }
}

bool read_file_text(const fs::path& path, std::string& out, std::string& error_out) {
    std::error_code ec;
    if (!fs::is_regular_file(path, ec)) {
        error_out = "Expected a readable regular file: " + path_to_utf8(path);
        return false;
    }
    std::ifstream in(path, std::ios::binary);
    if (!in) {
        error_out = "Cannot open file: " + path_to_utf8(path);
        return false;
    }
    std::ostringstream ss;
    ss << in.rdbuf();
    if (in.bad()) {
        error_out = "Failed reading file: " + path_to_utf8(path);
        return false;
    }
    out = ss.str();
    return true;
}

bool read_file_bytes(const fs::path& path, std::vector<std::uint8_t>& out, std::string& error_out) {
    std::error_code ec;
    if (!fs::is_regular_file(path, ec)) {
        error_out = "Expected a readable regular file: " + path_to_utf8(path);
        return false;
    }
    std::ifstream in(path, std::ios::binary | std::ios::ate);
    if (!in) {
        error_out = "Cannot open file: " + path_to_utf8(path);
        return false;
    }
    const auto sz = in.tellg();
    if (sz < 0) {
        error_out = "Cannot determine size of file: " + path_to_utf8(path);
        return false;
    }
    out.resize(static_cast<std::size_t>(sz));
    in.seekg(0, std::ios::beg);
    if (!out.empty()) {
        in.read(reinterpret_cast<char*>(out.data()), static_cast<std::streamsize>(out.size()));
    }
    if (in.bad() || static_cast<std::size_t>(in.gcount()) != out.size()) {
        error_out = "Failed reading binary file: " + path_to_utf8(path);
        return false;
    }
    return true;
}

void push_diag(std::vector<RunDiagnosticEntry>& diags,
               std::string severity,
               std::string code,
               std::string message,
               std::string pointer = {},
               std::string source_location = {}) {
    RunDiagnosticEntry entry;
    entry.severity = std::move(severity);
    entry.code = std::move(code);
    entry.pointer = std::move(pointer);
    entry.source_location = std::move(source_location);
    entry.message = std::move(message);
    diags.push_back(std::move(entry));
}

bool has_error_or_fatal(const std::vector<RunDiagnosticEntry>& diags) noexcept {
    for (const auto& d : diags) {
        if (d.severity == "error" || d.severity == "fatal") {
            return true;
        }
    }
    return false;
}

bool parse_statistical_window_json(const nlohmann::json& obj,
                                   StatisticalWindow& out,
                                   std::string_view pointer,
                                   std::vector<RunDiagnosticEntry>& diagnostics) {
    if (!obj.is_object()) {
        push_diag(diagnostics, "error", "run.metrics_invalid",
                  "Expected JSON object for statisticalWindow", std::string(pointer));
        return false;
    }
    if (!obj.contains("startTime") || !parse_finite_double(obj.at("startTime"), out.start_time)) {
        push_diag(diagnostics, "error", "run.metrics_invalid",
                  "Invalid or missing statisticalWindow.startTime",
                  std::string(pointer) + "/startTime");
        return false;
    }
    if (!obj.contains("endTime") || !parse_finite_double(obj.at("endTime"), out.end_time) ||
        out.end_time <= out.start_time) {
        push_diag(diagnostics, "error", "run.metrics_invalid",
                  "Invalid or missing statisticalWindow.endTime",
                  std::string(pointer) + "/endTime");
        return false;
    }
    if (obj.contains("integrationMethod")) {
        if (!is_nonblank(obj.at("integrationMethod"))) {
            push_diag(diagnostics, "error", "run.metrics_invalid",
                      "Invalid statisticalWindow.integrationMethod",
                      std::string(pointer) + "/integrationMethod");
            return false;
        }
        out.integration_method = obj.at("integrationMethod").get<std::string>();
    } else {
        out.integration_method = "variable_timestep_trapezoidal";
    }
    return true;
}

bool parse_power_channel_list(const nlohmann::json& arr,
                              std::vector<PowerChannelSpec>& out,
                              std::string_view pointer,
                              std::vector<RunDiagnosticEntry>& diagnostics) {
    if (!arr.is_array()) {
        push_diag(diagnostics, "error", "run.metrics_invalid",
                  "Expected array for power channels", std::string(pointer));
        return false;
    }
    out.clear();
    for (std::size_t i = 0; i < arr.size(); ++i) {
        const auto& item = arr[i];
        const std::string p = std::string(pointer) + "/" + std::to_string(i);
        if (!item.is_object()) {
            push_diag(diagnostics, "error", "run.metrics_invalid",
                      "Expected object for power channel", p);
            return false;
        }
        PowerChannelSpec spec;
        if (item.contains("powerSignalId") && item.at("powerSignalId").is_string()) {
            spec.power_signal_id = item.at("powerSignalId").get<std::string>();
        }
        if (item.contains("voltageSignalId") && item.at("voltageSignalId").is_string()) {
            spec.voltage_signal_id = item.at("voltageSignalId").get<std::string>();
        }
        if (item.contains("currentSignalId") && item.at("currentSignalId").is_string()) {
            spec.current_signal_id = item.at("currentSignalId").get<std::string>();
        }
        out.push_back(std::move(spec));
    }
    return true;
}

bool parse_block_seq_filename(std::string_view filename, std::uint64_t& seq_out) noexcept {
    if (!filename.starts_with("block_") || !filename.ends_with(".bin")) return false;
    const auto digits = filename.substr(6, filename.size() - 10);
    if (digits.empty()) return false;
    std::uint64_t val = 0;
    const auto [ptr, ec] = std::from_chars(digits.data(), digits.data() + digits.size(), val);
    if (ec != std::errc{} || ptr != digits.data() + digits.size() || val == 0) return false;
    seq_out = val;
    return true;
}

template <typename T>
T read_le(const std::uint8_t* p) noexcept {
    T val{};
    std::memcpy(&val, p, sizeof(T));
    return val;
}

struct IndexBlockEntry {
    std::uint64_t block_seq{};
    std::string file;
    std::uint64_t commit_seq_start{};
    std::uint64_t commit_seq_end{};
    std::optional<std::uint32_t> sample_count;
    std::optional<std::uint32_t> crc32;
};

struct BlockSliceRecord {
    std::uint64_t commit_seq_start{};
    std::uint64_t commit_seq_end{};
    std::vector<std::size_t> per_signal_counts;
};

using platform::Json;

void require_p2(bool condition, const char* message) {
    if (!condition) throw std::invalid_argument(message);
}

double p2_number(const Json& value) {
    double result{};
    require_p2(parse_finite_double(value, result), "Expected a finite numeric P2 sample");
    return result;
}

// P2 commits are not samples: a Buck commit closes a whole switching cycle.
// Expand only the three trace channels; the remaining values are clocked once
// per commit. Do not insert a second sample at the shared cycle endpoint.
WaveformDataset decode_p2(const std::vector<Json>& frames, const RunManifestInfo& info,
                          const Json& model) {
    const bool buck = info.workload == "buck-g1";
    constexpr std::uint64_t cycle_ticks = 100;
    WaveformDataset ds;
    ds.fixture_id = info.run_id;
    ds.timescale.tick_seconds = buck ? 1e-7 : p2_number(model.at("clocks").at(0).at("period"));
    require_p2(ds.timescale.tick_seconds > 0, "Invalid P2 clock");
    if (frames.empty()) return ds;

    const auto& units = frames.front().at("units");
    require_p2(units.is_object() && units.at("duty") == "1", "Invalid P2 signal dictionary");
    if (buck || info.workload == "pi-samples") require_p2(units.at("vout") == "V", "Invalid vout unit");
    if (buck) require_p2(units.at("iL") == "A" && units.at("gate") == "1", "Invalid Buck trace units");
    if (!buck) require_p2(units.size() == (info.workload == "pi-samples" ? 2u : 1u),
                         "Unexpected channels in non-simulated workload");

    // Trace columns are fixed by buck-g1/1, independent of JSON member order.
    std::array<SignalSeries*, 3> trace{};
    std::vector<SignalSeries*> periodic;
    ds.signals.reserve(units.size());
    for (const auto& [id, unit] : units.items()) {
        require_p2(!id.empty() && (unit == "V" || unit == "A" || unit == "1"), "Invalid P2 signal or unit");
        auto& series = ds.signals.emplace_back();
        auto& desc = series.descriptor;
        desc.id = desc.name = id;
        desc.unit = unit.get<std::string>();
        if (unit == "V") desc.quantity = SignalQuantity::Voltage;
        else if (unit == "A") desc.quantity = SignalQuantity::Current;
        else if (id == "gate") desc.quantity = SignalQuantity::Logic;
        else if (id == "active" || id == "shadow" || id == "calls") desc.quantity = SignalQuantity::Register;
        if (unit == "1") desc.kind = desc.quantity == SignalQuantity::Register ? "register" : "discrete";
        if (!buck) desc.name += " (" + info.workload + ", not simulated)";

        if (buck && id == "vout") trace[0] = &series;
        else if (buck && id == "iL") trace[1] = &series;
        else if (buck && id == "gate") trace[2] = &series;
        else periodic.push_back(&series);
    }
    if (buck) {
        for (auto* channel : trace) channel->samples.reserve(1 + (frames.size() - 1) * cycle_ticks);
    }
    for (auto* channel : periodic) channel->samples.reserve(frames.size());

    for (std::size_t i = 0; i < frames.size(); ++i) {
        const auto& frame = frames[i];
        const auto& values = frame.at("values");
        const auto time = p2_number(frame.at("time"));
        const auto tick = i * (buck ? cycle_ticks : 1);
        const auto expected = static_cast<double>(tick) * ds.timescale.tick_seconds;
        require_p2(std::abs(time - expected) <= 1e-12 * std::abs(expected), "P2 frame clock mismatch");
        require_p2(frame.at("units") == units && values.size() == units.size(), "P2 channels changed");
        for (auto* channel : periodic) {
            channel->samples.push_back({time, SampleSide::Continuous, p2_number(values.at(channel->descriptor.id))});
        }
        if (buck) {
            const auto& rows = frame.at("trace");
            require_p2(rows.is_array() && rows.size() == (i ? cycle_ticks : 1), "Missing Buck trace samples");
            for (const auto& row : rows) {
                require_p2(row.is_array() && row.size() == 4, "Invalid Buck trace row");
                const auto t = p2_number(row[0]);
                const auto t_expected = static_cast<double>(trace[0]->samples.size()) * ds.timescale.tick_seconds;
                require_p2(std::abs(t - t_expected) <= 1e-12 * t_expected, "Non-contiguous Buck trace clock");
                require_p2(row[3] == 0 || row[3] == 1, "Invalid Buck gate level");
                for (std::size_t col = 0; col < trace.size(); ++col) {
                    trace[col]->samples.push_back({t, SampleSide::Continuous, p2_number(row[col + 1])});
                }
            }
            for (auto* channel : trace) {
                const auto& last = channel->samples.back();
                require_p2(last.time == time && last.value == p2_number(values.at(channel->descriptor.id)),
                           "Buck trace endpoint disagrees with frame");
            }
        }

        std::uint32_t microstep{};
        require_p2(parse_u32(frame.at("microstep"), microstep), "Invalid P2 microstep");
        for (const auto& event : frame.at("events")) {
            auto event_tick = tick;
            if (event.contains("tick")) require_p2(parse_u64(event.at("tick"), event_tick), "Invalid event tick");
            const auto first_tick = buck && i ? tick - cycle_ticks + 1 : tick;
            require_p2(event_tick >= first_tick && event_tick <= tick &&
                       (ds.events.empty() || ds.events.back().key.tick <= event_tick),
                       "P2 event outside commit or out of order");
            const auto source = event.at("source").get<std::string>();
            // Preserve producer order at equal ticks, before stable-id sorting in DiffEngine.
            const auto order = !ds.events.empty() && ds.events.back().key.tick == event_tick
                ? ds.events.back().key.priority + 1 : 0u;
            auto& ev = ds.events.emplace_back();
            ev.key = {event_tick == tick ? time : static_cast<double>(event_tick) * ds.timescale.tick_seconds,
                      event_tick, microstep, order, source, ds.events.size() - 1};
            ev.source = source;
            ev.state_changes = {{"left", event.at("left")}, {"right", event.at("right")}};
        }
    }
    return ds;
}

bool load_p2(const Json& manifest, const platform::Snapshot& snapshot, RunDirectoryResult& out) {
    if (!out.snapshot_valid) return false;
    try {
        auto& info = out.manifest;
        const auto& work = snapshot.model.at("experiment").at("workload");
        info.workload = work.at("kind").get<std::string>();
        info.engine_version = manifest.at("engine").get<std::string>();
        const bool buck = info.workload == "buck-g1";
        std::uint64_t published{}, seen{}, final_seq{};
        require_p2(parse_u64(manifest.at("D"), published) && parse_u64(manifest.at("lastSeen"), seen) &&
                   published <= seen, "Invalid P2 published prefix");
        info.published_prefix_seq = published;
        if (!manifest.at("S").is_null()) {
            require_p2(parse_u64(manifest.at("S"), final_seq) && final_seq == seen, "Invalid P2 final sequence");
            info.last_commit_seq = out.last_commit_s = final_seq;
            out.s_known = true;
        }

        std::vector<Json> frames;
        platform::Diagnostics errors;
        if (info.status == "completed") {
            frames = platform::verify_record(out.run_dir, manifest, snapshot, errors);
            for (const auto& d : errors) push_diag(out.diagnostics, "error", d.code, d.message, d.pointer);
            // Only a short verified prefix is recoverable. Never bypass a rejected
            // identity, snapshot, metrics file or inconsistent terminal manifest.
            if (!errors.empty() && (errors.size() != 1 || errors.front().code != "record.incomplete")) return false;
        } else {
            require_p2(info.status == "failed" || info.status == "cancelled", "Unknown P2 terminal status");
            // publish_record marks unsuccessful runs non-simulated, even if a
            // Buck worker committed some cycles. A start failure has no worker info.
            require_p2(!info.simulated && (buck || info.workload == "stimulus" || info.workload == "pi-samples") &&
                       info.engine_version == (buck ? "buck-g1/1" : "sample-worker/1") &&
                       manifest.at("platform") == "windows" && manifest.at("executor") == "worker" &&
                       manifest.at("authorization") == "builtin-only" &&
                       (!seen || (manifest.at("worker").at("workload") == info.workload &&
                                  (!buck || manifest.at("worker").at("mode") == work.at("mode")))),
                       "P2 workload or simulation identity mismatch");
        }
        if (info.status != "completed" || !errors.empty()) {
            frames = platform::Recorder::read_verified(out.run_dir);
            require_p2(frames.size() <= published, "P2 verified data exceeds published prefix");
        }
        out.dataset = decode_p2(frames, info, snapshot.model);
        out.waves_dir = out.run_dir / "waves";
        out.events_path = out.run_dir / "events.jsonl";
        out.metrics_path = out.run_dir / "metrics.json";
        out.has_waveforms = !frames.empty();
        out.verified_prefix_d = out.verified_wave_seq = out.verified_event_seq = out.indexed_seq = frames.size();
        out.wave_gap_detected = frames.size() < published;
        // Count only indexes already covered by Recorder; do not assume a fixed
        // block size (explicit flushes may publish a shorter block).
        for (std::uint64_t last = 0; last < frames.size();) {
            platform::Diagnostics index_errors;
            const auto file = std::to_string(out.verified_block_count + 1) + ".index.json";
            const auto index = platform::read_json(*out.waves_dir / file, index_errors);
            std::uint64_t next{};
            require_p2(index_errors.empty() && index.at("first") == last + 1 &&
                       parse_u64(index.at("last"), next) && next > last && next <= frames.size(),
                       "P2 index changed during read");
            last = next;
            ++out.verified_block_count;
        }
        if (out.wave_gap_detected) out.first_gap_block_seq = out.verified_block_count + 1;
        out.is_complete = info.status == "completed" && errors.empty() && !out.diagnostics_truncated_tail &&
                          !has_error_or_fatal(out.diagnostics) && out.has_waveforms && out.s_known &&
                          frames.size() == published && published == final_seq;
        if (buck && out.is_complete) {
            // verify_record bound this value to metrics.json and the final verified frame.
            auto& metrics = out.recorded_metrics.emplace();
            metrics.statistical_window = default_statistical_window(out.dataset);
            auto& vout = metrics.signals["vout"];
            vout.rms = p2_number(frames.back().at("onlineVoutRms"));
            vout.rms_only = true;
        }
        if (!buck) push_diag(out.diagnostics, "info", "run.not_simulated",
                             info.workload + ": sampled data, not a circuit simulation");
        out.ok = true;
        return true;
    } catch (const std::exception& e) {
        push_diag(out.diagnostics, "error", "run.p2_invalid", e.what());
        return false;
    }
}

} // namespace

std::uint32_t compute_crc32(const void* data, std::size_t size) noexcept {
    const auto* bytes = static_cast<const std::uint8_t*>(data);
    std::uint32_t crc = 0xFFFFFFFFu;
    for (std::size_t i = 0; i < size; ++i) {
        crc = kCrc32Table[(crc ^ bytes[i]) & 0xFFu] ^ (crc >> 8);
    }
    return crc ^ 0xFFFFFFFFu;
}

bool parse_metrics_json(std::string_view json_text,
                        RecordedMetrics& out,
                        std::vector<RunDiagnosticEntry>& diagnostics) {
    out = RecordedMetrics{};
    nlohmann::json doc;
    std::string parse_err;
    if (!parse_json_strict(json_text, doc, parse_err)) {
        push_diag(diagnostics, "error", "run.metrics_invalid",
                  "Failed to parse metrics.json: " + parse_err);
        return false;
    }
    if (!doc.is_object()) {
        push_diag(diagnostics, "error", "run.metrics_invalid",
                  "metrics.json top-level must be a JSON object");
        return false;
    }

    if (!doc.contains("schemaVersion") || !is_nonblank(doc.at("schemaVersion")) ||
        doc.at("schemaVersion").get_ref<const std::string&>() != "1.0") {
        push_diag(diagnostics, "error", "run.metrics_invalid",
                  "metrics.json requires schemaVersion == \"1.0\"", "/schemaVersion");
        return false;
    }
    out.schema_version = "1.0";

    if (doc.contains("statisticalWindow")) {
        StatisticalWindow sw;
        if (!parse_statistical_window_json(doc.at("statisticalWindow"), sw,
                                           "/statisticalWindow", diagnostics)) {
            return false;
        }
        out.statistical_window = std::move(sw);
    }

    if (doc.contains("signals")) {
        if (!doc.at("signals").is_object()) {
            push_diag(diagnostics, "error", "run.metrics_invalid",
                      "metrics.json 'signals' must be an object", "/signals");
            return false;
        }
        for (const auto& [sig_id, val] : doc.at("signals").items()) {
            if (!val.is_object()) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "metrics.json signal entry must be an object", "/signals/" + sig_id);
                return false;
            }
            SignalMetrics m;
            std::uint64_t cnt = 0;
            if (val.contains("sampleCount")) {
                if (!parse_u64(val.at("sampleCount"), cnt)) {
                    push_diag(diagnostics, "error", "run.metrics_invalid",
                              "Invalid sampleCount in metrics.json", "/signals/" + sig_id);
                    return false;
                }
                m.sample_count = static_cast<std::size_t>(cnt);
            }
            if (!val.contains("mean") || !parse_finite_double(val.at("mean"), m.mean) ||
                !val.contains("rms") || !parse_finite_double(val.at("rms"), m.rms) ||
                !val.contains("min") || !parse_finite_double(val.at("min"), m.min) ||
                !val.contains("max") || !parse_finite_double(val.at("max"), m.max)) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "Missing or non-finite mean/rms/min/max in metrics.json",
                          "/signals/" + sig_id);
                return false;
            }
            out.signals.emplace(sig_id, m);
        }
    }

    if (doc.contains("thd")) {
        if (!doc.at("thd").is_object()) {
            push_diag(diagnostics, "error", "run.metrics_invalid",
                      "metrics.json 'thd' must be an object", "/thd");
            return false;
        }
        for (const auto& [sig_id, val] : doc.at("thd").items()) {
            if (!val.is_object()) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "metrics.json thd entry must be an object", "/thd/" + sig_id);
                return false;
            }
            ThdResult t;
            std::uint64_t cycles = 0;
            std::uint64_t res_count = 0;
            if (!val.contains("fundamentalHz") ||
                !parse_finite_double(val.at("fundamentalHz"), t.fundamental_hz) ||
                !val.contains("cycleCount") || !parse_u64(val.at("cycleCount"), cycles) ||
                !val.contains("minHarmonic") || !parse_u32(val.at("minHarmonic"), t.min_harmonic) ||
                !val.contains("maxHarmonic") || !parse_u32(val.at("maxHarmonic"), t.max_harmonic) ||
                !val.contains("resampleRateHz") ||
                !parse_finite_double(val.at("resampleRateHz"), t.resample_rate_hz) ||
                !val.contains("fundamentalRms") ||
                !parse_finite_double(val.at("fundamentalRms"), t.fundamental_rms) ||
                !val.contains("thdRatio") ||
                !parse_finite_double(val.at("thdRatio"), t.thd_ratio)) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "Missing or invalid required fields in thd entry", "/thd/" + sig_id);
                return false;
            }
            t.cycle_count = static_cast<std::size_t>(cycles);
            if (val.contains("steadyStartTime") &&
                !parse_finite_double(val.at("steadyStartTime"), t.steady_start_time)) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "Invalid steadyStartTime in thd entry", "/thd/" + sig_id);
                return false;
            }
            t.window_start = t.steady_start_time;
            t.window_end = t.steady_start_time + static_cast<double>(t.cycle_count) / t.fundamental_hz;
            if (val.contains("windowStart") &&
                !parse_finite_double(val.at("windowStart"), t.window_start)) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "Invalid windowStart in thd entry", "/thd/" + sig_id + "/windowStart");
                return false;
            }
            if (val.contains("windowEnd") &&
                !parse_finite_double(val.at("windowEnd"), t.window_end)) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "Invalid windowEnd in thd entry", "/thd/" + sig_id + "/windowEnd");
                return false;
            }
            if (val.contains("resampleCount")) {
                if (!parse_u64(val.at("resampleCount"), res_count)) {
                    push_diag(diagnostics, "error", "run.metrics_invalid",
                              "Invalid resampleCount in thd entry",
                              "/thd/" + sig_id + "/resampleCount");
                    return false;
                }
                t.resample_count = static_cast<std::size_t>(res_count);
            }
            if (val.contains("antialiasStrategy")) {
                if (!val.at("antialiasStrategy").is_string()) {
                    push_diag(diagnostics, "error", "run.metrics_invalid",
                              "Invalid antialiasStrategy in thd entry",
                              "/thd/" + sig_id + "/antialiasStrategy");
                    return false;
                }
                t.antialias_strategy = val.at("antialiasStrategy").get<std::string>();
            } else {
                t.antialias_strategy = "cell_average_boxcar";
            }
            if (val.contains("dcOffset") &&
                !parse_finite_double(val.at("dcOffset"), t.dc_offset)) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "Invalid dcOffset in thd entry", "/thd/" + sig_id + "/dcOffset");
                return false;
            }
            if (val.contains("fundamentalAmplitude")) {
                if (!parse_finite_double(val.at("fundamentalAmplitude"), t.fundamental_amplitude)) {
                    push_diag(diagnostics, "error", "run.metrics_invalid",
                              "Invalid fundamentalAmplitude in thd entry",
                              "/thd/" + sig_id + "/fundamentalAmplitude");
                    return false;
                }
            } else {
                t.fundamental_amplitude = t.fundamental_rms * std::sqrt(2.0);
            }
            if (val.contains("thdPercent")) {
                if (!parse_finite_double(val.at("thdPercent"), t.thd_percent)) {
                    push_diag(diagnostics, "error", "run.metrics_invalid",
                              "Invalid thdPercent in thd entry", "/thd/" + sig_id + "/thdPercent");
                    return false;
                }
            } else {
                t.thd_percent = t.thd_ratio * 100.0;
            }
            if (val.contains("harmonicRms")) {
                if (!val.at("harmonicRms").is_object()) {
                    push_diag(diagnostics, "error", "run.metrics_invalid",
                              "thd.harmonicRms must be an object", "/thd/" + sig_id + "/harmonicRms");
                    return false;
                }
                for (const auto& [h_str, h_val] : val.at("harmonicRms").items()) {
                    std::uint32_t h_idx = 0;
                    const auto [ptr, ec] = std::from_chars(h_str.data(), h_str.data() + h_str.size(), h_idx);
                    double h_rms = 0.0;
                    if (ec != std::errc{} || ptr != h_str.data() + h_str.size() ||
                        !parse_finite_double(h_val, h_rms)) {
                        push_diag(diagnostics, "error", "run.metrics_invalid",
                                  "Invalid harmonicRms entry", "/thd/" + sig_id + "/harmonicRms");
                        return false;
                    }
                    t.harmonic_rms.emplace(h_idx, h_rms);
                }
            }
            out.thd.emplace(sig_id, std::move(t));
        }
    }

    if (doc.contains("energy")) {
        const auto& e = doc.at("energy");
        if (!e.is_object()) {
            push_diag(diagnostics, "error", "run.metrics_invalid",
                      "metrics.json 'energy' must be an object", "/energy");
            return false;
        }
        RecordedEnergyMetrics em;
        if (e.contains("config")) {
            const auto& cfg_j = e.at("config");
            if (!cfg_j.is_object()) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "energy.config must be an object", "/energy/config");
                return false;
            }
            EnergyConfig cfg;
            if (!cfg_j.contains("window")) {
                push_diag(diagnostics, "error", "run.metrics_invalid",
                          "energy.config missing required 'window'", "/energy/config/window");
                return false;
            }
            if (!parse_statistical_window_json(cfg_j.at("window"), cfg.window,
                                               "/energy/config/window", diagnostics)) {
                return false;
            }
            if (cfg_j.contains("inputs") &&
                !parse_power_channel_list(cfg_j.at("inputs"), cfg.inputs,
                                          "/energy/config/inputs", diagnostics)) {
                return false;
            }
            if (cfg_j.contains("outputs") &&
                !parse_power_channel_list(cfg_j.at("outputs"), cfg.outputs,
                                          "/energy/config/outputs", diagnostics)) {
                return false;
            }
            if (cfg_j.contains("losses") &&
                !parse_power_channel_list(cfg_j.at("losses"), cfg.losses,
                                          "/energy/config/losses", diagnostics)) {
                return false;
            }
            if (cfg_j.contains("storage")) {
                if (!cfg_j.at("storage").is_array()) {
                    push_diag(diagnostics, "error", "run.metrics_invalid",
                              "energy.config.storage must be an array", "/energy/config/storage");
                    return false;
                }
                for (std::size_t i = 0; i < cfg_j.at("storage").size(); ++i) {
                    const auto& st_j = cfg_j.at("storage")[i];
                    if (!st_j.is_object()) {
                        push_diag(diagnostics, "error", "run.metrics_invalid",
                                  "Storage element must be an object",
                                  "/energy/config/storage/" + std::to_string(i));
                        return false;
                    }
                    StorageElementSpec st;
                    if (st_j.contains("id") && st_j.at("id").is_string()) {
                        st.id = st_j.at("id").get<std::string>();
                    }
                    if (!st_j.contains("kind") || !is_nonblank(st_j.at("kind")) ||
                        !st_j.contains("signalId") || !is_nonblank(st_j.at("signalId")) ||
                        !st_j.contains("value") || !parse_finite_double(st_j.at("value"), st.value)) {
                        push_diag(diagnostics, "error", "run.metrics_invalid",
                                  "Invalid storage element fields",
                                  "/energy/config/storage/" + std::to_string(i));
                        return false;
                    }
                    st.kind = st_j.at("kind").get<std::string>();
                    st.signal_id = st_j.at("signalId").get<std::string>();
                    cfg.storage.push_back(std::move(st));
                }
            }
            em.config = std::move(cfg);
        }

        auto& b = em.breakdown;
        if (!e.contains("windowStart") || !parse_finite_double(e.at("windowStart"), b.window_start) ||
            !e.contains("windowEnd") || !parse_finite_double(e.at("windowEnd"), b.window_end) ||
            !e.contains("inputEnergyJ") || !parse_finite_double(e.at("inputEnergyJ"), b.input_energy_j) ||
            !e.contains("outputEnergyJ") || !parse_finite_double(e.at("outputEnergyJ"), b.output_energy_j) ||
            !e.contains("explicitLossEnergyJ") ||
            !parse_finite_double(e.at("explicitLossEnergyJ"), b.explicit_loss_energy_j) ||
            !e.contains("storedEnergyStartJ") ||
            !parse_finite_double(e.at("storedEnergyStartJ"), b.stored_energy_start_j) ||
            !e.contains("storedEnergyEndJ") ||
            !parse_finite_double(e.at("storedEnergyEndJ"), b.stored_energy_end_j) ||
            !e.contains("deltaStoredEnergyJ") ||
            !parse_finite_double(e.at("deltaStoredEnergyJ"), b.delta_stored_energy_j) ||
            !e.contains("balanceResidualJ") ||
            !parse_finite_double(e.at("balanceResidualJ"), b.balance_residual_j) ||
            !e.contains("efficiency") || !parse_finite_double(e.at("efficiency"), b.efficiency)) {
            push_diag(diagnostics, "error", "run.metrics_invalid",
                      "Missing or non-finite required fields in energy breakdown", "/energy");
            return false;
        }
        out.energy = std::move(em);
    }

    return true;
}

bool load_metrics_json(const fs::path& path,
                       RecordedMetrics& out,
                       std::vector<RunDiagnosticEntry>& diagnostics) {
    std::string text;
    std::string err;
    if (!read_file_text(path, text, err)) {
        push_diag(diagnostics, "error", "run.metrics_invalid", err, "", path_to_utf8(path));
        return false;
    }
    return parse_metrics_json(text, out, diagnostics);
}

bool load_run_directory(const fs::path& run_dir, RunDirectoryResult& out) {
    out = RunDirectoryResult{};
    out.run_dir = run_dir;

    std::error_code ec;
    if (!fs::is_directory(run_dir, ec)) {
        push_diag(out.diagnostics, "error", "run.dir_not_found",
                  "Run directory does not exist: " + path_to_utf8(run_dir),
                  "", path_to_utf8(run_dir));
        return false;
    }

    // 1. Parse and validate manifest.json (required)
    const fs::path manifest_path = run_dir / "manifest.json";
    ddea::platform::Diagnostics p_diags;
    const auto manifest = ddea::platform::read_json(manifest_path, p_diags);
    if (!p_diags.empty()) {
        for (const auto& d : p_diags) {
            push_diag(out.diagnostics, "error", "run.manifest_invalid",
                      d.message, d.pointer, path_to_utf8(manifest_path));
        }
        return false;
    }
    if (!manifest.is_object()) {
        push_diag(out.diagnostics, "error", "run.manifest_invalid",
                  "manifest.json must be a JSON object", "", path_to_utf8(manifest_path));
        return false;
    }

    if (!manifest.contains("format") || !is_nonblank(manifest.at("format"))) {
        push_diag(out.diagnostics, "error", "run.format_unsupported",
                  "Missing or invalid 'format' in manifest.json", "/format", path_to_utf8(manifest_path));
        return false;
    }
    out.manifest.format = manifest.at("format").get<std::string>();
    const bool p2 = out.manifest.format == "ddea.p2/1";
    if (!p2 && out.manifest.format != "ddea.p1.test/1" && out.manifest.format != "ddea.run/1") {
        push_diag(out.diagnostics, "error", "run.format_unsupported",
                  "Unsupported run manifest format '" + out.manifest.format + "'",
                  "/format", path_to_utf8(manifest_path));
        return false;
    }

    if (!manifest.contains("runId") || !is_nonblank(manifest.at("runId"))) {
        push_diag(out.diagnostics, "error", "run.manifest_invalid",
                  "Missing or empty 'runId' in manifest.json", "/runId", path_to_utf8(manifest_path));
        return false;
    }
    out.manifest.run_id = manifest.at("runId").get<std::string>();

    if (!manifest.contains("simulated") || !manifest.at("simulated").is_boolean()) {
        push_diag(out.diagnostics, "error", "run.manifest_invalid",
                  "Missing or non-boolean 'simulated' in manifest.json",
                  "/simulated", path_to_utf8(manifest_path));
        return false;
    }
    out.manifest.simulated = manifest.at("simulated").get<bool>();
    out.simulated = out.manifest.simulated;
    if (out.manifest.format == "ddea.p1.test/1" && out.simulated) {
        push_diag(out.diagnostics, "error", "run.manifest_invalid",
                  "P1 run manifest must have simulated == false",
                  "/simulated", path_to_utf8(manifest_path));
        return false;
    }

    if (manifest.contains("engineVersion") && manifest.at("engineVersion").is_string()) {
        out.manifest.engine_version = manifest.at("engineVersion").get<std::string>();
    }
    if (manifest.contains("toolchain") && manifest.at("toolchain").is_string()) {
        out.manifest.toolchain = manifest.at("toolchain").get<std::string>();
    }
    if (manifest.contains("projectRoot") && manifest.at("projectRoot").is_string()) {
        out.manifest.project_root = manifest.at("projectRoot").get<std::string>();
    }
    if (manifest.contains("terminationReason") && manifest.at("terminationReason").is_string()) {
        out.manifest.termination_reason = manifest.at("terminationReason").get<std::string>();
    }

    if (!manifest.contains("digest") || !manifest.at("digest").is_string()) {
        push_diag(out.diagnostics, "error", "run.manifest_invalid",
                  "Missing 'digest' in manifest.json", "/digest", path_to_utf8(manifest_path));
    } else {
        out.manifest.digest = normalize_hex64(manifest.at("digest").get_ref<const std::string&>());
        if (out.manifest.digest.empty()) {
            push_diag(out.diagnostics, "error", "run.manifest_invalid",
                      "Expected 64-char hex SHA-256 'digest' in manifest.json",
                      "/digest", path_to_utf8(manifest_path));
        }
    }

    bool status_valid = false;
    if (manifest.contains("status") && manifest.at("status").is_string()) {
        out.manifest.status = manifest.at("status").get<std::string>();
        status_valid = (out.manifest.status == "running" || out.manifest.status == "paused" ||
                        out.manifest.status == "completed" || out.manifest.status == "failed" ||
                        out.manifest.status == "cancelled");
    }
    if (!status_valid) {
        push_diag(out.diagnostics, "error", "run.status_invalid",
                  "Missing or invalid run status '" + out.manifest.status + "'",
                  "/status", path_to_utf8(manifest_path));
    } else if (out.manifest.format == "ddea.run/1" && out.manifest.status == "running") {
        out.inferred_crash = true;
        push_diag(out.diagnostics, "warning", "run.inferred_crash",
                  "Offline run manifest still has status 'running'; treating as crashed/incomplete",
                  "/status", path_to_utf8(manifest_path));
    }

    if (!p2 && manifest.contains("lastCommitSeq") && !manifest.at("lastCommitSeq").is_null()) {
        std::uint64_t s_val = 0;
        if (parse_u64(manifest.at("lastCommitSeq"), s_val)) {
            out.manifest.last_commit_seq = s_val;
            out.last_commit_s = s_val;
            out.s_known = true;
        } else {
            push_diag(out.diagnostics, "error", "run.manifest_invalid",
                      "Invalid 'lastCommitSeq' in manifest.json",
                      "/lastCommitSeq", path_to_utf8(manifest_path));
        }
    }
    if (!p2 && manifest.contains("publishedPrefixSeq") && !manifest.at("publishedPrefixSeq").is_null()) {
        std::uint64_t d_man = 0;
        if (parse_u64(manifest.at("publishedPrefixSeq"), d_man)) {
            out.manifest.published_prefix_seq = d_man;
        } else {
            push_diag(out.diagnostics, "error", "run.manifest_invalid",
                      "Invalid 'publishedPrefixSeq' in manifest.json",
                      "/publishedPrefixSeq", path_to_utf8(manifest_path));
        }
    }

    // 2. Verify snapshot/input.json (read-only)
    const fs::path snapshot_path = run_dir / "snapshot" / "input.json";
    platform::Snapshot snap;
    {
        ddea::platform::Diagnostics snap_diags;
        const auto stored = ddea::platform::read_json(snapshot_path, snap_diags);
        if (!snap_diags.empty()) {
            for (const auto& d : snap_diags) {
                push_diag(out.diagnostics, "error", "run.snapshot_invalid",
                          d.message, d.pointer, path_to_utf8(snapshot_path));
            }
        } else {
            bool digest_matches = false;
            if (!stored.contains("digest") || !stored.at("digest").is_string()) {
                push_diag(out.diagnostics, "error", "run.snapshot_invalid",
                          "Missing 'digest' in snapshot/input.json",
                          "/digest", path_to_utf8(snapshot_path));
            } else {
                const std::string snap_digest =
                    normalize_hex64(stored.at("digest").get_ref<const std::string&>());
                if (snap_digest.empty() || snap_digest != out.manifest.digest) {
                    push_diag(out.diagnostics, "error", "run.snapshot_digest_mismatch",
                              "Snapshot digest does not match manifest digest",
                              "/digest", path_to_utf8(snapshot_path));
                } else {
                    digest_matches = true;
                }
            }

            if (stored.contains("model")) {
                out.snapshot_model = stored.at("model");
            }

            fs::path project_root;
            bool local_root_exists = false;
            if (!out.manifest.project_root.empty()) {
                project_root = utf8_to_path(out.manifest.project_root);
                std::error_code root_ec;
                // A portable P2 record may refer to a different machine. Never
                // resolve UNC/device roots from an untrusted manifest.
                bool local = project_root.is_absolute();
#ifdef _WIN32
                const auto drive = project_root.root_name().native();
                local = local && drive.size() == 2 && drive[1] == L':';
#endif
                local_root_exists = (!p2 || local) && fs::is_directory(project_root, root_ec);
            }

            ddea::platform::Diagnostics verify_diags;
            snap = ddea::platform::verify_snapshot(
                stored, local_root_exists ? project_root : fs::path{}, verify_diags);
            if (snap.digest.empty()) {
                for (const auto& d : verify_diags) {
                    push_diag(out.diagnostics, "error", "run.snapshot_invalid",
                              d.message, d.pointer, path_to_utf8(snapshot_path));
                }
            } else {
                if (local_root_exists) {
                    for (const auto& d : verify_diags) {
                        std::string mapped_code = "run.resource_warning";
                        if (d.code == "resource.missing") mapped_code = "run.resource_missing";
                        else if (d.code == "resource.changed") mapped_code = "run.resource_changed";
                        push_diag(out.diagnostics, "warning", std::move(mapped_code),
                                  d.message, d.pointer, path_to_utf8(snapshot_path));
                    }
                }
                out.snapshot_valid = digest_matches;
            }
        }
    }

    // 3. Parse diagnostics.jsonl if present (gracefully handling truncated tail)
    const fs::path diag_path = run_dir / "diagnostics.jsonl";
    if (fs::is_regular_file(diag_path, ec)) {
        out.diagnostics_path = diag_path;
        std::string diag_text;
        std::string read_err;
        if (!read_file_text(diag_path, diag_text, read_err)) {
            push_diag(out.diagnostics, "error", "run.diagnostics_corrupt",
                      read_err, "", path_to_utf8(diag_path));
        } else {
            std::vector<std::string_view> non_empty_lines;
            std::size_t pos = 0;
            while (pos < diag_text.size()) {
                const auto nl = diag_text.find('\n', pos);
                std::string_view line = (nl == std::string_view::npos)
                                            ? std::string_view(diag_text).substr(pos)
                                            : std::string_view(diag_text).substr(pos, nl - pos);
                if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
                if (line.find_first_not_of(" \t") != std::string_view::npos) {
                    non_empty_lines.push_back(line);
                }
                if (nl == std::string_view::npos) break;
                pos = nl + 1;
            }

            for (std::size_t idx = 0; idx < non_empty_lines.size(); ++idx) {
                const bool is_last = (idx + 1 == non_empty_lines.size());
                nlohmann::json obj;
                std::string err;
                if (!parse_json_strict(non_empty_lines[idx], obj, err) || !obj.is_object()) {
                    if (is_last) {
                        out.diagnostics_truncated_tail = true;
                        push_diag(out.diagnostics, "warning", "run.diagnostics_truncated_tail",
                                  "Truncated final line in diagnostics.jsonl",
                                  "", path_to_utf8(diag_path));
                    } else {
                        push_diag(out.diagnostics, "error", "run.diagnostics_corrupt",
                                  "Corrupt line in diagnostics.jsonl: " + err,
                                  "", path_to_utf8(diag_path));
                    }
                    break;
                }
                RunDiagnosticEntry entry;
                if (obj.contains("severity") && obj.at("severity").is_string()) {
                    entry.severity = obj.at("severity").get<std::string>();
                }
                if (entry.severity != "info" && entry.severity != "warning" &&
                    entry.severity != "error" && entry.severity != "fatal") {
                    entry.severity = "info";
                }
                if (obj.contains("code") && obj.at("code").is_string()) {
                    entry.code = obj.at("code").get<std::string>();
                }
                if (obj.contains("instancePath") && obj.at("instancePath").is_string()) {
                    entry.instance_path = obj.at("instancePath").get<std::string>();
                }
                if (obj.contains("pointer") && obj.at("pointer").is_string()) {
                    entry.pointer = obj.at("pointer").get<std::string>();
                }
                if (obj.contains("sourceLocation") && obj.at("sourceLocation").is_string()) {
                    entry.source_location = obj.at("sourceLocation").get<std::string>();
                }
                if (obj.contains("time") && !obj.at("time").is_null()) {
                    double tv = 0.0;
                    if (parse_finite_double(obj.at("time"), tv)) entry.time = tv;
                }
                if (obj.contains("residual") && !obj.at("residual").is_null()) {
                    double rv = 0.0;
                    if (parse_finite_double(obj.at("residual"), rv)) entry.residual = rv;
                }
                if (obj.contains("components") && !obj.at("components").is_null()) {
                    entry.components = obj.at("components");
                }
                if (obj.contains("suggestion") && obj.at("suggestion").is_string()) {
                    entry.suggestion = obj.at("suggestion").get<std::string>();
                }
                if (obj.contains("message") && obj.at("message").is_string()) {
                    entry.message = obj.at("message").get<std::string>();
                }
                out.diagnostics.push_back(std::move(entry));
            }
        }
    }

    // P2 sampled workloads contain real recorded data even when simulated=false.
    if (p2) return load_p2(manifest, snap, out);

    // 4. P1 compatibility branch
    if (out.manifest.format == "ddea.p1.test/1" || !out.simulated) {
        out.has_waveforms = false;
        out.s_known = false;
        out.last_commit_s = std::nullopt;
        out.verified_prefix_d = 0;
        out.is_complete = (out.manifest.status == "completed" &&
                           out.snapshot_valid &&
                           !has_error_or_fatal(out.diagnostics));
        out.ok = true;
        return true;
    }

    // 5. Formal simulated run (ddea.run/1)
    out.has_waveforms = true;
    out.dataset.schema_version = "1.0";
    out.dataset.fixture_id = out.manifest.run_id;

    const fs::path waves_dir = run_dir / "waves";
    if (fs::is_directory(waves_dir, ec)) {
        out.waves_dir = waves_dir;
    }

    // 5a. waves/dictionary.json
    const fs::path dict_path = waves_dir / "dictionary.json";
    {
        ddea::platform::Diagnostics dict_diags;
        const auto dict = ddea::platform::read_json(dict_path, dict_diags);
        if (!dict_diags.empty() || !dict.is_object()) {
            out.dictionary_invalid = true;
            push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                      dict_diags.empty() ? "waves/dictionary.json must be a JSON object"
                                         : dict_diags.front().message,
                      "", path_to_utf8(dict_path));
        } else {
            bool dict_ok = true;
            if (!dict.contains("schemaVersion") || !is_nonblank(dict.at("schemaVersion")) ||
                dict.at("schemaVersion").get_ref<const std::string&>() != "1.0") {
                dict_ok = false;
                push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                          "dictionary.json requires schemaVersion == \"1.0\"",
                          "/schemaVersion", path_to_utf8(dict_path));
            }
            if (!dict.contains("timescale") || !dict.at("timescale").is_object()) {
                dict_ok = false;
                push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                          "dictionary.json missing 'timescale' object",
                          "/timescale", path_to_utf8(dict_path));
            } else {
                const auto& ts = dict.at("timescale");
                if (!ts.contains("timeUnit") || !is_nonblank(ts.at("timeUnit")) ||
                    ts.at("timeUnit").get_ref<const std::string&>() != "s") {
                    dict_ok = false;
                    push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                              "dictionary.json timescale.timeUnit must be \"s\"",
                              "/timescale/timeUnit", path_to_utf8(dict_path));
                } else {
                    out.dataset.timescale.time_unit = "s";
                }
                double tick_s = 0.0;
                if (!ts.contains("tickSeconds") || !parse_finite_double(ts.at("tickSeconds"), tick_s) ||
                    tick_s <= 0.0) {
                    dict_ok = false;
                    push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                              "dictionary.json timescale.tickSeconds must be finite > 0",
                              "/timescale/tickSeconds", path_to_utf8(dict_path));
                } else {
                    out.dataset.timescale.tick_seconds = tick_s;
                }
                if (ts.contains("epochSeconds")) {
                    double ep = 0.0;
                    if (!parse_finite_double(ts.at("epochSeconds"), ep)) {
                        dict_ok = false;
                        push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                  "dictionary.json timescale.epochSeconds must be finite",
                                  "/timescale/epochSeconds", path_to_utf8(dict_path));
                    } else {
                        out.dataset.timescale.epoch_seconds = ep;
                    }
                }
            }
            if (!dict.contains("signals") || !dict.at("signals").is_array()) {
                dict_ok = false;
                push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                          "dictionary.json missing 'signals' array",
                          "/signals", path_to_utf8(dict_path));
            } else {
                std::unordered_set<std::string> seen_ids;
                const auto& sigs = dict.at("signals");
                for (std::size_t i = 0; i < sigs.size(); ++i) {
                    const std::string ptr = "/signals/" + std::to_string(i);
                    const auto& s = sigs[i];
                    if (!s.is_object()) {
                        dict_ok = false;
                        push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                  "Signal descriptor must be an object", ptr, path_to_utf8(dict_path));
                        continue;
                    }
                    SignalSeries series;
                    if (!s.contains("id") || !is_nonblank(s.at("id"))) {
                        dict_ok = false;
                        push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                  "Signal missing 'id'", ptr + "/id", path_to_utf8(dict_path));
                    } else {
                        series.descriptor.id = s.at("id").get<std::string>();
                        if (!seen_ids.insert(series.descriptor.id).second) {
                            dict_ok = false;
                            push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                      "Duplicate signal id '" + series.descriptor.id + "'",
                                      ptr + "/id", path_to_utf8(dict_path));
                        }
                    }
                    if (!s.contains("name") || !is_nonblank(s.at("name"))) {
                        dict_ok = false;
                        push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                  "Signal missing 'name'", ptr + "/name", path_to_utf8(dict_path));
                    } else {
                        series.descriptor.name = s.at("name").get<std::string>();
                    }
                    bool q_ok = false;
                    if (!s.contains("quantity") || !is_nonblank(s.at("quantity")) ||
                        !parse_signal_quantity(s.at("quantity").get_ref<const std::string&>(),
                                               series.descriptor.quantity)) {
                        dict_ok = false;
                        push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                  "Invalid signal quantity", ptr + "/quantity", path_to_utf8(dict_path));
                    } else {
                        q_ok = true;
                    }
                    if (!s.contains("unit") || !is_nonblank(s.at("unit"))) {
                        dict_ok = false;
                        push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                  "Signal missing 'unit'", ptr + "/unit", path_to_utf8(dict_path));
                    } else {
                        const std::string canonical =
                            normalize_si_unit(s.at("unit").get_ref<const std::string&>());
                        if (!is_canonical_si_unit(canonical) ||
                            (q_ok && !is_quantity_unit_compatible(series.descriptor.quantity, canonical))) {
                            dict_ok = false;
                            push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                      "Invalid or incompatible signal unit '" + canonical + "'",
                                      ptr + "/unit", path_to_utf8(dict_path));
                        } else {
                            series.descriptor.unit = canonical;
                        }
                    }
                    if (s.contains("kind")) {
                        if (!is_nonblank(s.at("kind")) ||
                            !is_valid_signal_kind(s.at("kind").get_ref<const std::string&>())) {
                            dict_ok = false;
                            push_diag(out.diagnostics, "error", "run.dictionary_invalid",
                                      "Invalid signal kind", ptr + "/kind", path_to_utf8(dict_path));
                        } else {
                            series.descriptor.kind = s.at("kind").get<std::string>();
                        }
                    }
                    out.dataset.signals.push_back(std::move(series));
                }
            }
            if (!dict_ok) {
                out.dictionary_invalid = true;
                out.dataset.signals.clear();
            }
        }
    }

    // 5b. waves/index.json (optional but validated strictly when present)
    bool has_valid_index = false;
    std::uint64_t index_published_seq = 0;
    std::unordered_map<std::uint64_t, IndexBlockEntry> index_blocks;
    const fs::path index_path = waves_dir / "index.json";
    if (fs::is_regular_file(index_path, ec)) {
        ddea::platform::Diagnostics idx_diags;
        const auto idx_doc = ddea::platform::read_json(index_path, idx_diags);
        if (!idx_diags.empty() || !idx_doc.is_object()) {
            out.index_invalid = true;
            push_diag(out.diagnostics, "error", "run.index_invalid",
                      idx_diags.empty() ? "waves/index.json must be a JSON object"
                                        : idx_diags.front().message,
                      "", path_to_utf8(index_path));
        } else {
            bool idx_ok = true;
            if (!idx_doc.contains("schemaVersion") || !is_nonblank(idx_doc.at("schemaVersion")) ||
                idx_doc.at("schemaVersion").get_ref<const std::string&>() != "1.0") {
                idx_ok = false;
                push_diag(out.diagnostics, "error", "run.index_invalid",
                          "index.json requires schemaVersion == \"1.0\"",
                          "/schemaVersion", path_to_utf8(index_path));
            }
            if (!idx_doc.contains("publishedSeq") ||
                !parse_u64(idx_doc.at("publishedSeq"), index_published_seq)) {
                idx_ok = false;
                push_diag(out.diagnostics, "error", "run.index_invalid",
                          "index.json missing or invalid 'publishedSeq'",
                          "/publishedSeq", path_to_utf8(index_path));
            }
            if (idx_doc.contains("blocks")) {
                if (!idx_doc.at("blocks").is_array()) {
                    idx_ok = false;
                    push_diag(out.diagnostics, "error", "run.index_invalid",
                              "index.json 'blocks' must be an array",
                              "/blocks", path_to_utf8(index_path));
                } else {
                    for (std::size_t i = 0; i < idx_doc.at("blocks").size(); ++i) {
                        const auto& b = idx_doc.at("blocks")[i];
                        const std::string ptr = "/blocks/" + std::to_string(i);
                        if (!b.is_object()) {
                            idx_ok = false;
                            push_diag(out.diagnostics, "error", "run.index_invalid",
                                      "index.json block entry must be an object",
                                      ptr, path_to_utf8(index_path));
                            continue;
                        }
                        IndexBlockEntry entry;
                        if (!b.contains("blockSeq") || !parse_u64(b.at("blockSeq"), entry.block_seq) ||
                            entry.block_seq == 0 ||
                            !b.contains("file") || !is_nonblank(b.at("file")) ||
                            !b.contains("commitSeqStart") ||
                            !parse_u64(b.at("commitSeqStart"), entry.commit_seq_start) ||
                            !b.contains("commitSeqEnd") ||
                            !parse_u64(b.at("commitSeqEnd"), entry.commit_seq_end) ||
                            entry.commit_seq_end < entry.commit_seq_start) {
                            idx_ok = false;
                            push_diag(out.diagnostics, "error", "run.index_invalid",
                                      "Invalid block descriptor in waves/index.json",
                                      ptr, path_to_utf8(index_path));
                            continue;
                        }
                        entry.file = b.at("file").get<std::string>();
                        if (b.contains("sampleCount")) {
                            std::uint32_t sc = 0;
                            if (!parse_u32(b.at("sampleCount"), sc)) {
                                idx_ok = false;
                                push_diag(out.diagnostics, "error", "run.index_invalid",
                                          "Invalid sampleCount in waves/index.json",
                                          ptr + "/sampleCount", path_to_utf8(index_path));
                            } else {
                                entry.sample_count = sc;
                            }
                        }
                        if (b.contains("crc32")) {
                            std::uint32_t crc = 0;
                            if (!parse_u32(b.at("crc32"), crc)) {
                                idx_ok = false;
                                push_diag(out.diagnostics, "error", "run.index_invalid",
                                          "Invalid crc32 in waves/index.json",
                                          ptr + "/crc32", path_to_utf8(index_path));
                            } else {
                                entry.crc32 = crc;
                            }
                        }
                        if (!index_blocks.emplace(entry.block_seq, std::move(entry)).second) {
                            idx_ok = false;
                            push_diag(out.diagnostics, "error", "run.index_invalid",
                                      "Duplicate blockSeq in waves/index.json",
                                      ptr + "/blockSeq", path_to_utf8(index_path));
                        }
                    }
                }
            }
            if (!idx_ok) {
                out.index_invalid = true;
            } else {
                has_valid_index = true;
            }
        }
    }

    // 5c. Scan and verify contiguous waves/block_XXXXXX.bin blocks
    std::vector<BlockSliceRecord> committed_block_slices;
    if (!out.dictionary_invalid && fs::is_directory(waves_dir, ec)) {
        std::map<std::uint64_t, fs::path> block_files;
        std::uint64_t max_present_block_seq = 0;
        for (const auto& dir_entry : fs::directory_iterator(waves_dir, ec)) {
            if (!dir_entry.is_regular_file(ec)) continue;
            const std::string fname = dir_entry.path().filename().string();
            std::uint64_t seq = 0;
            if (parse_block_seq_filename(fname, seq)) {
                block_files.emplace(seq, dir_entry.path());
                max_present_block_seq = std::max(max_present_block_seq, seq);
            }
        }

        const std::size_t signal_count = out.dataset.signals.size();
        struct SignalStreamState {
            bool has_prev = false;
            double prev_time = 0.0;
            SampleSide prev_side = SampleSide::Continuous;
            bool pending_left = false;
        };
        std::vector<SignalStreamState> stream_states(signal_count);

        std::uint64_t expected_block_seq = 1;
        std::uint64_t expected_commit_start = 1;

        while (true) {
            const auto it_file = block_files.find(expected_block_seq);
            if (it_file == block_files.end()) {
                const bool expected_more =
                    (max_present_block_seq >= expected_block_seq) ||
                    (has_valid_index && index_published_seq > out.verified_wave_seq) ||
                    (out.s_known && *out.last_commit_s > out.verified_wave_seq);
                if (expected_more) {
                    out.wave_gap_detected = true;
                    out.first_gap_block_seq = expected_block_seq;
                    push_diag(out.diagnostics, "error", "run.wave_gap",
                              "Missing wave block " + std::to_string(expected_block_seq) +
                                  " after commitSeq " + std::to_string(out.verified_wave_seq),
                              "", path_to_utf8(waves_dir));
                }
                break;
            }

            const fs::path& block_path = it_file->second;
            std::vector<std::uint8_t> bytes;
            std::string read_err;
            if (!read_file_bytes(block_path, bytes, read_err)) {
                out.wave_gap_detected = true;
                out.first_gap_block_seq = expected_block_seq;
                push_diag(out.diagnostics, "error", "run.wave_block_corrupt",
                          read_err, "", path_to_utf8(block_path));
                break;
            }

            if (bytes.size() < sizeof(WaveBlockHeader)) {
                out.wave_gap_detected = true;
                out.first_gap_block_seq = expected_block_seq;
                push_diag(out.diagnostics, "error", "run.wave_block_corrupt",
                          "Truncated wave block header in " + block_path.filename().string(),
                          "", path_to_utf8(block_path));
                break;
            }

            WaveBlockHeader hdr{};
            std::memcpy(hdr.magic, bytes.data() + 0, 8);
            hdr.version = read_le<std::uint32_t>(bytes.data() + 8);
            hdr.flags = read_le<std::uint32_t>(bytes.data() + 12);
            hdr.block_seq = read_le<std::uint64_t>(bytes.data() + 16);
            hdr.commit_seq_start = read_le<std::uint64_t>(bytes.data() + 24);
            hdr.commit_seq_end = read_le<std::uint64_t>(bytes.data() + 32);
            hdr.signal_count = read_le<std::uint32_t>(bytes.data() + 40);
            hdr.sample_count = read_le<std::uint32_t>(bytes.data() + 44);
            hdr.payload_crc32 = read_le<std::uint32_t>(bytes.data() + 48);
            hdr.reserved0 = read_le<std::uint32_t>(bytes.data() + 52);
            hdr.reserved1 = read_le<std::uint32_t>(bytes.data() + 56);
            hdr.header_crc32 = read_le<std::uint32_t>(bytes.data() + 60);

            const std::uint32_t actual_hdr_crc = compute_crc32(bytes.data(), 60);
            const std::size_t expected_payload_bytes =
                static_cast<std::size_t>(hdr.sample_count) * sizeof(WaveSampleRecord);
            const std::size_t expected_total_bytes = sizeof(WaveBlockHeader) + expected_payload_bytes;

            bool block_ok = true;
            std::string corrupt_reason;
            if (std::memcmp(hdr.magic, kWaveBlockMagic, 8) != 0) {
                block_ok = false;
                corrupt_reason = "Invalid magic in wave block";
            } else if (hdr.version != kWaveBlockVersion) {
                block_ok = false;
                corrupt_reason = "Unsupported wave block version";
            } else if (hdr.header_crc32 != actual_hdr_crc) {
                block_ok = false;
                corrupt_reason = "Header CRC-32 mismatch in wave block";
            } else if (hdr.block_seq != expected_block_seq) {
                block_ok = false;
                corrupt_reason = "Unexpected block_seq " + std::to_string(hdr.block_seq) +
                                 " (expected " + std::to_string(expected_block_seq) + ")";
            } else if (hdr.commit_seq_start != expected_commit_start ||
                       hdr.commit_seq_end < hdr.commit_seq_start) {
                block_ok = false;
                corrupt_reason = "Non-contiguous commit_seq range [" +
                                 std::to_string(hdr.commit_seq_start) + ", " +
                                 std::to_string(hdr.commit_seq_end) + "] (expected start " +
                                 std::to_string(expected_commit_start) + ")";
            } else if (hdr.signal_count != signal_count) {
                block_ok = false;
                corrupt_reason = "Wave block signal_count mismatch with dictionary";
            } else if (bytes.size() != expected_total_bytes) {
                block_ok = false;
                corrupt_reason = "Wave block byte size mismatch with sample_count";
            } else if (compute_crc32(bytes.data() + sizeof(WaveBlockHeader), expected_payload_bytes) !=
                       hdr.payload_crc32) {
                block_ok = false;
                corrupt_reason = "Payload CRC-32 mismatch in wave block";
            }

            if (block_ok && has_valid_index) {
                if (const auto it_idx = index_blocks.find(expected_block_seq);
                    it_idx != index_blocks.end() &&
                    it_idx->second.commit_seq_start <= index_published_seq) {
                    const auto& ib = it_idx->second;
                    if (ib.file != block_path.filename().string() ||
                        ib.commit_seq_start != hdr.commit_seq_start ||
                        ib.commit_seq_end != hdr.commit_seq_end ||
                        (ib.sample_count.has_value() && *ib.sample_count != hdr.sample_count) ||
                        (ib.crc32.has_value() && *ib.crc32 != hdr.payload_crc32)) {
                        block_ok = false;
                        corrupt_reason = "Wave block metadata mismatches waves/index.json";
                    }
                }
            }

            if (!block_ok) {
                out.wave_gap_detected = true;
                out.first_gap_block_seq = expected_block_seq;
                push_diag(out.diagnostics, "error", "run.wave_block_corrupt",
                          corrupt_reason + " (" + block_path.filename().string() + ")",
                          "", path_to_utf8(block_path));
                break;
            }

            std::vector<std::vector<WaveformSample>> block_samples(signal_count);
            std::vector<SignalStreamState> next_states = stream_states;
            const std::uint8_t* payload = bytes.data() + sizeof(WaveBlockHeader);

            for (std::uint32_t i = 0; i < hdr.sample_count; ++i) {
                const std::uint8_t* rec = payload + static_cast<std::size_t>(i) * sizeof(WaveSampleRecord);
                const std::uint32_t sig_idx = read_le<std::uint32_t>(rec + 0);
                const std::uint8_t side_raw = rec[4];
                const double time_s = read_le<double>(rec + 8);
                const double value = read_le<double>(rec + 16);

                if (sig_idx >= signal_count) {
                    block_ok = false;
                    corrupt_reason = "Sample signal_index out of bounds";
                    break;
                }
                SampleSide side = SampleSide::Continuous;
                if (side_raw == 0) side = SampleSide::Continuous;
                else if (side_raw == 1) side = SampleSide::Left;
                else if (side_raw == 2) side = SampleSide::Right;
                else {
                    block_ok = false;
                    corrupt_reason = "Invalid sample side encoding";
                    break;
                }
                if (!std::isfinite(time_s) || time_s < 0.0 || !std::isfinite(value)) {
                    block_ok = false;
                    corrupt_reason = "Non-finite or negative sample time/value";
                    break;
                }

                auto& st = next_states[sig_idx];
                if (st.pending_left) {
                    if (!(time_s == st.prev_time && side == SampleSide::Right)) {
                        block_ok = false;
                        corrupt_reason = "Unpaired Left sample before timestamp/side advance";
                        break;
                    }
                    st.pending_left = false;
                } else if (side == SampleSide::Right) {
                    block_ok = false;
                    corrupt_reason = "Right sample without preceding Left sample";
                    break;
                }

                if (st.has_prev) {
                    if (time_s < st.prev_time) {
                        block_ok = false;
                        corrupt_reason = "Non-monotonic sample timestamp";
                        break;
                    }
                    if (time_s == st.prev_time &&
                        !(st.prev_side == SampleSide::Left && side == SampleSide::Right)) {
                        block_ok = false;
                        corrupt_reason = "Invalid duplicate timestamp sample side order";
                        break;
                    }
                }

                if (side == SampleSide::Left) {
                    st.pending_left = true;
                }
                st.has_prev = true;
                st.prev_time = time_s;
                st.prev_side = side;

                block_samples[sig_idx].push_back(WaveformSample{time_s, side, value});
            }

            if (!block_ok) {
                out.wave_gap_detected = true;
                out.first_gap_block_seq = expected_block_seq;
                push_diag(out.diagnostics, "error", "run.wave_block_corrupt",
                          corrupt_reason + " (" + block_path.filename().string() + ")",
                          "", path_to_utf8(block_path));
                break;
            }

            // Commit verified block into dataset and stream state.
            BlockSliceRecord slice_rec;
            slice_rec.commit_seq_start = hdr.commit_seq_start;
            slice_rec.commit_seq_end = hdr.commit_seq_end;
            slice_rec.per_signal_counts.resize(signal_count, 0);
            for (std::size_t s_i = 0; s_i < signal_count; ++s_i) {
                slice_rec.per_signal_counts[s_i] = block_samples[s_i].size();
                auto& dst = out.dataset.signals[s_i].samples;
                dst.insert(dst.end(), block_samples[s_i].begin(), block_samples[s_i].end());
            }
            committed_block_slices.push_back(std::move(slice_rec));
            stream_states = std::move(next_states);

            if ((hdr.flags & kWaveBlockPartialTail) != 0u) {
                out.has_partial_tail = true;
            }
            out.verified_wave_seq = hdr.commit_seq_end;
            ++out.verified_block_count;
            ++expected_block_seq;
            expected_commit_start = hdr.commit_seq_end + 1;
        }

        // Check for dangling unpaired Left sample at the end of contiguous stream
        for (std::size_t s_i = 0; s_i < signal_count; ++s_i) {
            if (stream_states[s_i].pending_left) {
                push_diag(out.diagnostics, "error", "run.wave_block_corrupt",
                          "Signal '" + out.dataset.signals[s_i].descriptor.id +
                              "' ends with an unpaired Left sample",
                          "", path_to_utf8(waves_dir));
                out.wave_gap_detected = true;
                if (!out.first_gap_block_seq.has_value()) {
                    out.first_gap_block_seq = expected_block_seq;
                }
                break;
            }
        }

        // Check if index.json referenced any blocks within publishedSeq that were not reached
        if (has_valid_index && !out.wave_gap_detected) {
            for (const auto& [b_seq, ib] : index_blocks) {
                if (ib.commit_seq_start <= index_published_seq &&
                    b_seq >= expected_block_seq) {
                    out.wave_gap_detected = true;
                    out.first_gap_block_seq = expected_block_seq;
                    push_diag(out.diagnostics, "error", "run.wave_gap",
                              "Index references missing wave block " + std::to_string(b_seq),
                              "", path_to_utf8(index_path));
                    break;
                }
            }
        }
    }

    // 5d. Parse events.jsonl
    bool saw_any_commit_seq_marker = false;
    const fs::path events_path = run_dir / "events.jsonl";
    if (fs::is_regular_file(events_path, ec)) {
        out.events_path = events_path;
        std::string ev_text;
        std::string read_err;
        if (!read_file_text(events_path, ev_text, read_err)) {
            push_diag(out.diagnostics, "error", "run.events_corrupt",
                      read_err, "", path_to_utf8(events_path));
        } else {
            std::vector<std::string_view> non_empty_lines;
            std::size_t pos = 0;
            while (pos < ev_text.size()) {
                const auto nl = ev_text.find('\n', pos);
                std::string_view line = (nl == std::string_view::npos)
                                            ? std::string_view(ev_text).substr(pos)
                                            : std::string_view(ev_text).substr(pos, nl - pos);
                if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
                if (line.find_first_not_of(" \t") != std::string_view::npos) {
                    non_empty_lines.push_back(line);
                }
                if (nl == std::string_view::npos) break;
                pos = nl + 1;
            }

            const double tick_s = out.dataset.timescale.tick_seconds > 0.0
                                      ? out.dataset.timescale.tick_seconds
                                      : 1e-8;
            for (std::size_t idx = 0; idx < non_empty_lines.size(); ++idx) {
                const bool is_last = (idx + 1 == non_empty_lines.size());
                nlohmann::json ev;
                std::string err;
                if (!parse_json_strict(non_empty_lines[idx], ev, err) || !ev.is_object()) {
                    if (is_last) {
                        out.events_truncated_tail = true;
                        push_diag(out.diagnostics, "warning", "run.events_truncated_tail",
                                  "Truncated final line in events.jsonl",
                                  "", path_to_utf8(events_path));
                    } else {
                        push_diag(out.diagnostics, "error", "run.events_corrupt",
                                  "Corrupt line in events.jsonl: " + err,
                                  "", path_to_utf8(events_path));
                    }
                    break;
                }

                std::string record_type = "event";
                if (ev.contains("recordType")) {
                    if (!ev.at("recordType").is_string()) {
                        if (is_last) {
                            out.events_truncated_tail = true;
                            push_diag(out.diagnostics, "warning", "run.events_truncated_tail",
                                      "Invalid recordType on final events.jsonl line",
                                      "", path_to_utf8(events_path));
                        } else {
                            push_diag(out.diagnostics, "error", "run.events_corrupt",
                                      "Invalid recordType in events.jsonl",
                                      "", path_to_utf8(events_path));
                        }
                        break;
                    }
                    record_type = ev.at("recordType").get<std::string>();
                }

                if (record_type == "coverage") {
                    std::uint64_t cov_seq = 0;
                    if (!ev.contains("coveredCommitSeq") ||
                        !parse_u64(ev.at("coveredCommitSeq"), cov_seq)) {
                        if (is_last) {
                            out.events_truncated_tail = true;
                            push_diag(out.diagnostics, "warning", "run.events_truncated_tail",
                                      "Truncated coverage marker at end of events.jsonl",
                                      "", path_to_utf8(events_path));
                        } else {
                            push_diag(out.diagnostics, "error", "run.events_corrupt",
                                      "Invalid coverage marker in events.jsonl",
                                      "", path_to_utf8(events_path));
                        }
                        break;
                    }
                    out.verified_event_seq = std::max(out.verified_event_seq, cov_seq);
                    saw_any_commit_seq_marker = true;
                    continue;
                }

                if (record_type != "event") {
                    push_diag(out.diagnostics, "error", "run.events_corrupt",
                              "Unknown recordType '" + record_type + "' in events.jsonl",
                              "", path_to_utf8(events_path));
                    break;
                }

                // Standard event record
                DiscreteEventRecord rec;
                const bool has_time = ev.contains("time");
                const bool has_tick = ev.contains("tick");
                bool fields_ok = has_time || has_tick;

                double time_s = 0.0;
                std::uint64_t tick = 0;
                if (has_time && (!parse_finite_double(ev.at("time"), time_s) || time_s < 0.0)) {
                    fields_ok = false;
                }
                if (has_tick && !parse_u64(ev.at("tick"), tick)) {
                    fields_ok = false;
                }
                if (fields_ok) {
                    if (has_time && has_tick) {
                        rec.key.time_s = time_s;
                        rec.key.tick = tick;
                    } else if (has_tick) {
                        rec.key.tick = tick;
                        rec.key.time_s = static_cast<double>(tick) * tick_s;
                    } else {
                        rec.key.time_s = time_s;
                        rec.key.tick = static_cast<std::uint64_t>(std::llround(time_s / tick_s));
                    }
                }

                if (!ev.contains("microstep") || !parse_u32(ev.at("microstep"), rec.key.microstep) ||
                    !ev.contains("priority") || !parse_u32(ev.at("priority"), rec.key.priority) ||
                    !ev.contains("stableId") || !is_nonblank(ev.at("stableId")) ||
                    !ev.contains("sequence") || !parse_u64(ev.at("sequence"), rec.key.sequence)) {
                    fields_ok = false;
                } else {
                    rec.key.stable_id = ev.at("stableId").get<std::string>();
                }

                if (!fields_ok) {
                    if (is_last) {
                        out.events_truncated_tail = true;
                        push_diag(out.diagnostics, "warning", "run.events_truncated_tail",
                                  "Incomplete event line at end of events.jsonl",
                                  "", path_to_utf8(events_path));
                    } else {
                        push_diag(out.diagnostics, "error", "run.events_corrupt",
                                  "Invalid event fields in events.jsonl",
                                  "", path_to_utf8(events_path));
                    }
                    break;
                }

                if (ev.contains("source") && ev.at("source").is_string()) {
                    rec.source = ev.at("source").get<std::string>();
                }
                if (ev.contains("registers") && ev.at("registers").is_object()) {
                    for (const auto& [k, v] : ev.at("registers").items()) {
                        rec.registers.emplace(k, v);
                    }
                }
                if (ev.contains("stateChanges") && ev.at("stateChanges").is_object()) {
                    for (const auto& [k, v] : ev.at("stateChanges").items()) {
                        rec.state_changes.emplace(k, v);
                    }
                }
                if (ev.contains("commitSeq")) {
                    std::uint64_t cseq = 0;
                    if (!parse_u64(ev.at("commitSeq"), cseq)) {
                        if (is_last) {
                            out.events_truncated_tail = true;
                            push_diag(out.diagnostics, "warning", "run.events_truncated_tail",
                                      "Invalid commitSeq on final events.jsonl line",
                                      "", path_to_utf8(events_path));
                        } else {
                            push_diag(out.diagnostics, "error", "run.events_corrupt",
                                      "Invalid commitSeq in events.jsonl",
                                      "", path_to_utf8(events_path));
                        }
                        break;
                    }
                    out.verified_event_seq = std::max(out.verified_event_seq, cseq);
                    saw_any_commit_seq_marker = true;
                }

                out.dataset.events.push_back(std::move(rec));
            }
        }
    }

    if (!saw_any_commit_seq_marker &&
        out.manifest.status == "completed" &&
        !out.events_truncated_tail &&
        !out.index_invalid &&
        !out.wave_gap_detected) {
        out.verified_event_seq = out.verified_wave_seq;
    }

    // 5e. Parse optional metrics.json
    const fs::path metrics_path = run_dir / "metrics.json";
    if (fs::is_regular_file(metrics_path, ec)) {
        out.metrics_path = metrics_path;
        RecordedMetrics rm;
        if (load_metrics_json(metrics_path, rm, out.diagnostics)) {
            out.recorded_metrics = std::move(rm);
        }
    }

    // 5f. Compute exact continuous prefix D and enforce D cap on waveform dataset
    if (out.index_invalid) {
        out.indexed_seq = 0;
    } else if (has_valid_index) {
        out.indexed_seq = index_published_seq;
    } else {
        out.indexed_seq = out.verified_wave_seq;
    }

    out.verified_prefix_d =
        std::min({out.verified_wave_seq, out.verified_event_seq, out.indexed_seq});
    if (out.s_known && out.verified_prefix_d > *out.last_commit_s) {
        out.verified_prefix_d = *out.last_commit_s;
        push_diag(out.diagnostics, "error", "run.prefix_exceeds_s",
                  "Verified prefix exceeds manifest lastCommitSeq",
                  "/lastCommitSeq", path_to_utf8(manifest_path));
    }

    // Trim any blocks whose commit_seq_start > verified_prefix_d so dataset stays within D.
    while (!committed_block_slices.empty() &&
           committed_block_slices.back().commit_seq_start > out.verified_prefix_d) {
        const auto& last_slice = committed_block_slices.back();
        for (std::size_t s_i = 0; s_i < out.dataset.signals.size(); ++s_i) {
            auto& vec = out.dataset.signals[s_i].samples;
            const std::size_t drop = std::min(vec.size(), last_slice.per_signal_counts[s_i]);
            vec.resize(vec.size() - drop);
        }
        committed_block_slices.pop_back();
    }

    // 5g. Determine strict completeness
    out.is_complete =
        (out.manifest.status == "completed") &&
        !out.wave_gap_detected &&
        !out.events_truncated_tail &&
        !out.diagnostics_truncated_tail &&
        !out.dictionary_invalid &&
        !out.index_invalid &&
        out.snapshot_valid &&
        !has_error_or_fatal(out.diagnostics) &&
        out.s_known &&
        (out.verified_prefix_d == *out.last_commit_s) &&
        (out.verified_wave_seq == *out.last_commit_s);

    out.ok = true;
    return true;
}

nlohmann::json to_json(const RunDiagnosticEntry& entry) {
    nlohmann::json obj{
        {"severity", entry.severity},
        {"code", entry.code},
        {"message", entry.message},
    };
    if (!entry.instance_path.empty()) obj["instancePath"] = entry.instance_path;
    if (!entry.pointer.empty()) obj["pointer"] = entry.pointer;
    if (!entry.source_location.empty()) obj["sourceLocation"] = entry.source_location;
    if (entry.time.has_value()) obj["time"] = *entry.time;
    if (entry.residual.has_value()) obj["residual"] = *entry.residual;
    if (!entry.components.is_null()) obj["components"] = entry.components;
    if (!entry.suggestion.empty()) obj["suggestion"] = entry.suggestion;
    return obj;
}

nlohmann::json to_json(const RecordedEnergyMetrics& energy) {
    nlohmann::json obj = to_json(energy.breakdown);
    if (energy.config.has_value()) {
        obj["config"] = to_json(*energy.config);
    }
    return obj;
}

nlohmann::json to_json(const RecordedMetrics& metrics) {
    nlohmann::json obj{
        {"schemaVersion", metrics.schema_version},
    };
    if (metrics.statistical_window.has_value()) {
        obj["statisticalWindow"] = to_json(*metrics.statistical_window);
    }
    nlohmann::json sigs = nlohmann::json::object();
    for (const auto& [id, m] : metrics.signals) {
        sigs[id] = to_json(m);
    }
    obj["signals"] = std::move(sigs);

    if (!metrics.thd.empty()) {
        nlohmann::json thds = nlohmann::json::object();
        for (const auto& [id, t] : metrics.thd) {
            thds[id] = to_json(t);
        }
        obj["thd"] = std::move(thds);
    }
    if (metrics.energy.has_value()) {
        obj["energy"] = to_json(*metrics.energy);
    }
    return obj;
}

nlohmann::json to_json(const RunDirectoryResult& result) {
    nlohmann::json diags = nlohmann::json::array();
    for (const auto& d : result.diagnostics) {
        diags.push_back(to_json(d));
    }
    nlohmann::json obj{
        {"ok", result.ok},
        {"runDir", path_to_utf8(result.run_dir)},
        {"format", result.manifest.format},
        {"runId", result.manifest.run_id},
        {"digest", result.manifest.digest},
        {"simulated", result.simulated},
        {"hasWaveforms", result.has_waveforms},
        {"snapshotValid", result.snapshot_valid},
        {"status", result.manifest.status},
        {"isComplete", result.is_complete},
        {"inferredCrash", result.inferred_crash},
        {"verifiedWaveSeq", result.verified_wave_seq},
        {"verifiedEventSeq", result.verified_event_seq},
        {"indexedSeq", result.indexed_seq},
        {"verifiedPrefixD", result.verified_prefix_d},
        {"verifiedBlockCount", result.verified_block_count},
        {"waveGapDetected", result.wave_gap_detected},
        {"hasPartialTail", result.has_partial_tail},
        {"eventsTruncatedTail", result.events_truncated_tail},
        {"diagnosticsTruncatedTail", result.diagnostics_truncated_tail},
        {"dictionaryInvalid", result.dictionary_invalid},
        {"indexInvalid", result.index_invalid},
        {"diagnostics", std::move(diags)},
    };
    if (!result.manifest.workload.empty()) obj["workload"] = result.manifest.workload;
    if (!result.manifest.termination_reason.empty()) {
        obj["terminationReason"] = result.manifest.termination_reason;
    }
    if (result.last_commit_s.has_value()) {
        obj["lastCommitS"] = *result.last_commit_s;
    } else {
        obj["lastCommitS"] = nullptr;
    }
    if (result.first_gap_block_seq.has_value()) {
        obj["firstGapBlockSeq"] = *result.first_gap_block_seq;
    }
    if (result.diagnostics_path.has_value()) {
        obj["diagnosticsPath"] = path_to_utf8(*result.diagnostics_path);
    }
    if (result.waves_dir.has_value()) {
        obj["wavesDir"] = path_to_utf8(*result.waves_dir);
    }
    if (result.events_path.has_value()) {
        obj["eventsPath"] = path_to_utf8(*result.events_path);
    }
    if (result.metrics_path.has_value()) {
        obj["metricsPath"] = path_to_utf8(*result.metrics_path);
    }
    if (result.recorded_metrics.has_value()) {
        obj["metrics"] = to_json(*result.recorded_metrics);
    }
    return obj;
}

} // namespace ddea::app
