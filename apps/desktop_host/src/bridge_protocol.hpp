#pragma once

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/raw_export.hpp>
#include <ddea/app/waveform.hpp>

#include <cstdint>
#include <filesystem>
#include <functional>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::host {

inline constexpr std::string_view kProtocolVersion = "1.0";

struct ScopeRenderedInfo {
    std::string fixture_id;
    std::size_t signal_count{};
    std::size_t rendered_vertex_count{};
    std::size_t raw_sample_count{};
};

struct HostRuntimeCallbacks {
    std::function<void(const std::string& mode)> on_ui_ready;
    std::function<void(const std::string& fixture_id, const std::filesystem::path& path)> on_fixture_loaded;
    std::function<void(const std::string& source, const std::vector<ddea::app::Diagnostic>& diags)> on_fixture_error;
    std::function<void(const ScopeRenderedInfo& info)> on_scope_rendered;
    std::function<std::optional<std::filesystem::path>()> pick_open_file;
    std::function<std::optional<std::filesystem::path>(ddea::app::RawExportFormat fmt)> pick_save_file;
};

// Transport abstraction over WebView2 WebMessage JSON + reserved A2 shared-buffer hook.
class BridgeTransport {
public:
    using JsonSenderFn = std::function<bool(const std::string& utf8_json)>;
    using SharedBufferSenderFn =
        std::function<bool(std::string_view name, std::span<const std::uint8_t> data)>;

    void set_json_sender(JsonSenderFn sender);
    void set_shared_buffer_sender(SharedBufferSenderFn sender);

    bool post_message(std::string_view type, const nlohmann::json& payload);

    // Reserved Stage A2 hook for ICoreWebView2Environment10::CreateSharedBuffer zero-copy streaming.
    bool postSharedBuffer(std::string_view name, std::span<const std::uint8_t> data);

private:
    JsonSenderFn json_sender_;
    SharedBufferSenderFn shared_buffer_sender_;
    std::uint64_t next_seq_ = 1;
};

class BridgeProtocolHandler {
public:
    BridgeProtocolHandler(BridgeTransport& transport,
                          bool smoke_mode,
                          std::vector<std::filesystem::path> search_roots,
                          HostRuntimeCallbacks callbacks);

    void handle_web_message_json(std::string_view utf8_json);

    bool load_fixture_file(const std::filesystem::path& path);
    bool load_builtin_fixture(std::string_view fixture_id);

    std::optional<std::filesystem::path> resolve_builtin_fixture_path(std::string_view fixture_id) const;

    bool has_dataset() const noexcept { return current_dataset_.has_value(); }

private:
    void handle_ui_ready(const nlohmann::json& payload);
    void handle_load_builtin(const nlohmann::json& payload);
    void handle_open_dialog();
    void handle_export_raw(const nlohmann::json& payload);
    void handle_scope_rendered(const nlohmann::json& payload);

    void send_fixture_loaded(const ddea::app::WaveformDataset& dataset,
                             const std::filesystem::path& source_path);
    void send_fixture_error(std::string_view source,
                            const std::vector<ddea::app::Diagnostic>& diags);

    BridgeTransport& transport_;
    bool smoke_mode_ = false;
    std::vector<std::filesystem::path> search_roots_;
    HostRuntimeCallbacks callbacks_;
    std::optional<ddea::app::WaveformDataset> current_dataset_;
    std::filesystem::path current_source_path_;
};

std::string path_to_utf8(const std::filesystem::path& p);
std::filesystem::path path_from_utf8(std::string_view utf8);

} // namespace ddea::host
