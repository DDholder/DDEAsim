#include <ddea/platform/project.hpp>

#include <fstream>
#include <set>
#include <stdexcept>

namespace ddea::platform {
namespace fs = std::filesystem;

Json read_json(const fs::path& source, Diagnostics& errors) {
    std::error_code ec;
    if (!fs::is_regular_file(source, ec)) {
        errors.push_back({"input.file", "", "Expected a readable regular file"});
        return {};
    }
    std::ifstream input(source, std::ios::binary);
    if (!input) {
        errors.push_back({"input.open", "", "Cannot open input"});
        return {};
    }

    // A duplicate key would silently replace part of the locked input. Reject it
    // while parsing, before the JSON object loses the duplicate information.
    std::vector<std::set<std::string>> objects;
    auto check = [&](int depth, Json::parse_event_t event, Json& value) {
        if (depth > 128) throw std::invalid_argument("JSON nesting exceeds 128");
        if (event == Json::parse_event_t::object_start) objects.emplace_back();
        if (event == Json::parse_event_t::object_end) objects.pop_back();
        if (event == Json::parse_event_t::key && !objects.back().insert(value.get<std::string>()).second) {
            throw std::invalid_argument("Duplicate JSON key: " + value.dump());
        }
        return true;
    };
    try {
        auto document = Json::parse(input, check);
        if (!input.bad()) return document;
        errors.push_back({"input.read", "", "Failed reading input"});
    } catch (const Json::exception& e) {
        errors.push_back({"input.json", "", e.what()});
    } catch (const std::invalid_argument& e) {
        errors.push_back({"input.json", "", e.what()});
    }
    return {};
}

Project read_project(const fs::path& source, Diagnostics& errors) {
    return {source, read_json(source, errors)};
}

Snapshot prepare_project(const fs::path& source, Diagnostics& errors) {
    auto project = read_project(fs::absolute(source), errors);
    if (errors.empty()) validate_project(project, errors);
    if (!errors.empty()) return {};
    return lock_project(project, errors);
}

} // namespace ddea::platform
