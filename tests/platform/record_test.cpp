#include <ddea/platform/record.hpp>
#include <fstream>
#include <iostream>
#include <random>

namespace fs = std::filesystem;
using namespace ddea::platform;

struct Temp {
    fs::path dir = fs::temp_directory_path() / ("ddea-publish-" + std::to_string(std::random_device{}()));
    Temp() { if (!fs::create_directory(dir)) throw std::runtime_error("Test output conflict"); }
    ~Temp() { std::error_code ec; fs::remove_all(dir, ec); }
};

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
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 5;
}
