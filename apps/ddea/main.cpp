#include <ddea/platform/project.hpp>

#include <fstream>
#include <iostream>
#include <random>

namespace {
namespace fs = std::filesystem;
using namespace ddea::platform;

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

bool local_root(const fs::path& root) {
    if (!root.is_absolute()) return false;
#ifdef _WIN32
    // No UNC shares or device namespaces from a supplied record.
    const auto drive = root.root_name().native();
    if (drive.size() != 2 || drive[1] != L':') return false;
#endif
    return true;
}

// The manifest is published last. A partial directory is never a replay source.
int test_run(const Snapshot& snapshot, const fs::path& root, const fs::path& out,
             const fs::path& original) {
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
    Json manifest{{"format", "ddea.p1.test/1"}, {"runId", id}, {"executor", "test"},
                  {"simulated", false}, {"status", "completed"}, {"digest", snapshot.digest},
                  {"projectRoot", utf8(root)}, {"authorization", "none"}};
    fs::create_directory(out / "snapshot");
    write_json(out / "snapshot" / "input.json", encode_snapshot(snapshot));
    write_json(out / "manifest.json", manifest);
    Json result{{"ok", true}, {"executor", "test"}, {"simulated", false},
                {"runId", id}, {"digest", snapshot.digest}, {"output", utf8(out)}};
    if (!original.empty()) result["match"] = true;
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
    if (!has("format", "ddea.p1.test/1") || !has("status", "completed") ||
        !has("executor", "test") || !has("simulated", false) || !has("authorization", "none") ||
        !manifest.contains("runId") || !manifest.at("runId").is_string() || has("runId", "") ||
        !manifest.contains("projectRoot") || !manifest.at("projectRoot").is_string() ||
        !manifest.contains("digest") || !manifest.at("digest").is_string()) {
        return fail(3, manifest_file, {{"record.invalid", "", "Expected a completed P1 test record"}});
    }
    const auto& source = manifest.at("projectRoot").get_ref<const std::string&>();
    const fs::path root(std::u8string(source.begin(), source.end()));
    if (source.find('\0') != std::string::npos || !local_root(root)) {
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
    return test_run(snapshot, root, out, record);
}

int dispatch(const std::vector<fs::path>& args) {
    const bool validate = args.size() == 3 && args[1] == "validate";
    if (!validate && !(args.size() == 5 && (args[1] == "run" || args[1] == "replay") &&
                       args[3] == "--out" && !args[4].empty())) {
        return fail(1, {}, {{"usage", "", "ddea validate <project> | run <project> --out <dir> | replay <record> --out <dir>"}});
    }
    const auto& input = args[2];
    try {
        if (args[1] == "replay") return replay(input, args[4]);
        Diagnostics errors;
        const auto root = fs::absolute(input).parent_path();
        if (!local_root(root)) return fail(2, input, {{"input.path", "", "Expected a local project"}});
        const auto snapshot = prepare_project(input, errors);
        if (!errors.empty()) return fail(2, input, errors);
        if (!validate) return test_run(snapshot, root, args[4], {});
        print({{"ok", true}, {"source", utf8(input)}, {"digest", snapshot.digest},
               {"projectId", snapshot.model.at("projectId")}, {"scope", "single-project"}});
        return 0;
    } catch (const std::exception& e) {
        return fail(4, validate ? input : args[4], {{"io.error", "", e.what()}});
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
