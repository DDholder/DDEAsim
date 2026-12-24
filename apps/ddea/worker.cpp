#include "workload.hpp"
#include <ddea/platform/process.hpp>
#include <process.h>
#include <string_view>

using namespace ddea::platform;

int main(int argc, char* argv[]) {
    if (argc != 2 || std::string_view(argv[1]) != "--worker") return 1;
    SampleRun run;
    return serve_worker([&](const std::string& cmd, const Json& payload) {
        if (cmd == "start") {
            auto info = run.start(payload);
            info["pid"] = _getpid();
            return info;
        }
        if (cmd == "step") return run.step();
        return run.boundary(cmd);
    });
}
