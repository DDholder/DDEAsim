#include <ddea/platform/session.hpp>
#define NOMINMAX
#include <windows.h>
#include <fstream>
#include <iostream>
#include <random>
#include <thread>

using namespace ddea::platform;
using namespace std::chrono_literals;
namespace fs = std::filesystem;

namespace {
void check(bool ok, const char* why) {
    if (!ok) throw std::runtime_error(why);
}

struct Scratch {
    fs::path root = fs::temp_directory_path() / ("ddea-session-" + std::to_string(std::random_device{}()));
    Scratch() { check(fs::create_directory(root), "Cannot create session fixture"); }
    ~Scratch() { std::error_code ec; fs::remove_all(root, ec); }
};

// Faults exist only in this test executable, not in the CLI or installed worker.
int serve() {
    std::string mode;
    unsigned s = 0;
    return serve_worker([&](const std::string& command, const Json& arg) -> Json {
        if (command == "start") {
            mode = arg.get<std::string>();
            return {{"steps", 3}};
        }
        if (command == "step") {
            if (mode == "crash" && s == 2) ExitProcess(17);
            if (mode == "gap") ++s;
            if (mode.starts_with("Local\\")) {
                auto signal = OpenEventA(EVENT_MODIFY_STATE, FALSE, mode.c_str());
                check(signal && SetEvent(signal), "No rendezvous");
                CloseHandle(signal);
                Sleep(INFINITE);
            }
            ++s;
            return {{"s", s}, {"time", s * 1e-6}, {"microstep", 0},
                    {"values", {{"y", s}}}, {"events", Json::array()}};
        }
        return {{"s", s}};
    });
}

void unique(RunSession& run, const std::string& expected) {
    const auto transitions = run.transitions();
    check(!transitions.empty() && transitions.front() == "accepted" && transitions.back() == expected,
          "Missing acknowledgement or wrong terminal status");
    check(run.cancel().status == expected && run.finish().status == expected &&
          !run.interrupt() && run.transitions() == transitions, "Late command changed terminal result");
}

void boundaries(const fs::path& exe) {
    for (const bool resume : {true, false}) {
        Scratch dir;
        RunSession run(exe, "boundary", dir.root, 5s);
        run.start("normal");
        run.step();
        run.pause();
        check(run.transitions().back() == "paused" && Recorder::recover(dir.root) == 1,
              "Pause acknowledged before tail was readable");
        if (resume) {
            run.resume();
            run.step();
            run.step();
            run.finish();
        } else run.cancel();
        unique(run, resume ? "completed" : "cancelled");
        const auto& result = run.result();
        check(result.complete && result.final_commit_known && result.last_seen == (resume ? 3u : 1u) &&
              result.durable == result.last_seen, "Wrong pause/finish boundary");
    }
}

void faults(const fs::path& exe) {
    {
        Scratch dir;
        RunSession run(exe, "crash", dir.root, 5s);
        run.start("crash");
        for (int n = 0; n < 3; ++n) run.step();
        unique(run, "failed");
        check(!run.result().complete && !run.result().final_commit_known &&
              run.result().durable == 2 && Recorder::recover(dir.root) == 2, "Lost crash prefix");
    }
    {
        Scratch dir;
        RunSession run(exe, "gap", dir.root, 5s);
        run.start("gap");
        run.step();
        unique(run, "failed");
        check(run.result().durable == 0, "Gap accepted");
    }
    for (const bool cancel : {true, false}) {
        Scratch dir;
        RunSession run(exe, "write", dir.root, 5s);
        run.start("normal");
        run.step();
        run.pause();
        run.resume();
        run.step();
        run.step();
        fs::create_directory(dir.root / "waves" / "2.index.json.tmp");
        if (cancel) run.cancel(); else run.finish();
        unique(run, "failed");
        check(run.result().durable == 1 && run.result().last_seen == 3 &&
              !run.result().complete && !run.result().error.empty(), "Writer failure misreported");
    }
}

void interrupt(const fs::path& exe) {
    Scratch dir;
    RunSession run(exe, "hung", dir.root, 15s);
    const auto name = "Local\\ddea-hang-" + std::to_string(GetCurrentProcessId());
    auto signal = CreateEventA(nullptr, TRUE, FALSE, name.c_str());
    check(signal != nullptr, "CreateEvent");
    run.start(name);
    bool interrupted = false;
    std::jthread cancel([&] {
        if (WaitForSingleObject(signal, 5000) == WAIT_OBJECT_0) interrupted = run.interrupt();
    });
    run.step();
    cancel.join();
    CloseHandle(signal);
    unique(run, "cancelled");
    check(interrupted && !run.result().complete && !run.result().final_commit_known,
          "Force stop must not claim a complete recording");
}
} // namespace

int main(int argc, char** argv) try {
    if (argc == 2 && std::string(argv[1]) == "--worker") return serve();
    std::wstring path(32768, L'\0');
    const auto size = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
    check(size && size < path.size(), "Cannot resolve test executable");
    path.resize(size);
    boundaries(path);
    faults(path);
    interrupt(path);
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
