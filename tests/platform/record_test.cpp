#include <ddea/platform/record.hpp>
#include <fstream>
#include <iostream>
#include <random>
#include <stdexcept>
#include <utility>

namespace fs = std::filesystem;
using namespace ddea::platform;

struct Temp {
    fs::path dir = fs::temp_directory_path() / ("ddea-publish-" + std::to_string(std::random_device{}()));
    Temp() { if (!fs::create_directory(dir)) throw std::runtime_error("Test output conflict"); }
    ~Temp() { std::error_code ec; fs::remove_all(dir, ec); }
};

// Exercise the P2 contract without requiring the integration-only solver in
// the standalone platform build. The synthetic trace has a constant 12 V RMS.
static void buck_record() {
    Diagnostics errors;
    auto input = read_project(fs::path(__FILE__).parent_path() / "fixtures" / "buck.ddec", errors);
    input.document["experiment"]["workload"] = {{"kind", "buck-g1"}, {"mode", "native"}};
    const auto snapshot = lock_project(input, errors);
    if (!errors.empty()) throw std::runtime_error("Invalid Buck fixture");
    Temp run;
    {
        Recorder recorder(run.dir, 64);
        unsigned tick = 0;
        for (unsigned s = 1; s <= 2001; ++s) {
            Json trace = Json::array();
            for (unsigned row = 0; row < (s == 1 ? 1u : 100u); ++row)
                trace.push_back({tick++ * 1e-7, 12., 1., 0.});
            Json frame{{"s", s}, {"time", (s - 1) * 1e-5}, {"microstep", 0},
                       {"values", {{"vout", 12.}}}, {"units", {{"vout", "V"}}}, {"events", Json::array()}};
            frame["trace"] = std::move(trace);
            if (s == 2001) frame["onlineVoutRms"] = 12.;
            recorder.push(std::move(frame));
        }
        recorder.flush();
    }
    const RunResult ok{"completed", {}, 2001, 2001, true, true};
    const Json started{{"steps", 2001}, {"workload", "buck-g1"}, {"mode", "native"}};
    const auto manifest = publish_record(run.dir, "id3", "root", snapshot, ok, started, {"accepted", "completed"});
    auto metrics = read_json(run.dir / "metrics.json", errors);
    if (manifest.at("engine") != "buck-g1/1" || manifest.at("simulated") != true ||
        metrics.at("onlineVoutRms") != 12. || !errors.empty())
        throw std::runtime_error("Missing Buck record metadata");
    {
        const auto frames = verify_record(run.dir, manifest, snapshot, errors);
        if (!errors.empty() || frames.size() != 2001 || frames.back().at("trace").back().at(1) != 12.)
            throw std::runtime_error("Buck trace did not round trip");
    }
    const auto reject = [&](const char* field, const Json& value) {
        auto altered = manifest;
        altered[Json::json_pointer(field)] = value;
        Diagnostics issues;
        if (!verify_record(run.dir, altered, snapshot, issues).empty() || issues.at(0).code != "record.invalid")
            throw std::runtime_error(std::string("Accepted modified Buck metadata: ") + field);
    };
    reject("/engine", "sample-worker/1");
    reject("/simulated", false);
    reject("/authorization", "external");
    reject("/worker/mode", "pi");
    reject("/worker/workload", "stimulus");
    reject("/worker/steps", 2000);
    metrics["onlineVoutRms"] = 13.;
    std::ofstream(run.dir / "metrics.json") << metrics.dump();
    if (!verify_record(run.dir, manifest, snapshot, errors).empty() || errors.at(0).code != "record.metrics")
        throw std::runtime_error("Accepted altered online RMS");
}

int main() try {
    Diagnostics errors;
    const auto project = prepare_project(fs::path(__FILE__).parent_path() / "fixtures" / "buck.ddec", errors);
    if (!errors.empty()) return 1;
    Temp run;
    {
        Recorder recorder(run.dir, 2);
        for (unsigned s = 1; s <= 5; ++s) {
            recorder.push({{"s", s}, {"time", s * 0.01}, {"microstep", 0},
                           {"values", {{"duty", 0.5}}}, {"events", Json::array()}});
        }
        recorder.flush();
    }
    const RunResult ok{"completed", {}, 5, 5, true, true};
    const Json started{{"steps", 5}, {"workload", "stimulus"}};
    publish_record(run.dir, "id", "root", project, ok, started, {"accepted", "completed"});
    const auto manifest = read_json(run.dir / "manifest.json", errors);
    if (verify_record(run.dir, manifest, project, errors).size() != 5 || !errors.empty()) return 2;
    std::ofstream(run.dir / "waves" / "2.json") << "{}";
    if (!verify_record(run.dir, manifest, project, errors).empty() || errors.empty() ||
        errors.front().code != "record.incomplete" || Recorder::recover(run.dir) != 2) return 3;
    Temp failed;
    const RunResult crash{"failed", "worker lost", 0, 0, false, false};
    const auto report = publish_record(failed.dir, "id2", "root", project, crash, nullptr, {"failed"});
    if (!report.at("S").is_null() || report.at("recordComplete") != false ||
        !fs::file_size(failed.dir / "diagnostics.jsonl")) return 4;
    buck_record();
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 5;
}
