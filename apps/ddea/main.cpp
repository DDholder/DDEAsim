#include "start.hpp"
#include <ddea/platform/recorder.hpp>
#include <ddea/platform/trust.hpp>
#ifdef _WIN32
#define NOMINMAX
#include <windows.h>
#include <ddea/platform/record.hpp>
#endif

#include <fstream>
#include <iostream>
#include <random>

namespace {
namespace fs = std::filesystem;
using namespace ddea::platform;
using ddea::cli::local_root;

std::string utf8(const fs::path& path) {
    const auto bytes = path.generic_u8string();
    return {bytes.begin(), bytes.end()};
}

void print(const Json& result) {
    std::cout << result.dump(-1, ' ', false, Json::error_handler_t::replace) << '\n';
}

int fail(int status, const fs::path& file, const Diagnostics& errors) {
    Json items = Json::array();
    for (const auto& e : errors) {
        items.push_back({{"code", e.code}, {"pointer", e.pointer}, {"message", e.message}});
    }
    print({{"ok", false}, {"source", utf8(file)}, {"diagnostics", items}});
    return status;
}

std::string new_run_id() {
    std::random_device random;
    std::uniform_int_distribution<int> nibble(0, 15);
    std::string id(32, '0');
    for (auto& digit : id) digit = "0123456789abcdef"[nibble(random)];
    return id;
}

void write_json(const fs::path& file, const Json& value) {
    std::ofstream stream;
    stream.exceptions(std::ios::badbit | std::ios::failbit);
    stream.open(file, std::ios::binary);
    stream << value.dump(2) << '\n';
    stream.close();
}

#ifdef _WIN32
fs::path worker_path() {
    std::wstring name(32768, L'\0');
    const auto length = GetModuleFileNameW(nullptr, name.data(), static_cast<DWORD>(name.size()));
    if (!length || length >= name.size()) throw std::runtime_error("Cannot locate installation");
    name.resize(length);
    return fs::path(name).parent_path() / "ddea_worker.exe";
}

int execute(const Snapshot& snapshot, const fs::path& root, const fs::path& out,
            const fs::path& source, const std::vector<Json>* expected = nullptr) {
    Diagnostics errors;
    if (!authorize_builtin(snapshot, errors)) return fail(5, source, errors);
    if (!snapshot.model.contains("experiment") || !snapshot.model.at("experiment").contains("workload")) {
        return fail(5, source, {{"workload.unsupported", "/experiment/workload", "No workload declared"}});
    }
    const auto& work = snapshot.model.at("experiment").at("workload");
    const bool buck = work.contains("kind") && work.at("kind") == "buck-g1";
#ifndef DDEA_G1
    if (buck) return fail(5, source, {{"workload.unsupported", "/experiment/workload/kind", "Buck G1 is not built"}});
#endif
    const auto original = expected ? source : fs::path{};
    if (!original.empty()) {
        // Compare filesystem identities, including aliases and case differences.
        for (auto p = fs::canonical(fs::absolute(out).parent_path()); ; p = p.parent_path()) {
            if (fs::equivalent(p, original)) {
                return fail(4, out, {{"output.conflict", "", "Cannot write inside the original record"}});
            }
            if (p == p.root_path()) break;
        }
    }
    if (!fs::create_directory(out)) {
        return fail(4, out, {{"output.conflict", "", "Output directory already exists"}});
    }
    const auto id = new_run_id();
    fs::create_directory(out / "snapshot");
    const auto frozen = encode_snapshot(snapshot);
    write_json(out / "snapshot" / "input.json", frozen);
    RunResult terminal;
    Json info;
    std::vector<std::string> transitions;
    try {
        RunSession run(worker_path(), id, out, std::chrono::seconds(10));
        if (buck) {
            run.start({{"format", ddea::cli::buck_start}, {"snapshot", frozen}, {"projectRoot", utf8(root)}});
        } else {
            run.start(snapshot.model);
        }
        info = run.started();
        while (run.result().status.empty() && run.result().last_seen < info.at("steps").get<std::uint64_t>()) {
            run.step();
        }
        terminal = run.finish();
        transitions = run.transitions();
    } catch (const std::exception& e) {
        terminal = {"failed", e.what(), 0, 0, false, false};
        transitions = {"failed"};
    }
    const auto manifest = publish_record(out, id, utf8(root), snapshot, terminal, info, transitions);
    if (terminal.status != "completed") return fail(6, out, {{"run.failed", "", terminal.error}});
    Json result{{"ok", true}, {"executor", "worker"}, {"simulated", manifest.at("simulated")},
                {"workload", info.at("workload")}, {"S", manifest.at("S")}, {"D", terminal.durable},
                {"runId", id}, {"digest", snapshot.digest}, {"output", utf8(out)}};
    if (buck) result["mode"] = info.at("mode");
    if (expected) {
        if (Recorder::read_verified(out) != *expected) {
            return fail(3, out, {{"replay.difference", "", "Committed frames differ from original"}});
        }
        result["match"] = true;
    }
    print(result);
    return 0;
}

int replay(const fs::path& record, const fs::path& out) {
    Diagnostics errors;
    const auto manifest_file = record / "manifest.json";
    const auto manifest = read_json(manifest_file, errors);
    if (!errors.empty()) return fail(3, manifest_file, errors);
    const auto has = [&](const char* key, const Json& value) {
        return manifest.contains(key) && manifest.at(key) == value;
    };
    if (!has("format", "ddea.p2/1") || !has("status", "completed") || !has("recordComplete", true) ||
        !has("executor", "worker") || !has("authorization", "builtin-only") ||
        !manifest.contains("runId") || !manifest.at("runId").is_string() || has("runId", "") ||
        !manifest.contains("projectRoot") || !manifest.at("projectRoot").is_string() ||
        !manifest.contains("digest") || !manifest.at("digest").is_string()) {
        return fail(3, manifest_file, {{"record.invalid", "", "Expected a completed P2 worker record"}});
    }
    const auto& source = manifest.at("projectRoot").get_ref<const std::string&>();
    const fs::path root(std::u8string(source.begin(), source.end()));
    if (!local_root(root)) {
        return fail(3, manifest_file, {{"record.root", "/projectRoot", "Expected a local absolute path"}});
    }
    const auto input = record / "snapshot" / "input.json";
    const auto stored = read_json(input, errors);
    if (!errors.empty()) return fail(3, input, errors);
    if (!stored.contains("digest") || stored.at("digest") != manifest.at("digest")) {
        return fail(3, input, {{"record.digest", "/digest", "Snapshot does not match manifest"}});
    }
    const auto snapshot = verify_snapshot(stored, root, errors);
    if (!errors.empty()) return fail(3, input, errors);
    const auto frames = verify_record(record, manifest, snapshot, errors);
    if (!errors.empty()) return fail(3, manifest_file, errors);
    return execute(snapshot, root, out, record, &frames);
}
#endif

int dispatch(const std::vector<fs::path>& args) {
    const bool validate = args.size() == 3 && args[1] == "validate";
    const bool recover = args.size() == 3 && args[1] == "recover";
    if (!validate && !recover && !(args.size() == 5 && (args[1] == "run" || args[1] == "replay") &&
                       args[3] == "--out" && !args[4].empty())) {
        return fail(1, {}, {{"usage", "", "ddea validate <project> | run <project> --out <dir> | replay <record> --out <dir> | recover <record>"}});
    }
    const auto& input = args[2];
    try {
        if (recover) {
            if (!fs::is_directory(input / "waves")) return fail(3, input, {{"record.invalid", "", "Missing waves directory"}});
            print({{"ok", true}, {"scope", "verified-prefix"}, {"D", Recorder::recover(input)}, {"resumable", false}});
            return 0;
        }
#ifdef _WIN32
        if (args[1] == "replay") return replay(input, args[4]);
#else
        if (!validate) return fail(5, input, {{"worker.unsupported", "", "P2 requires Windows"}});
#endif
        Diagnostics errors;
        const auto root = fs::absolute(input).parent_path();
        if (!local_root(root)) return fail(2, input, {{"input.path", "", "Expected a local project"}});
        const auto snapshot = prepare_project(input, errors);
        if (!errors.empty()) return fail(2, input, errors);
#ifdef _WIN32
        if (!validate) return execute(snapshot, root, args[4], input);
#endif
        print({{"ok", true}, {"source", utf8(input)}, {"digest", snapshot.digest},
               {"projectId", snapshot.model.at("projectId")}, {"scope", "single-project"}});
        return 0;
    } catch (const std::exception& e) {
        return fail(4, validate || recover ? input : args[4], {{"io.error", "", e.what()}});
    }
}
} // namespace

#ifdef _WIN32
int wmain(int argc, wchar_t* argv[]) {
#else
int main(int argc, char* argv[]) {
#endif
    return dispatch(std::vector<fs::path>(argv, argv + argc));
}
