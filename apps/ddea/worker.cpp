#include "workload.hpp"
#include <ddea/platform/process.hpp>
#ifdef DDEA_G1
#include "start.hpp"
#include <buck.hpp>
#include <optional>
#endif
#include <process.h>
#include <string_view>

using namespace ddea::platform;

#ifdef DDEA_G1
static Json start_buck(ddea::g1::BuckRun& buck, const Json& payload) {
    if (payload.size() != 3 || payload.at("format") != ddea::cli::buck_start)
        throw std::invalid_argument("Invalid Buck start envelope");
    const auto& path = payload.at("projectRoot").get_ref<const std::string&>();
    const std::filesystem::path root(std::u8string(path.begin(), path.end()));
    if (!ddea::cli::local_root(root)) throw std::invalid_argument("Expected a local project root");
    // BuckRun re-verifies the snapshot and authorizes its built-in profile
    // in this process before constructing the circuit and controller.
    return buck.start(payload.at("snapshot"), root);
}
#endif

int main(int argc, char* argv[]) {
    if (argc != 2 || std::string_view(argv[1]) != "--worker") return 1;
    SampleRun run;
#ifdef DDEA_G1
    std::optional<ddea::g1::BuckRun> buck;
#endif
    return serve_worker([&](const std::string& cmd, const Json& payload) {
        if (cmd == "start") {
            Json info;
#ifdef DDEA_G1
            if (payload.contains("format")) info = start_buck(buck.emplace(), payload);
            else
#endif
                info = run.start(payload);
            info["pid"] = _getpid();
            return info;
        }
#ifdef DDEA_G1
        if (buck) return cmd == "step" ? buck->step() : buck->boundary(cmd);
#endif
        if (cmd == "step") return run.step();
        return run.boundary(cmd);
    });
}
