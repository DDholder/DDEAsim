#include <ddea/platform/process.hpp>
#include <cmath>
#include <iostream>
#include <process.h>
#include <stdexcept>

using namespace ddea::platform;
using namespace std::chrono_literals;

static void require(bool condition, const char* reason) {
    if (!condition) throw std::runtime_error(reason);
}

int main(int argc, char** argv) try {
    require(argc == 3, "Expected worker and fixture paths");
    Diagnostics errors;
    const auto snapshot = prepare_project(std::filesystem::path(argv[2]) / "pi.ddea", errors);
    require(errors.empty(), "Invalid PI fixture");
    WorkerProcess worker(argv[1], "pi-test", 5s);
    const auto info = worker.request(1, "start", snapshot.model);
    require(info.at("pid") != _getpid() && info.at("steps") == 7, "Invalid worker start");
    const auto first = worker.request(2, "step", nullptr);
    require(first.at("values").at("duty") == 0.5 && first.at("s") == 1, "Wrong initial duty");
    require(worker.request(2, "step", nullptr) == first, "Request replay advanced the controller");
    require(worker.request(3, "pause", nullptr).at("s") == 1, "Pause advanced the clock");
    require(worker.request(4, "resume", nullptr).at("s") == 1, "Resume advanced the clock");
    // At t=10 us the error is +1 V. Integrate first, then publish 0.5 + 0.01 + 0.0001.
    const auto second = worker.request(5, "step", nullptr);
    require(second.at("time") == 1e-5 && second.at("s") == 2 &&
            second.at("events").at(0).at("left") == 0.5 &&
            std::abs(second.at("values").at("duty").get<double>() - 0.5101) < 1e-12,
            "Wrong committed PI output or event");
    const auto third = worker.request(6, "step", nullptr);
    require(std::abs(third.at("values").at("duty").get<double>() - 0.5102) < 1e-12,
            "Lost integral state");
    require(worker.request(7, "cancel", nullptr).at("s") == 3, "Cancel advanced the clock");
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
