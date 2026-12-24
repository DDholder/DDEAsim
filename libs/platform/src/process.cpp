#include <ddea/platform/process.hpp>

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <algorithm>
#include <iostream>
#include <random>
#include <stdexcept>
#include <utility>
#include <vector>

namespace ddea::platform {
namespace {
using Clock = std::chrono::steady_clock;
constexpr unsigned version = 1;
constexpr std::size_t max_line = 64 * 1024 * 1024;

Json envelope(const std::string& run, std::uint64_t seq, const std::string& command) {
    return {{"protocolVersion", version}, {"runId", run}, {"seq", seq}, {"command", command}};
}

bool valid_header(const Json& msg) {
    return msg.is_object() && msg.at("protocolVersion").is_number_unsigned() &&
           msg.at("protocolVersion") == version && msg.at("runId").is_string() &&
           msg.at("runId") != "" && msg.at("seq").is_number_unsigned() &&
           msg.at("command").is_string();
}

bool terminal(const std::string& command) { return command == "finish" || command == "cancel"; }

enum class State { ready, running, paused };

bool allowed(State state, const std::string& command) {
    if (state == State::ready) return command == "start";
    if (command == "cancel") return true;
    if (state == State::paused) return command == "resume";
    return command == "step" || command == "pause" || command == "finish";
}

bool reply(const Json& message) {
    const auto line = message.dump();
    if (line.size() > max_line) return false;
    return static_cast<bool>(std::cout << line << '\n' << std::flush);
}

[[noreturn]] void win_error(const char* operation) {
    const auto code = GetLastError();
    throw std::runtime_error(std::string(operation) + " failed (Win32 " + std::to_string(code) + ")");
}

struct Handle {
    HANDLE value = nullptr;
    Handle() = default;
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
    ~Handle() { if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value); }
    void init(HANDLE h, const char* operation) {
        if (!h || h == INVALID_HANDLE_VALUE) win_error(operation);
        value = h;
    }
};

// Only the host ends are overlapped. A deadline must cover blocked writes too,
// e.g. a stopped worker which no longer reads a large request from stdin.
void make_pipe(Handle& host, Handle& child, bool to_worker, SECURITY_ATTRIBUTES& inherit) {
    std::random_device random;
    const auto name = L"\\\\.\\pipe\\ddea-" + std::to_wstring(GetCurrentProcessId()) + L"-" +
                      std::to_wstring(random()) + L"-" + std::to_wstring(random());
    host.init(CreateNamedPipeW(name.c_str(), FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE |
                  (to_worker ? PIPE_ACCESS_OUTBOUND : PIPE_ACCESS_INBOUND),
                  PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, 1, 65536, 65536, 0, nullptr),
              "CreateNamedPipe");
    child.init(CreateFileW(name.c_str(), to_worker ? GENERIC_READ : GENERIC_WRITE,
                           0, &inherit, OPEN_EXISTING, 0, nullptr), "Connect worker pipe");
}

struct Attributes {
    std::vector<unsigned char> storage;
    LPPROC_THREAD_ATTRIBUTE_LIST list = nullptr;
    Attributes() {
        SIZE_T bytes = 0;
        InitializeProcThreadAttributeList(nullptr, 1, 0, &bytes);
        storage.resize(bytes);
        list = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.data());
        if (!InitializeProcThreadAttributeList(list, 1, 0, &bytes)) win_error("Initialize worker attributes");
    }
    ~Attributes() { DeleteProcThreadAttributeList(list); }
};

void launch(const std::filesystem::path& executable, Handle& input, Handle& output, Handle& process) {
    SECURITY_ATTRIBUTES inherit{sizeof(SECURITY_ATTRIBUTES), nullptr, TRUE};
    Handle in, out, err, thread;
    make_pipe(input, in, true, inherit);
    make_pipe(output, out, false, inherit);
    err.init(CreateFileW(L"NUL", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                         &inherit, OPEN_EXISTING, 0, nullptr), "Open worker stderr");
    // Never inherit other runs' pipe ends or unrelated handles from the host.
    Attributes attributes;
    HANDLE handles[] = {in.value, out.value, err.value};
    if (!UpdateProcThreadAttribute(attributes.list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                   handles, sizeof(handles), nullptr, nullptr)) win_error("Set worker handles");
    STARTUPINFOEXW startup{};
    startup.StartupInfo.cb = sizeof(startup);
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = in.value;
    startup.StartupInfo.hStdOutput = out.value;
    startup.StartupInfo.hStdError = err.value;
    startup.lpAttributeList = attributes.list;
    PROCESS_INFORMATION info{};
    const auto path = std::filesystem::absolute(executable);
    auto args = L"\"" + path.native() + L"\" --worker";
    if (!CreateProcessW(path.c_str(), args.data(), nullptr, nullptr, TRUE,
                        EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW, nullptr, nullptr,
                        &startup.StartupInfo, &info)) win_error("Create worker");
    process.value = info.hProcess;
    thread.value = info.hThread;
}

DWORD remaining(Clock::time_point deadline) {
    const auto ms = std::chrono::ceil<std::chrono::milliseconds>(deadline - Clock::now()).count();
    return static_cast<DWORD>(std::clamp<std::int64_t>(ms, 0, INFINITE - 1));
}
} // namespace

struct WorkerProcess::Impl {
    std::string run;
    std::chrono::milliseconds timeout;
    Handle process, input, output, event, stopped;
    std::string final_request;
    Json final_result;

    Impl(const std::filesystem::path& executable, std::string id, std::chrono::milliseconds limit)
        : run(std::move(id)), timeout(limit) {
        if (run.empty() || limit.count() <= 0 || limit.count() >= INFINITE)
            throw std::runtime_error("Invalid worker run ID or timeout");
        event.init(CreateEventW(nullptr, TRUE, FALSE, nullptr), "Create worker I/O event");
        stopped.init(CreateEventW(nullptr, TRUE, FALSE, nullptr), "Create worker stop event");
        launch(executable, input, output, process);
    }

    // Handles stay valid until destruction, even when an external thread calls
    // stop while the request thread is waiting for I/O or the terminal exit.
    void stop() noexcept {
        SetEvent(stopped.value);
        if (WaitForSingleObject(process.value, 0) == WAIT_TIMEOUT) {
            TerminateProcess(process.value, ERROR_CANCELLED);
            WaitForSingleObject(process.value, INFINITE);
        }
    }
    ~Impl() { stop(); }

    DWORD transfer(bool write, char* bytes, DWORD size, Clock::time_point deadline) {
        if (!remaining(deadline)) throw std::runtime_error("Worker timeout");
        HANDLE pipe = write ? input.value : output.value;
        OVERLAPPED op{};
        op.hEvent = event.value;
        DWORD count = 0;
        BOOL done = write ? WriteFile(pipe, bytes, size, &count, &op)
                          : ReadFile(pipe, bytes, size, &count, &op);
        if (!done) {
            if (GetLastError() != ERROR_IO_PENDING) win_error("Worker pipe I/O");
            HANDLE waits[] = {stopped.value, event.value};
            const auto status = WaitForMultipleObjects(2, waits, FALSE, remaining(deadline));
            if (status != WAIT_OBJECT_0 + 1) {
                CancelIoEx(pipe, &op);
                GetOverlappedResult(pipe, &op, &count, TRUE); // drain before freeing op or bytes
                throw std::runtime_error(status == WAIT_TIMEOUT ? "Worker timeout" : "Worker terminated");
            }
            if (!GetOverlappedResult(pipe, &op, &count, FALSE)) win_error("Worker pipe I/O");
        }
        if (!count) throw std::runtime_error("Worker closed the pipe");
        return count;
    }

    Json exchange(std::string& line, Clock::time_point deadline) {
        line.push_back('\n');
        for (std::size_t pos = 0; pos < line.size();)
            pos += transfer(true, line.data() + pos, static_cast<DWORD>(line.size() - pos), deadline);
        line.pop_back();
        std::string response;
        char buffer[16384];
        while (response.size() <= max_line) {
            const DWORD count = transfer(false, buffer, sizeof(buffer), deadline);
            response.append(buffer, count);
            const auto end = response.find('\n', response.size() - count);
            if (end == std::string::npos) continue;
            if (end + 1 != response.size() || end > max_line + 1) break;
            return Json::parse(response);
        }
        throw std::runtime_error("Invalid worker response framing");
    }

    Json call(std::uint64_t seq, const std::string& command, const Json& payload) {
        auto request = envelope(run, seq, command);
        request["payload"] = payload;
        auto line = request.dump();
        if (line.size() > max_line) throw std::runtime_error("Worker request too large");
        if (!final_request.empty()) {
            if (line == final_request) return final_result;
            throw std::runtime_error("Worker already finished");
        }
        const auto deadline = Clock::now() + timeout;
        Json response;
        try {
            response = exchange(line, deadline);
            if (!valid_header(response) || response.at("runId") != run || response.at("seq") != seq ||
                response.at("command") != command || !response.at("ok").is_boolean())
                throw std::runtime_error("Invalid worker response envelope");
            if (response.at("ok") == true) {
                Json result = std::move(response.at("result"));
                if (terminal(command)) {
                    const auto status = WaitForSingleObject(process.value, remaining(deadline));
                    if (status == WAIT_TIMEOUT) throw std::runtime_error("Worker exit timeout");
                    DWORD code = 0;
                    if (status != WAIT_OBJECT_0 || !GetExitCodeProcess(process.value, &code) || code)
                        throw std::runtime_error("Abnormal worker exit");
                    final_request = std::move(line);
                    final_result = result;
                }
                return result;
            }
            if (!response.at("error").is_string() || response.at("fatal").get<bool>())
                throw std::runtime_error("Worker failure: " + response.at("error").get<std::string>());
        } catch (const std::exception& error) {
            stop();
            throw std::runtime_error(error.what());
        }
        throw std::runtime_error("Worker rejected request: " + response.at("error").get<std::string>());
    }
};

WorkerProcess::WorkerProcess(const std::filesystem::path& executable, std::string run_id,
                             std::chrono::milliseconds timeout)
    : impl_(std::make_unique<Impl>(executable, std::move(run_id), timeout)) {
    request(0, "hello", nullptr);
}
WorkerProcess::~WorkerProcess() = default;
void WorkerProcess::terminate() noexcept { impl_->stop(); }

Json WorkerProcess::request(std::uint64_t seq, const std::string& command, const Json& payload) {
    try {
        return impl_->call(seq, command, payload);
    } catch (const Json::exception& error) {
        throw std::runtime_error(error.what());
    }
}

int serve_worker(std::function<Json(const std::string&, const Json&)> handler) {
    try {
        std::string run, previous, line;
        Json cached;
        State state = State::ready;
        std::uint64_t last = 0;
        while (std::getline(std::cin, line) && !std::cin.eof() && line.size() <= max_line) {
            const auto msg = Json::parse(line);
            if (!valid_header(msg) || !msg.contains("payload") || msg.size() != 5) return 1;
            const auto seq = msg.at("seq").get<std::uint64_t>();
            const auto command = msg.at("command").get<std::string>();
            if (run.empty()) {
                if (seq != 0 || command != "hello" || !msg.at("payload").is_null()) return 1;
                run = msg.at("runId").get<std::string>();
                auto hello = envelope(run, 0, command);
                hello.update({{"ok", true}, {"result", nullptr}});
                if (!reply(hello)) return 1;
                continue;
            }
            if (msg.at("runId") != run) return 1;
            auto response = envelope(run, seq, command);
            if (last && seq == last && msg.dump() == previous) {
                if (!reply(cached)) return 1;
                continue;
            }
            if (seq == 0 || seq != last + 1 || !allowed(state, command)) {
                response.update({{"ok", false}, {"fatal", false},
                                 {"error", seq == 0 || seq != last + 1 ? "invalid sequence or replay" : "invalid state or command"}});
                if (!reply(response)) return 1;
                continue;
            }
            try {
                response["result"] = handler(command, msg.at("payload"));
            } catch (const std::exception& error) {
                response.update({{"ok", false}, {"fatal", true}, {"error", error.what()}});
                reply(response);
                return 1;
            } catch (...) {
                response.update({{"ok", false}, {"fatal", true}, {"error", "unknown handler exception"}});
                reply(response);
                return 1;
            }
            response["ok"] = true;
            if (!reply(response)) return 1;
            if (terminal(command)) return 0;
            state = command == "pause" ? State::paused : State::running;
            last = seq;
            previous = msg.dump();
            cached = std::move(response);
        }
    } catch (const Json::exception&) {
        // No trustworthy envelope for a malformed frame. Never dispatch it.
        return 1;
    }
    return 1;
}
} // namespace ddea::platform
