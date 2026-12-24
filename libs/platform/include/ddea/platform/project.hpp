#pragma once

#include <filesystem>
#include <map>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::platform {

using Json = nlohmann::json;

// A source location is the input filename plus a JSON Pointer into the document.
struct Diagnostic {
    std::string code;
    std::string pointer;
    std::string message;
};
using Diagnostics = std::vector<Diagnostic>;

struct Project {
    std::filesystem::path source;
    Json document;
};

// Retain the original document (including view data) for read-only inspection.
Json read_json(const std::filesystem::path& source, Diagnostics& errors);
Project read_project(const std::filesystem::path& source, Diagnostics& errors);
void validate_project(const Project& project, Diagnostics& errors);

struct Snapshot {
    Json model; // Normalized document without the top-level view section.
    Json resources; // Ordered list of {relativePath, sha256, restricted}.
    std::string digest; // Covers both model and resource list.
};

// Requires a validated project. Only reads explicitly declared local resources.
Snapshot lock_project(const Project& project, Diagnostics& errors);
Snapshot prepare_project(const std::filesystem::path& source, Diagnostics& errors);
Json encode_snapshot(const Snapshot& snapshot);
// Verify stored content, then compare each resource relative to the project root.
// Never replace a stored digest or document with current on-disk content.
Snapshot verify_snapshot(const Json& stored, const std::filesystem::path& project_root,
                         Diagnostics& errors);

// Verify all dependencies, retaining only the bytes hashed for component models.
// No authorization context: reject restricted resources. On error return no bytes.
std::map<std::string, std::string> read_verified_models(const Snapshot& snapshot,
    const std::filesystem::path& project_root, Diagnostics& errors);

} // namespace ddea::platform
