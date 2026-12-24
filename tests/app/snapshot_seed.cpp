#include <ddea/platform/project.hpp>

#include <iostream>

int main() {
    using namespace ddea::platform;
    Diagnostics errors;
    const auto project = std::filesystem::path(DDEA_SOURCE_DIR) / "tests/platform/fixtures/buck.ddec";
    const auto snapshot = prepare_project(project, errors);
    for (const auto& error : errors) std::cerr << error.code << ": " << error.message << '\n';
    if (!errors.empty() || snapshot.digest.empty()) return 1;
    std::cout << encode_snapshot(snapshot).dump() << '\n';
    return std::cout ? 0 : 1;
}
