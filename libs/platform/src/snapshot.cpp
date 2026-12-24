#include <ddea/platform/project.hpp>

#include <algorithm>
#include <fstream>
#include <memory>
#include <sstream>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bcrypt.h>
#else
#include <openssl/evp.h>
#endif

namespace ddea::platform {
namespace {
namespace fs = std::filesystem;

// Stream resources, including binary files. An empty result always denotes failure.
std::string sha256(std::istream& input) {
    unsigned char bytes[32];
#ifdef _WIN32
    BCRYPT_ALG_HANDLE provider{};
    if (BCryptOpenAlgorithmProvider(&provider, BCRYPT_SHA256_ALGORITHM, nullptr, 0) < 0) return {};
    const auto close = [](void* p) { BCryptCloseAlgorithmProvider(p, 0); };
    std::unique_ptr<void, decltype(close)> algorithm(provider, close);
    BCRYPT_HASH_HANDLE raw{};
    if (BCryptCreateHash(provider, &raw, nullptr, 0, nullptr, 0, 0) < 0) return {};
    std::unique_ptr<void, decltype(&BCryptDestroyHash)> hash(raw, BCryptDestroyHash);
#else
    std::unique_ptr<EVP_MD_CTX, decltype(&EVP_MD_CTX_free)> hash(EVP_MD_CTX_new(), EVP_MD_CTX_free);
    if (!hash || EVP_DigestInit_ex(hash.get(), EVP_sha256(), nullptr) != 1) return {};
#endif
    char buffer[16384];
    while (input.read(buffer, sizeof buffer) || input.gcount()) {
#ifdef _WIN32
        if (BCryptHashData(hash.get(), reinterpret_cast<PUCHAR>(buffer),
                           static_cast<ULONG>(input.gcount()), 0) < 0) return {};
#else
        if (EVP_DigestUpdate(hash.get(), buffer, static_cast<std::size_t>(input.gcount())) != 1) return {};
#endif
    }
    if (input.bad() || !input.eof()) return {};
#ifdef _WIN32
    if (BCryptFinishHash(hash.get(), bytes, sizeof bytes, 0) < 0) return {};
#else
    if (EVP_DigestFinal_ex(hash.get(), bytes, nullptr) != 1) return {};
#endif
    constexpr char hex[] = "0123456789abcdef";
    std::string result;
    for (auto byte : bytes) {
        result += hex[byte >> 4];
        result += hex[byte & 15];
    }
    return result;
}

std::string content_digest(const Json& model, const Json& resources) {
    // nlohmann::json sorts object keys; array order remains significant.
    std::istringstream input(Json{{"model", model}, {"resources", resources}}.dump());
    return sha256(input);
}

std::string normalized_hash(const Json& value) {
    if (!value.is_string()) return {};
    auto text = value.get<std::string>();
    if (text.size() != 64) return {};
    for (char& c : text) {
        if (c >= 'A' && c <= 'F') c = static_cast<char>(c + ('a' - 'A'));
        if (!(c >= '0' && c <= '9') && !(c >= 'a' && c <= 'f')) return {};
    }
    return text;
}

// Apply the same filename rules on every host, including Win32 devices and streams.
bool safe_path(const std::string& path) {
    if (path.find_first_of(":<>\"|?*") != std::string::npos ||
        std::any_of(path.begin(), path.end(), [](unsigned char c) { return c < 32; })) return false;
    for (std::size_t begin = 0;;) {
        const auto end = path.find_first_of("/\\", begin);
        auto part = path.substr(begin, end - begin);
        if (part.empty() || part.back() == '.' || part.back() == ' ') return false;
        auto stem = part.substr(0, part.find('.'));
        while (!stem.empty() && stem.back() == ' ') stem.pop_back();
        for (char& c : stem)
            if (c >= 'a' && c <= 'z') c = static_cast<char>(c - ('a' - 'A'));
        if (stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL" ||
            stem == "CONIN$" || stem == "CONOUT$" || stem == "CLOCK$") return false;
        if (stem.starts_with("COM") || stem.starts_with("LPT")) {
            const auto suffix = stem.substr(3);
            if ((suffix.size() == 1 && suffix[0] >= '0' && suffix[0] <= '9') ||
                suffix == "¹" || suffix == "²" || suffix == "³") return false;
        }
        if (end == std::string::npos) return true;
        begin = end + 1;
    }
}

const Json& declarations(const Json& model, const std::string& pointer, Diagnostics& errors) {
    static const Json empty = Json::array();
    if (!model.contains("resources")) return empty;
    if (model.at("resources").is_array()) return model.at("resources");
    errors.push_back({"resource.schema", pointer, "Expected an array of resources"});
    return empty;
}

bool check_entry(const Json& item, const std::string& at, bool locked, Diagnostics& errors) {
    if (!item.is_object()) {
        errors.push_back({"resource.schema", at, "Expected a resource object"});
        return false;
    }
    const auto before = errors.size();
    if (!item.contains("relativePath") || !item.at("relativePath").is_string() ||
        !safe_path(item.at("relativePath").get_ref<const std::string&>()))
        errors.push_back({"resource.path", at + "/relativePath", "Expected a safe project-relative path"});
    if ((locked || item.contains("restricted")) &&
        (!item.contains("restricted") || !item.at("restricted").is_boolean()))
        errors.push_back({"resource.schema", at + "/restricted", "Expected a boolean"});
    if (locked || item.contains("sha256")) {
        const auto hash = item.contains("sha256") ? normalized_hash(item.at("sha256")) : std::string{};
        if (hash.empty() || (locked && item.at("sha256") != hash))
            errors.push_back({"resource.schema", at + "/sha256", "Expected a SHA-256 hex digest"});
    }
    for (const auto& [key, value] : item.items())
        if (key != "relativePath" && key != "restricted" && key != "sha256")
            errors.push_back({"resource.schema", at, "Unexpected resource field: " + key});
    return before == errors.size();
}

std::string read_resource(const fs::path& root, const Json& entry, const std::string& at,
                          Diagnostics& errors) {
    auto name = entry.at("relativePath").get<std::string>();
    const auto fail = [&](const char* code, const std::string& message) {
        errors.push_back({code, at + "/relativePath", message + ": " + name});
        return std::string{};
    };
    std::replace(name.begin(), name.end(), '\\', '/');
    fs::path file = root;
    std::error_code ec;
    // Reject links at *each* level before descending, including Windows junctions.
    for (const auto& part : fs::path(std::u8string(name.begin(), name.end()))) {
        file /= part;
#ifdef _WIN32
        const auto attrs = GetFileAttributesW(file.c_str());
        if (attrs == INVALID_FILE_ATTRIBUTES) {
            const auto error = GetLastError();
            if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND)
                return fail("resource.missing", "Missing resource");
            return fail("resource.read", "Cannot inspect resource");
        }
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT)
            return fail("resource.path", "Resource crosses a reparse point");
#else
        const auto state = fs::symlink_status(file, ec);
        if (state.type() == fs::file_type::not_found) return fail("resource.missing", "Missing resource");
        if (ec) return fail("resource.read", "Cannot inspect resource");
        if (fs::is_symlink(state)) return fail("resource.path", "Resource crosses a symlink");
#endif
    }
    if (!fs::is_regular_file(file, ec)) return fail("resource.read", "Expected a regular file");
    if (fs::hard_link_count(file, ec) != 1) return fail("resource.path", "Expected a single-link file");
    std::ifstream input(file, std::ios::binary);
    const auto actual = sha256(input);
    if (actual.empty()) return fail("resource.read", "Cannot read or hash resource");
    if (entry.contains("sha256") && normalized_hash(entry.at("sha256")) != actual)
        errors.push_back({"resource.changed", at + "/sha256", "SHA-256 mismatch for " + name +
                          ": expected " + entry.at("sha256").get<std::string>() + ", got " + actual});
    return actual;
}
} // namespace

Snapshot lock_project(const Project& project, Diagnostics& errors) {
    Snapshot snapshot{project.document, Json::array(), {}};
    if (!snapshot.model.is_object()) {
        errors.push_back({"snapshot.schema", "", "Expected a project object"});
        return {};
    }
    snapshot.model.erase("view");
    const auto& items = declarations(snapshot.model, "/resources", errors);
    for (std::size_t i = 0; i < items.size(); ++i) {
        const auto at = "/resources/" + std::to_string(i);
        const auto& item = items[i];
        if (!check_entry(item, at, false, errors)) continue;
        auto hash = read_resource(project.source.parent_path(), item, at, errors);
        snapshot.resources.push_back({{"relativePath", item.at("relativePath")}, {"sha256", hash},
                                      {"restricted", item.value("restricted", false)}});
    }
    if (!errors.empty()) return {};
    snapshot.digest = content_digest(snapshot.model, snapshot.resources);
    if (snapshot.digest.empty()) errors.push_back({"snapshot.digest", "", "Cannot hash snapshot"});
    return snapshot;
}

Json encode_snapshot(const Snapshot& snapshot) {
    return {{"model", snapshot.model}, {"resources", snapshot.resources}, {"digest", snapshot.digest}};
}

Snapshot verify_snapshot(const Json& stored, const fs::path& project_root, Diagnostics& errors) {
    if (!stored.contains("model") || !stored.at("model").is_object())
        errors.push_back({"snapshot.schema", "/model", "Expected a model object"});
    if (!stored.contains("resources") || !stored.at("resources").is_array())
        errors.push_back({"snapshot.schema", "/resources", "Expected a locked resource array"});
    if (!stored.contains("digest") || normalized_hash(stored.at("digest")).empty())
        errors.push_back({"snapshot.digest", "/digest", "Expected a SHA-256 hex digest"});
    if (!errors.empty()) return {};
    if (stored.size() != 3) errors.push_back({"snapshot.schema", "", "Unexpected snapshot field"});
    const auto& model = stored.at("model");
    const auto& resources = stored.at("resources");
    if (model.contains("view")) errors.push_back({"snapshot.schema", "/model/view", "Unexpected view"});

    // Validate the embedded model, never the current project on disk.
    const auto source = model.contains("kind") && model.at("kind") == "control" ? "x.ddea" : "x.ddec";
    Diagnostics diagnostics;
    validate_project({source, model}, diagnostics);
    for (auto& error : diagnostics) {
        error.pointer.insert(0, "/model");
        errors.push_back(std::move(error));
    }
    const auto& items = declarations(model, "/model/resources", errors);
    if (resources.size() != items.size())
        errors.push_back({"snapshot.schema", "/resources", "Resource count differs from model"});
    for (std::size_t i = 0; i < items.size() && i < resources.size(); ++i) {
        const auto at = "/resources/" + std::to_string(i);
        const auto& item = items[i];
        const auto& locked = resources[i];
        if (!check_entry(item, "/model" + at, false, errors) || !check_entry(locked, at, true, errors)) continue;
        if (item.at("relativePath") != locked.at("relativePath") ||
            item.value("restricted", false) != locked.at("restricted") ||
            (item.contains("sha256") && locked.at("sha256") != normalized_hash(item.at("sha256"))))
            errors.push_back({"snapshot.schema", at, "Locked resource differs from model declaration"});
    }
    if (!errors.empty()) return {};
    if (stored.at("digest") != content_digest(model, resources)) {
        errors.push_back({"snapshot.digest", "/digest", "Snapshot content digest mismatch"});
        return {};
    }
    for (std::size_t i = 0; i < resources.size(); ++i)
        read_resource(project_root, resources[i], "/resources/" + std::to_string(i), errors);
    return {model, resources, stored.at("digest").get<std::string>()};
}

} // namespace ddea::platform
