#include <ddea/platform/process.hpp>
#include <ddea/platform/trust.hpp>

#define NOMINMAX
#include <windows.h>

#include <bit>
#include <cstddef>
#include <fstream>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string_view>
#include <type_traits>

#include "abi.h"
#include "templates.hpp"

using namespace ddea::platform;
using namespace std::chrono_literals;
namespace fs = std::filesystem;

namespace {
using Handle = std::unique_ptr<void, decltype(&CloseHandle)>;
using Module = std::unique_ptr<std::remove_pointer_t<HMODULE>, decltype(&FreeLibrary)>;

void require(bool ok, const std::string& message) {
    if (!ok) throw std::runtime_error(message);
}

template<class F>
void rejected(F action, std::string_view reason) {
    try {
        action();
    } catch (const std::runtime_error& e) {
        require(std::string_view(e.what()).find(reason) != std::string_view::npos, e.what());
        return;
    }
    throw std::runtime_error("Expected rejection: " + std::string(reason));
}

fs::path executable() {
    std::wstring path(32768, L'\0');
    const auto size = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
    require(size && size < path.size(), "Cannot locate test executable");
    path.resize(size);
    return path;
}

fs::path scratch(DWORD pid) {
    return executable().parent_path() / ("fixture-" + std::to_string(pid));
}

Handle pin(const fs::path& path) {
    HANDLE file = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                              FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    require(file != INVALID_HANDLE_VALUE, "Cannot pin fixture file");
    return Handle(file, CloseHandle);
}

// Compare with the embedded bytes *after* denying writes/deletes. Keep each
// read handle open through approval, compilation and loading of this variant.
Handle stage_file(const fs::path& path, const std::string& bytes) {
    fs::remove(path);
    Handle output(CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_NEW,
                              FILE_ATTRIBUTE_NORMAL, nullptr), CloseHandle);
    DWORD count{};
    require(output.get() != INVALID_HANDLE_VALUE &&
            WriteFile(output.get(), bytes.data(), static_cast<DWORD>(bytes.size()), &count, nullptr) &&
            count == bytes.size(), "Cannot stage fixture");
    output.reset();
    auto file = pin(path);
    std::string actual(bytes.size() + 1, '\0');
    require(ReadFile(file.get(), actual.data(), static_cast<DWORD>(actual.size()), &count, nullptr) &&
            std::string_view(actual.data(), count) == bytes, "Staged fixture differs from template");
    return file;
}

void verify_tools() {
    Diagnostics errors;
    const Json files = Json::array({{{"relativePath", "cl.exe"}, {"sha256", compiler_hash}},
                                    {{"relativePath", "link.exe"}, {"sha256", linker_hash}}});
    lock_project({fs::path(tools) / "tools.ddea", {{"resources", files}}}, errors);
    require(errors.empty(), "Configured MSVC binaries changed");
}

// Only the worker reaches this code. No shell, project flags, inherited option
// overrides, system includes, default libraries or handles to the host pipes.
void compile(const fs::path& root, const BuildInputs& inputs) {
    const auto compiler = fs::path(tools) / "cl.exe";
    std::wstring command = L"\"" + compiler.native() + L"\"";
    for (const auto& flag : inputs.options) command += L" " + std::wstring(flag.begin(), flag.end());
    for (auto key : {L"CL", L"_CL_", L"LINK", L"_LINK_", L"LIB", L"LIBPATH", L"INCLUDE"})
        SetEnvironmentVariableW(key, nullptr);
    require(SetEnvironmentVariableW(L"PATH", tools), "Cannot restrict tool path");
    STARTUPINFOW startup{sizeof(STARTUPINFOW)};
    PROCESS_INFORMATION info{};
    require(CreateProcessW(compiler.c_str(), command.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW,
                           nullptr, root.c_str(), &startup, &info), "Cannot start pinned MSVC");
    Handle process(info.hProcess, CloseHandle), thread(info.hThread, CloseHandle);
    if (WaitForSingleObject(process.get(), 20000) != WAIT_OBJECT_0) {
        TerminateProcess(process.get(), ERROR_TIMEOUT);
        WaitForSingleObject(process.get(), INFINITE);
        throw std::runtime_error("Compiler timeout");
    }
    DWORD status{};
    require(GetExitCodeProcess(process.get(), &status) && !status, "Fixture compilation failed");
}

Step bind_step(HMODULE dll) {
    const auto* abi = reinterpret_cast<const Descriptor*>(GetProcAddress(dll, "ddea_descriptor"));
    require(abi != nullptr, "PI1/fixture.dll: missing descriptor");
    const Descriptor expected{ABI_VERSION, ABI_MACHINE, ABI_CDECL, ABI_INT32, sizeof(int),
        sizeof(Input), sizeof(Output), sizeof(Params), sizeof(State), alignof(State), offsetof(State, count)};
#define CHECK_ABI(field) require(abi->field == expected.field, "PI1/fixture.dll: ABI " #field)
    CHECK_ABI(version);
    CHECK_ABI(machine);
    CHECK_ABI(convention);
    CHECK_ABI(type);
    CHECK_ABI(width);
    CHECK_ABI(input_size);
    CHECK_ABI(output_size);
    CHECK_ABI(params_size);
    CHECK_ABI(state_size);
    CHECK_ABI(state_alignment);
    CHECK_ABI(count_offset);
#undef CHECK_ABI
    const auto step = GetProcAddress(dll, "ddea_step");
    require(step != nullptr, "PI1/fixture.dll: missing ddea_step");
    return std::bit_cast<Step>(step);
}

struct Fixture {
    const fs::path root = scratch(GetCurrentProcessId());
    const BuildInputs inputs{{"fixture.c"}, {"block.h", "gain.h"}, "abi.h",
        std::string(compiler_version) + ":" + compiler_hash + ":" + linker_hash, architecture,
        {"/nologo", "/TC", "/X", "/LD", "/Od", "/Z7", "/Zl", "fixture.c", "/link", "/NOENTRY",
         "/NODEFAULTLIB", "/DEBUG:FULL", "/INCREMENTAL:NO", "/PDB:fixture.pdb", "/OUT:fixture.dll"}};
    TrustGate builder, loader;
    std::string cached_key, cached_artifact;
    std::vector<Handle> pins;
    unsigned builds{};

    void stage(bool gain2, bool version = false, bool layout = false, bool missing = false) {
        pins.clear();
        pins.push_back(stage_file(root / "fixture.c", source));
        pins.push_back(stage_file(root / "abi.h", generated));
        const auto block = "#include \"gain.h\"\n#define BAD_VERSION " + std::to_string(version) +
            "\n#define BAD_LAYOUT " + std::to_string(layout) + "\n#define MISSING_STEP " + std::to_string(missing) + "\n";
        pins.push_back(stage_file(root / "block.h", block));
        pins.push_back(stage_file(root / "gain.h", gain2 ? "#define GAIN 2\n" : "#define GAIN 1\n"));
    }

    void approve() {
        Diagnostics errors;
        builder = TrustGate::approve_fixture(root, inputs, NativeAction::build, errors);
        loader = TrustGate::approve_fixture(root, inputs, NativeAction::load, errors);
        require(errors.empty(), "Fixture approval failed");
    }

    void authorize(NativeAction action) const {
        verify_tools();
        Diagnostics errors;
        const auto& gate = action == NativeAction::build ? builder : loader;
        require(gate.authorize(root, inputs, action, NativeBoundary::fixture_worker, errors), "Approval expired");
    }

    std::string artifact() const {
        Diagnostics errors;
        const Json files = Json::array({{{"relativePath", "fixture.dll"}}, {{"relativePath", "fixture.pdb"}}});
        auto snapshot = lock_project({root / "output.ddea", {{"resources", files}}}, errors);
        require(errors.empty(), "Invalid build artifacts");
        return snapshot.digest;
    }

    void build() {
        authorize(NativeAction::build);
        Diagnostics errors;
        const auto key = build_cache_key(root, inputs, errors);
        require(!key.empty(), "Missing cache key");
        if (key == cached_key) {
            require(artifact() == cached_artifact, "Stale cached artifact");
            return;
        }
        for (auto name : {"fixture.dll", "fixture.pdb"}) fs::remove(root / name);
        compile(root, inputs);
        std::ifstream pdb(root / "fixture.pdb", std::ios::binary);
        char signature[24]{};
        pdb.read(signature, sizeof signature);
        require(pdb && std::string_view(signature, sizeof signature).starts_with("Microsoft C/C++ MSF 7.00"),
                "Missing debug symbols");
        cached_artifact = artifact();
        cached_key = key;
        ++builds;
    }

    void run(int gain, bool crash = false) const {
        authorize(NativeAction::load);
        Diagnostics errors;
        const auto dll = root / "fixture.dll";
        const auto guard = pin(dll);
        require(!cached_key.empty() && build_cache_key(root, inputs, errors) == cached_key &&
                artifact() == cached_artifact, "Stale cached artifact");
        Module module(LoadLibraryExW(dll.c_str(), nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32), FreeLibrary);
        require(module != nullptr, "Cannot load fixture.dll");
        const auto step = bind_step(module.get());
        State a{}, b{};
        const Params params{3};
        const Input input{2};
        Output out{};
        step(0, 1, crash ? nullptr : &input, &out, &a, &params);
        step(1, 1, &input, &out, &a, &params);
        require(out.result == 12 * gain && a.count == 2, "Wrong instance A result");
        step(0, 1, &input, &out, &b, &params);
        require(out.result == 6 * gain && b.count == 1 && a.sum == 12 * gain, "Instance state leaked");
    }
};

void exercise(bool crash) {
    Fixture fixture;
    fixture.stage(false);
    fixture.approve();
    fixture.build();
    fixture.run(1, crash);
    fixture.build();
    fixture.run(1);
    require(fixture.builds == 1, "Cache miss for identical build");
    std::ofstream(fixture.root / "fixture.dll", std::ios::binary | std::ios::app) << 'X';
    rejected([&] { fixture.run(1); }, "Stale cached artifact");
    rejected([&] { fixture.build(); }, "Stale cached artifact");
    fixture.stage(true); // only the indirect gain.h changes
    rejected([&] { fixture.build(); }, "Approval expired");
    rejected([&] { fixture.run(1); }, "Approval expired");
    fixture.approve();
    fixture.build();
    fixture.run(2);
    require(fixture.builds == 2, "Indirect header change did not rebuild");
    for (int defect = 0; defect != 3; ++defect) {
        fixture.stage(true, defect == 0, defect == 1, defect == 2);
        fixture.approve();
        fixture.build();
        rejected([&] { fixture.run(2); }, defect == 0 ? "ABI version" :
                 defect == 1 ? "ABI count_offset" : "missing ddea_step");
    }
}

int worker() {
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    return serve_worker([](const std::string& command, const Json& payload) -> Json {
        if (command == "start" && payload.is_null()) {
            require(fs::create_directory(scratch(GetCurrentProcessId())), "Cannot isolate fixture directory");
            return GetCurrentProcessId();
        }
        if (command == "step" && (payload == "suite" || payload == "crash")) {
            exercise(payload == "crash");
            return true;
        }
        require(command == "finish" && payload.is_null(), "Unexpected fixture command");
        return nullptr;
    });
}

void test(bool crash) {
    WorkerProcess child(executable(), "native", 60s);
    const auto pid = child.request(1, "start", nullptr).get<DWORD>();
    require(pid != GetCurrentProcessId(), "Native workload ran in host");
    struct Cleanup {
        fs::path root;
        ~Cleanup() { std::error_code ec; fs::remove_all(root, ec); }
    } cleanup{scratch(pid)};
    if (crash) {
        Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid), CloseHandle);
        require(process != nullptr, "Cannot observe worker exit");
        rejected([&] { child.request(2, "step", "crash"); }, "Worker");
        DWORD status{};
        require(GetExitCodeProcess(process.get(), &status) && status == EXCEPTION_ACCESS_VIOLATION,
                "Expected access violation inside the worker DLL");
    } else {
        require(child.request(2, "step", "suite") == true, "Native tests failed");
        child.request(3, "finish", nullptr);
    }
}
} // namespace

int main(int argc, char** argv) try {
    if (argc == 2 && std::string_view(argv[1]) == "--worker") return worker();
    test(false);
    test(true);
    std::cout << "Native fixture, ABI, cache, PDB and crash isolation passed\n";
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
