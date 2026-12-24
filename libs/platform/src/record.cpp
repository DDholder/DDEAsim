#include <ddea/platform/record.hpp>

#include <fstream>
#include <stdexcept>

namespace ddea::platform {
namespace fs = std::filesystem;
namespace {
constexpr auto format = "ddea.p2/1";
constexpr auto engine = "sample-worker/1";

void write_new(const fs::path& file, const std::string& data) {
    if (fs::exists(fs::symlink_status(file))) throw std::runtime_error("Record file already exists");
    std::ofstream stream;
    stream.exceptions(std::ios::badbit | std::ios::failbit);
    stream.open(file, std::ios::binary);
    stream << data;
    stream.close();
}

Json metrics(const std::vector<Json>& frames) {
    std::uint64_t events = 0;
    for (const auto& frame : frames) events += frame.at("events").size();
    return {{"samples", frames.size()}, {"events", events},
            {"lastTime", frames.empty() ? Json(nullptr) : frames.back().at("time")}};
}
} // namespace

Json publish_record(const fs::path& dir, const std::string& id, const std::string& root,
                    const Snapshot& snapshot, const RunResult& result, const Json& started,
                    const std::vector<std::string>& transitions) {
    const auto frames = Recorder::read_verified(dir);
    if (result.status.empty() || result.durable > result.last_seen || frames.size() != result.durable ||
        (result.status == "completed" && (!result.complete || !result.final_commit_known ||
            !result.last_seen || result.last_seen != result.durable || started.at("steps") != result.last_seen))) {
        throw std::runtime_error("Cannot publish inconsistent terminal state");
    }
    Json manifest{{"format", format}, {"engine", engine}, {"executor", "worker"},
                  {"platform", "windows"}, {"authorization", "builtin-only"},
                  {"runId", id}, {"projectRoot", root}, {"digest", snapshot.digest},
                  {"status", result.status}, {"recordComplete", result.complete},
                  {"S", result.final_commit_known ? Json(result.last_seen) : Json(nullptr)},
                  {"lastSeen", result.last_seen}, {"D", result.durable},
                  {"worker", started}, {"transitions", transitions}, {"simulated", false}};
    if (snapshot.model.contains("experiment") && snapshot.model.at("experiment").contains("toolchain")) {
        manifest["toolchain"] = snapshot.model.at("experiment").at("toolchain");
    }
    std::string diagnostic;
    if (!result.error.empty()) {
        diagnostic = Json{{"code", "run." + result.status}, {"message", result.error},
                          {"lastSeen", result.last_seen}, {"D", result.durable}}.dump() + '\n';
    }
    write_new(dir / "metrics.json", metrics(frames).dump() + '\n');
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
        const auto& work = snapshot.model.at("experiment").at("workload");
        if (manifest.at("format") != format || manifest.at("engine") != engine ||
            manifest.at("executor") != "worker" || manifest.at("authorization") != "builtin-only" ||
            manifest.at("status") != "completed" || manifest.at("simulated") != false ||
            manifest.at("recordComplete") != true || manifest.at("digest") != snapshot.digest ||
            !count.is_number_unsigned() || count == 0 || count != manifest.at("lastSeen") ||
            count != manifest.at("D") || count != info.at("steps") || count != work.at("samples").size() ||
            info.at("workload") != work.at("kind")) {
            errors.push_back({"record.invalid", "", "Expected a complete P2 worker record"});
            return {};
        }
        auto frames = Recorder::read_verified(dir);
        if (frames.size() != count) {
            errors.push_back({"record.incomplete", "/D", "Verified prefix ends at " + std::to_string(frames.size())});
            return {};
        }
        if (read_json(dir / "metrics.json", errors) != metrics(frames)) {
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
