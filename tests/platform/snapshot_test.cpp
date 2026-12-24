#include <ddea/platform/project.hpp>

#include <fstream>
#include <iostream>
#include <random>
#include <stdexcept>

using namespace ddea::platform;
namespace fs = std::filesystem;

namespace {
void check(bool passed, const std::string& message) {
    if (!passed) throw std::runtime_error(message);
}

struct Scratch {
    fs::path path = fs::temp_directory_path() / ("ddea-snapshot-" + std::to_string(std::random_device{}()));
    Scratch() { check(fs::create_directory(path), "Cannot create test directory"); }
    ~Scratch() { std::error_code ec; fs::remove_all(path, ec); }
};

void test_snapshot(const fs::path& root) {
    fs::create_directories(root / "data");
    Project project{root / "model.ddec", {{"schemaVersion", "1.0"}, {"interfaceVersion", "1.0"},
        {"projectId", "demo"}, {"kind", "circuit"}, {"ports", Json::array()},
        {"view", 1}, {"experiment", {{"view", 2}}}}};
    Diagnostics errors;
    auto empty = lock_project(project, errors);
    check(errors.empty() && empty.resources == Json::array(), "Optional resources not handled");
    check(!empty.model.contains("view") && project.document.contains("view"), "View removal mutated source");
    project.document["view"] = 3;
    check(lock_project(project, errors).digest == empty.digest, "Layout changed digest");
    project.document["experiment"]["view"] = 4;
    check(lock_project(project, errors).digest != empty.digest, "Nested model field ignored");

    std::ofstream(root / "data" / u8"输入.bin", std::ios::binary) << "abc";
    std::ofstream(root / "external.dll", std::ios::binary) << std::string(32768, '\0') << "restricted bytes";
    auto& resources = project.document["resources"];
    resources = Json::array({{{"relativePath", "data/输入.bin"}},
                             {{"relativePath", "external.dll"}, {"restricted", true}}});
    auto frozen = lock_project(project, errors);
    check(errors.empty() && frozen.digest.size() == 64, "Cannot lock resources");
    check(frozen.resources.at(0).at("sha256") == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
          "Unexpected SHA-256 of abc");
    check(frozen.resources[0]["restricted"] == false && frozen.resources[1]["restricted"] == true,
          "Restriction flag lost");
    const auto encoded = encode_snapshot(frozen).dump(2);
    check(encoded.find("restricted bytes") == std::string::npos, "Embedded resource bytes");
    const auto stored = Json::parse(encoded);
    auto replay = verify_snapshot(stored, root, errors);
    check(errors.empty() && encode_snapshot(replay) == stored, "Snapshot did not round-trip");

    resources[0]["sha256"] = frozen.resources[0]["sha256"];
    check(!lock_project(project, errors).digest.empty() && errors.empty(), "Declared SHA-256 rejected");
    std::ofstream(root / "data" / u8"输入.bin", std::ios::binary) << "changed";
    fs::remove(root / "external.dll");
    replay = verify_snapshot(stored, root, errors);
    check(encode_snapshot(replay) == stored && errors.size() == 2, "Replay replaced hashes or missed differences");
    check(errors[0].code == "resource.changed" && errors[0].pointer == "/resources/0/sha256" &&
          errors[1].code == "resource.missing" && errors[1].pointer == "/resources/1/relativePath",
          "Wrong difference locations");
    errors.clear();
    check(lock_project(project, errors).digest.empty() && errors.size() == 2, "Failed to check declared hashes");

    // Both files now differ: malformed or tampered input must fail *before* resource checks.
    const auto reject = [&](Json bad, const std::string& pointer) {
        Diagnostics diagnostics;
        const auto result = verify_snapshot(bad, root, diagnostics);
        check(result.digest.empty() && !diagnostics.empty() && diagnostics.front().pointer == pointer,
              "Expected malformed snapshot at " + pointer);
        for (const auto& d : diagnostics)
            check(d.code != "resource.changed" && d.code != "resource.missing", "Accessed dependencies early");
    };
    reject(nullptr, "/model");
    const auto corrupt = [&](const char* pointer, Json value, const char* expected) {
        auto bad = stored;
        bad.at(Json::json_pointer(pointer)) = std::move(value);
        reject(bad, expected);
    };
    corrupt("/digest", 17, "/digest");
    corrupt("/model/kind", Json::array(), "/model/kind");
    corrupt("/model/projectId", "other", "/digest");
    corrupt("/model/resources", false, "/model/resources");
    corrupt("/resources", Json::array(), "/resources");
    corrupt("/resources/0/sha256", std::string(64, '0'), "/digest");
    corrupt("/resources/1/relativePath", "other.dll", "/resources/1");
    corrupt("/resources/1/restricted", false, "/resources/1");
    corrupt("/resources/1/sha256", "invalid", "/resources/1/sha256");
    corrupt("/resources/1", nullptr, "/resources/1");

    const auto unsafe = [&](const std::string& name) {
        resources = Json::array({{{"relativePath", name}}});
        errors.clear();
        lock_project(project, errors);
        check(errors.size() == 1 && errors[0].code == "resource.path" &&
              errors[0].pointer == "/resources/0/relativePath", "Allowed unsafe path: " + name);
    };
    for (const auto* name : {"", "../outside", "data\\..\\outside", "C:foo", "D:/foo", "/etc/file",
                             "\\\\host\\file", "test:stream", "con.txt", "X/Aux .bin", "NUL", "lpt²", "COM1"})
        unsafe(name);
    unsafe(std::string("abc\0def", 7));
    const auto outside = root.parent_path() / "outside";
    std::ofstream(outside) << "outside";
    std::error_code ec;
    fs::create_hard_link(outside, root / "alias", ec);
    if (!ec) unsafe("alias");
    fs::create_directory_symlink(root.parent_path(), root / "escape", ec);
    if (!ec) unsafe("escape/outside"); // Windows may require Developer Mode.
}
} // namespace

int main() try {
    Scratch scratch;
    test_snapshot(scratch.path / "project");
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
