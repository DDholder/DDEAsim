#include <ddea/platform/record.hpp>
#include <ddea/platform/trust.hpp>

#include <cmath>
#include <fstream>
#include <stdexcept>

namespace ddea::platform {
namespace fs = std::filesystem;
namespace {
constexpr auto format = "ddea.p2/1";
constexpr std::uint64_t buck_frames = 2001; // initial state + 2000 periods

bool is_buck(const Snapshot& snapshot) {
    const Json::json_pointer kind("/experiment/workload/kind");
    return snapshot.model.contains(kind) && snapshot.model.at(kind) == "buck-g1";
}

const char* engine(bool buck) { return buck ? "buck-g1/1" : "sample-worker/1"; }

// Derive the profile from the frozen input, never from a manifest flag.
bool matches_worker(const Snapshot& snapshot, const Json& info, std::uint64_t count) {
    const auto& work = snapshot.model.at("experiment").at("workload");
    const auto& kind = work.at("kind");
    Diagnostics errors;
    if (!authorize_builtin(snapshot, errors) || info.at("workload") != kind ||
        !info.at("steps").is_number_integer() || info.at("steps") != count) return false;
    if (kind == "buck-g1") return count == buck_frames && info.at("mode") == work.at("mode");
    return ((kind == "stimulus" && snapshot.model.at("kind") == "circuit") ||
            (kind == "pi-samples" && snapshot.model.at("kind") == "control")) &&
           work.at("samples").is_array() && count == work.at("samples").size();
}

bool complete_buck(const std::vector<Json>& frames) {
    if (frames.size() != buck_frames) return false;
    for (std::size_t i = 0; i < frames.size(); ++i) {
        const auto& frame = frames[i];
        if (!frame.contains("trace") || !frame.at("trace").is_array() ||
            frame.at("trace").size() != (i == 0 ? 1u : 100u)) return false;
    }
    const auto& last = frames.back();
    if (!last.contains("onlineVoutRms") || !last.at("onlineVoutRms").is_number()) return false;
    const double rms = last.at("onlineVoutRms").get<double>();
    return std::isfinite(rms) && rms >= 0;
}

void write_new(const fs::path& file, const std::string& data) {
    if (fs::exists(fs::symlink_status(file))) throw std::runtime_error("Record file already exists");
    std::ofstream stream;
    stream.exceptions(std::ios::badbit | std::ios::failbit);
    stream.open(file, std::ios::binary);
    stream << data;
    stream.close();
}

Json metrics(const std::vector<Json>& frames, bool simulated) {
    std::uint64_t events = 0;
    for (const auto& frame : frames) events += frame.at("events").size();
    Json result{{"samples", frames.size()}, {"events", events},
                {"lastTime", frames.empty() ? Json(nullptr) : frames.back().at("time")}};
    if (simulated) result["onlineVoutRms"] = frames.back().at("onlineVoutRms");
    return result;
}
} // namespace

Json publish_record(const fs::path& dir, const std::string& id, const std::string& root,
                    const Snapshot& snapshot, const RunResult& result, const Json& started,
                    const std::vector<std::string>& transitions) {
    const auto frames = Recorder::read_verified(dir);
    const bool buck = is_buck(snapshot);
    const bool simulated = buck && result.status == "completed";
    if (result.status.empty() || result.durable > result.last_seen || frames.size() != result.durable ||
        (result.status == "completed" && (!result.complete || !result.final_commit_known ||
            !result.last_seen || result.last_seen != result.durable ||
            !matches_worker(snapshot, started, result.last_seen) || (buck && !complete_buck(frames))))) {
        throw std::runtime_error("Cannot publish inconsistent terminal state");
    }
    Json manifest{{"format", format}, {"engine", engine(buck)}, {"executor", "worker"},
                  {"platform", "windows"}, {"authorization", "builtin-only"},
                  {"runId", id}, {"projectRoot", root}, {"digest", snapshot.digest},
                  {"status", result.status}, {"recordComplete", result.complete},
                  {"S", result.final_commit_known ? Json(result.last_seen) : Json(nullptr)},
                  {"lastSeen", result.last_seen}, {"D", result.durable},
                  {"worker", started}, {"transitions", transitions}, {"simulated", simulated}};
    if (snapshot.model.contains("experiment") && snapshot.model.at("experiment").contains("toolchain")) {
        manifest["toolchain"] = snapshot.model.at("experiment").at("toolchain");
    }
    std::string diagnostic;
    if (!result.error.empty()) {
        diagnostic = Json{{"code", "run." + result.status}, {"message", result.error},
                          {"lastSeen", result.last_seen}, {"D", result.durable}}.dump() + '\n';
    }
    write_new(dir / "metrics.json", metrics(frames, simulated).dump() + '\n');
    write_new(dir / "diagnostics.jsonl", diagnostic);
    write_new(dir / "manifest.json.tmp", manifest.dump(2) + '\n');
    if (fs::exists(fs::symlink_status(dir / "manifest.json"))) throw std::runtime_error("Manifest occupied");
    fs::rename(dir / "manifest.json.tmp", dir / "manifest.json");
    return manifest;
}

std::vector<Json> verify_record(const fs::path& dir, const Json& manifest,
                                const Snapshot& snapshot, Diagnostics& errors) {
    try {
        const auto& count = manifest.at("S");
        const auto& info = manifest.at("worker");
        const bool buck = is_buck(snapshot);
        if (manifest.at("format") != format || manifest.at("engine") != engine(buck) ||
            manifest.at("executor") != "worker" || manifest.at("authorization") != "builtin-only" ||
            manifest.at("platform") != "windows" || manifest.at("status") != "completed" ||
            manifest.at("simulated") != buck ||
            manifest.at("recordComplete") != true || manifest.at("digest") != snapshot.digest ||
            !count.is_number_unsigned() || count == 0 || count != manifest.at("lastSeen") ||
            count != manifest.at("D") || !matches_worker(snapshot, info, count.get<std::uint64_t>())) {
            errors.push_back({"record.invalid", "", "Expected a complete P2 worker record"});
            return {};
        }
        auto frames = Recorder::read_verified(dir);
        if (frames.size() != count) {
            errors.push_back({"record.incomplete", "/D", "Verified prefix ends at " + std::to_string(frames.size())});
            return {};
        }
        if (buck && !complete_buck(frames)) {
            errors.push_back({"record.invalid", "", "Expected complete Buck traces and online RMS"});
            return {};
        }
        if (read_json(dir / "metrics.json", errors) != metrics(frames, buck)) {
            errors.push_back({"record.metrics", "", "Metrics do not match the verified frames"});
            return {};
        }
        return frames;
    } catch (const Json::exception& e) {
        errors.push_back({"record.invalid", "", e.what()});
        return {};
    }
}
} // namespace ddea::platform
