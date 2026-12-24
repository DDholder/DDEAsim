#include <ddea/platform/process.hpp>

#define NOMINMAX
#include <windows.h>

#include <chrono>
#include <cstdlib>
#include <iostream>
#include <stdexcept>
#include <thread>

using namespace ddea::platform;
using namespace std::chrono_literals;

namespace {
void check(bool ok, const std::string& message) {
    if (!ok) throw std::runtime_error(message);
}

template<class Function>
void rejected(Function fn, const std::string& reason = {}) {
    try {
        fn();
    } catch (const std::runtime_error& error) {
        check(std::string(error.what()).find(reason) != std::string::npos, error.what());
        return;
    }
    throw std::runtime_error("Expected request to fail: " + reason);
}

struct ProcessWitness {
    HANDLE handle;
    explicit ProcessWitness(const Json& start) {
        const DWORD id = start.at("pid").get<DWORD>();
        check(id != GetCurrentProcessId(), "Handler ran in host");
        handle = OpenProcess(SYNCHRONIZE, FALSE, id);
        check(handle != nullptr, "Cannot observe worker");
    }
    void exited() const {
        check(WaitForSingleObject(handle, 0) == WAIT_OBJECT_0, "Worker not reaped");
    }
    ~ProcessWitness() { CloseHandle(handle); }
};

int worker() {
    int calls = 0;
    return serve_worker([&](const std::string& command, const Json& payload) -> Json {
        ++calls;
        if (payload == "crash") ExitProcess(23);
        if (payload == "throw") throw std::runtime_error("injected handler failure");
        if (payload == "hang") Sleep(INFINITE);
        if (payload == "bad-exit") std::atexit([] { ExitProcess(24); });
        if (payload.contains("signal")) {
            const auto name = payload.at("signal").get<std::string>();
            HANDLE event = OpenEventA(EVENT_MODIFY_STATE, FALSE, name.c_str());
            check(event && SetEvent(event), "Failed to notify host");
            CloseHandle(event);
            Sleep(INFINITE);
        }
        if (payload.contains("inject")) {
            // Emit a forged response, then stop reading to exercise write timeout.
            Json msg = {{"protocolVersion", 1}, {"runId", "fault"}, {"seq", 2},
                        {"command", command}, {"ok", true}, {"result", "ack"}};
            msg.update(payload.at("inject"));
            std::cout << msg.dump() << '\n' << std::flush;
            Sleep(INFINITE);
        }
        return {{"calls", calls}, {"pid", GetCurrentProcessId()}, {"payload", payload}};
    });
}

void controls(const std::filesystem::path& exe) {
    WorkerProcess proc(exe, "作业-1", 5s);
    rejected([&] { proc.request(0, "start", nullptr); });
    rejected([&] { proc.request(1, "step", nullptr); });
    const auto start = proc.request(1, "start", {"data", 42});
    ProcessWitness witness(start);
    check(proc.request(1, "start", {"data", 42}) == start, "Start replay differs");
    rejected([&] { proc.request(1, "start", {"data", 43}); });
    rejected([&] { proc.request(1, "step", {"data", 42}); });
    rejected([&] { proc.request(3, "step", nullptr); });
    rejected([&] { proc.request(2, "start", nullptr); });
    rejected([&] { proc.request(2, "resume", nullptr); });
    const std::string data = std::string(256 * 1024, 'a') + "\n回传";
    const auto step = proc.request(2, "step", data);
    check(step.at("calls") == 2 && step.at("payload") == data, "Corrupt or duplicate step");
    check(proc.request(2, "step", data) == step, "Step replay differs");
    rejected([&] { proc.request(1, "start", {"data", 42}); });
    check(proc.request(3, "pause", nullptr).at("calls") == 3, "Pause failed");
    for (const auto* command : {"pause", "step", "finish", "unknown"})
        rejected([&] { proc.request(4, command, nullptr); });
    check(proc.request(4, "resume", nullptr).at("calls") == 4, "Resume failed");
    check(proc.request(5, "step", nullptr).at("calls") == 5, "No resumed step");
    const auto result = proc.request(6, "finish", nullptr);
    witness.exited();
    check(proc.request(6, "finish", nullptr) == result, "Finish replay differs");
    rejected([&] { proc.request(6, "finish", 1); });
    rejected([&] { proc.request(7, "cancel", nullptr); });

    WorkerProcess cancel(exe, "cancel-paused", 5s);
    ProcessWitness cancelled(cancel.request(1, "start", nullptr));
    cancel.request(2, "pause", nullptr);
    const auto end = cancel.request(3, "cancel", nullptr);
    cancelled.exited();
    check(end.at("calls") == 3 && cancel.request(3, "cancel", nullptr) == end,
          "Cancellation advanced the worker or was not replayable");
}

void faults(const std::filesystem::path& exe) {
    for (const auto* mode : {"crash", "throw", "bad-exit", "hang"}) {
        WorkerProcess proc(exe, "fault", 1500ms);
        ProcessWitness witness(proc.request(1, "start", nullptr));
        const std::string fault(mode);
        rejected([&] { proc.request(2, fault == "bad-exit" ? "finish" : "step", fault); },
                 fault == "throw" ? "injected handler failure" : fault == "hang" ? "timeout" : "");
        witness.exited();
        rejected([&] { proc.request(2, "step", nullptr); });
    }
    for (const auto& fields : {Json{{"protocolVersion", 2}}, Json{{"runId", "other"}},
                               Json{{"seq", 1}}, Json{{"seq", 2.0}}, Json{{"command", "cancel"}}}) {
        WorkerProcess proc(exe, "fault", 5s);
        ProcessWitness witness(proc.request(1, "start", nullptr));
        rejected([&] { proc.request(2, "step", {{"inject", fields}}); }, "envelope");
        witness.exited();
    }
    WorkerProcess blocked(exe, "fault", 1500ms);
    ProcessWitness witness(blocked.request(1, "start", nullptr));
    check(blocked.request(2, "step", {{"inject", Json::object()}}) == "ack", "Fault setup failed");
    rejected([&] { blocked.request(3, "step", std::string(512 * 1024, 'b')); }, "timeout");
    witness.exited();
}

void interrupt(const std::filesystem::path& exe) {
    WorkerProcess proc(exe, "interrupt", 15s);
    ProcessWitness witness(proc.request(1, "start", nullptr));
    const auto name = "Local\\ddea-test-" + std::to_string(GetCurrentProcessId());
    HANDLE event = CreateEventA(nullptr, TRUE, FALSE, name.c_str());
    check(event != nullptr, "Event creation failed");
    bool entered = false;
    std::jthread stopper([&] {
        entered = WaitForSingleObject(event, 5000) == WAIT_OBJECT_0;
        proc.terminate();
    });
    const auto before = std::chrono::steady_clock::now();
    rejected([&] { proc.request(2, "step", {{"signal", name}}); });
    stopper.join();
    CloseHandle(event);
    check(entered && std::chrono::steady_clock::now() - before < 10s, "External stop did not interrupt handler");
    proc.terminate();
    witness.exited();
}
} // namespace

int main(int argc, char** argv) {
    if (argc == 2 && std::string(argv[1]) == "--worker") return worker();
    try {
        std::wstring path(32768, L'\0');
        const auto length = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
        check(length && length < path.size(), "Cannot locate test executable");
        path.resize(length);
        controls(path);
        faults(path);
        interrupt(path);
        std::cout << "Worker process tests passed\n";
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
