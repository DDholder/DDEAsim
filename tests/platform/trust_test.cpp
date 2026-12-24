#include <ddea/platform/trust.hpp>

#include <fstream>
#include <iostream>
#include <random>
#include <stdexcept>
#include <utility>

using namespace ddea::platform;
namespace fs = std::filesystem;

namespace {
void check(bool passed, const std::string& message) {
    if (!passed) throw std::runtime_error(message);
}

void builtins() {
    const auto fixtures = fs::path(__FILE__).parent_path() / "fixtures";
    Diagnostics errors;
    for (const auto* file : {"pi.ddea", "buck.ddec"}) {
        const auto snapshot = prepare_project(fixtures / file, errors);
        check(errors.empty() && authorize_builtin(snapshot, errors), std::string("Denied ") + file);
    }
    const auto reject = [&](const char* path, Json value, const char* expected) {
        Diagnostics diagnostics;
        auto project = read_project(fixtures / "buck.ddec", diagnostics);
        project.document[Json::json_pointer(path)] = std::move(value);
        validate_project(project, diagnostics);
        const auto locked = lock_project(project, diagnostics);
        check(diagnostics.empty(), "Project must remain inspectable");
        const auto replay = verify_snapshot(encode_snapshot(locked), fixtures, diagnostics);
        check(diagnostics.empty() && !authorize_builtin(replay, diagnostics) && diagnostics.size() == 1 &&
              diagnostics.front().code == "trust.denied" && diagnostics.front().pointer == expected,
              std::string("Expected denial at ") + expected);
    };
    reject("/buildCommand", "ignored", "/buildCommand");
    reject("/authorized", true, "/authorized");
    reject("/components/0/type", "C-Block", "/components/0/type");
    reject("/components/1/dll", "unknown.dll", "/components/1/dll");
    reject("/experiment/workload/trust", true, "/experiment/workload/trust");
    reject("/experiment/workload/samples/0", {{"command", "ignored"}}, "/experiment/workload/samples");
    reject("/experiment/workload/mode", "native", "/experiment/workload/mode");
    reject("/experiment/workload", {{"kind", "buck-g1"}}, "/experiment/workload/mode");
    reject("/experiment/workload", {{"kind", "buck-g1"}, {"mode", "user.dll"}}, "/experiment/workload/mode");
    reject("/experiment/workload", {{"kind", "buck-g1"}, {"mode", "native"}, {"dll", "user.dll"}},
           "/experiment/workload/dll");
    reject("/experiment/workload", {{"kind", "buck-g1"}, {"mode", "pi"}, {"samples", Json::array()}},
           "/experiment/workload/samples");
    reject("/resources/0/restricted", true, "/resources/0");
    reject("/a~1b~0c", true, "/a~1b~0c");

    auto buck = read_project(fixtures / "buck.ddec", errors);
    for (const auto* mode : {"open", "pi", "hardware", "native", "native-hardware"}) {
        buck.document["experiment"]["workload"] = {{"kind", "buck-g1"}, {"mode", mode}};
        check(authorize_builtin(lock_project(buck, errors), errors), "Denied a built-in Buck mode");
    }
    buck.document["resources"][0]["restricted"] = true;
    check(!authorize_builtin(lock_project(buck, errors), errors) && errors.at(0).pointer == "/resources/0",
          "Restricted model accepted in Buck mode");
    errors.clear();
    auto pi = read_project(fixtures / "pi.ddea", errors);
    pi.document["experiment"]["workload"] = {{"kind", "buck-g1"}, {"mode", "pi"}};
    check(!authorize_builtin(lock_project(pi, errors), errors) && errors.at(0).pointer == "/experiment/workload/kind",
          "Control model accepted as a Buck circuit");
}

struct Scratch {
    fs::path root = fs::current_path() / ("ddea-trust-" + std::to_string(std::random_device{}()));
    Scratch() { check(fs::create_directory(root), "Cannot create fixture directory"); }
    ~Scratch() { std::error_code ec; fs::remove_all(root, ec); }
};

void write(const fs::path& file, const std::string& text) {
    std::ofstream output(file, std::ios::binary);
    output << text;
    output.close();
    check(output.good(), "Failed to write test fixture");
}

void fixture_grants(const fs::path& root) {
    const BuildInputs inputs{{"step.c"}, {"outer.h", "inner.h"}, "abi.h", "MSVC 19.44", "x64", {"/Od", "/Zi"}};
    const std::pair<const char*, const char*> files[]{
        {"step.c", "#include \"outer.h\"\n#include \"abi.h\"\nint step(void){return GAIN;}\n"},
        {"outer.h", "#include \"inner.h\"\n"}, {"inner.h", "#define GAIN 7\n"}, {"abi.h", "int step(void);\n"}
    };
    for (const auto& [name, text] : files) write(root / name, text);
    Diagnostics errors;
    const auto key = build_cache_key(root, inputs, errors);
    // Independently computed using Python hashlib, sorted compact JSON and LF bytes.
    check(errors.empty() && key == "1fd1bc14c1b7cac38621dfb390c567256cf7ed11db59476097ddb8e1e45b9020",
          "Unexpected fixture SHA-256");
    auto reordered = inputs;
    std::swap(reordered.headers[0], reordered.headers[1]);
    check(build_cache_key(root, reordered, errors) == key, "Header traversal order changed identity");

    constexpr auto worker = NativeBoundary::fixture_worker;
    constexpr auto build = NativeAction::build;
    constexpr auto load = NativeAction::load;
    const auto build_gate = TrustGate::approve_fixture(root, inputs, build, errors);
    const auto load_gate = TrustGate::approve_fixture(root, inputs, load, errors);
    check(errors.empty() && build_gate.authorize(root, inputs, build, worker, errors) &&
          load_gate.authorize(root, inputs, load, worker, errors), "Exact fixture grant denied");
    const auto deny = [&](const TrustGate& gate, const BuildInputs& request, NativeAction action,
                          NativeBoundary boundary) {
        Diagnostics diagnostics;
        check(!gate.authorize(root, request, action, boundary, diagnostics) && diagnostics.size() == 1 &&
              diagnostics.front().code == "trust.denied", "Unexpected native authorization");
    };
    deny({}, inputs, build, worker);
    deny(build_gate, inputs, load, worker);
    deny(load_gate, inputs, build, worker);
    deny(load_gate, inputs, load, NativeBoundary::unavailable);
    const auto copy = root / "other";
    fs::create_directory(copy);
    for (const auto& [name, text] : files) write(copy / name, text);
    check(build_cache_key(copy, inputs, errors) == key, "Cache identity depends on absolute path");
    check(!load_gate.authorize(copy, inputs, load, worker, errors) && errors.size() == 1 &&
          errors.front().code == "trust.denied", "Approval escaped its fixture directory");
    errors.clear();

    const auto invalidated = [&](const BuildInputs& changed) {
        const auto current = build_cache_key(root, changed, errors);
        check(!current.empty() && current != key, "Changed build reused the same key");
        deny(build_gate, changed, build, worker);
        deny(load_gate, changed, load, worker);
    };
    for (const auto& [name, text] : files) {
        const auto path = root / name;
        const auto timestamp = fs::last_write_time(path);
        auto changed = std::string(text);
        changed[changed.size() - 2] = '8';
        write(path, changed);
        fs::last_write_time(path, timestamp);
        invalidated(inputs); // includes indirect header, even with unchanged size and timestamp
        write(path, text);
        check(build_cache_key(root, inputs, errors) == key, "Restored content did not restore key");
    }
    auto changed = inputs;
    changed.toolchain = "MSVC 19.45";
    invalidated(changed);
    changed = inputs;
    changed.architecture = "arm64";
    invalidated(changed);
    changed = inputs;
    std::swap(changed.options[0], changed.options[1]);
    invalidated(changed);
    changed.options = {"/Od /Zi"};
    invalidated(changed);
    changed = inputs;
    changed.headers[1] = "../inner.h";
    check(build_cache_key(root, changed, errors).empty() && errors.size() == 1 &&
          errors.front().code == "resource.path", "Path escape accepted");
    errors.clear();
    fs::remove(root / "inner.h");
    check(!load_gate.authorize(root, inputs, load, worker, errors) && errors.size() == 1 &&
          errors.front().code == "resource.missing", "Missing indirect header accepted");
    errors.clear();
    const auto failed = TrustGate::approve_fixture(root, inputs, build, errors);
    check(!errors.empty(), "Approval of incomplete inputs succeeded");
    write(root / "inner.h", "#define GAIN 7\n");
    deny(failed, inputs, build, worker);
}
} // namespace

int main() try {
    builtins();
    Scratch scratch;
    fixture_grants(scratch.root);
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
