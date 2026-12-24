#pragma once

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/metrics.hpp>
#include <ddea/app/minmax_envelope.hpp>
#include <ddea/app/raw_export.hpp>
#include <ddea/app/run_reader.hpp>
#include <ddea/app/shm_consumer.hpp>
#include <ddea/app/waveform.hpp>

#include <cstdint>
#include <filesystem>
#include <functional>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include <nlohmann/json.hpp>

namespace ddea::host {

inline constexpr std::string_view kProtocolVersion = "1.0";

struct ScopeRenderedInfo {
    std::string fixture_id;
    std::size_t signal_count{};
    std::size_t rendered_vertex_count{};
    std::size_t raw_sample_count{};
    bool shared_buffer_received = false;
    std::size_t envelope_signal_count = 0;
    std::size_t envelope_bucket_count = 0;
    bool incomplete_banner_rendered = false;
    std::string incomplete_banner_text;
    std::optional<std::uint64_t> verified_prefix_d;
    std::optional<bool> is_complete;
    std::optional<std::size_t> diagnostic_count;
};

struct HostRuntimeCallbacks {
    std::function<void(const std::string& mode)> on_ui_ready;
    std::function<void(const std::string& fixture_id, const std::filesystem::path& path)> on_fixture_loaded;
    std::function<void(const std::string& source, const std::vector<ddea::app::Diagnostic>& diags)> on_fixture_error;
    std::function<void(const ddea::app::RunDirectoryResult& result)> on_run_loaded;
    std::function<void(const std::string& source, const std::vector<ddea::app::RunDiagnosticEntry>& diags)> on_run_error;
    std::function<void(std::size_t byte_length, const nlohmann::json& metadata)> on_shared_buffer_posted;
    std::function<void(const ddea::app::ShmStatusSnapshot& status)> on_shm_status;
    std::function<void(bool attached, std::uint32_t poll_interval_ms)> on_shm_attached;
    std::function<void(const ScopeRenderedInfo& info)> on_scope_rendered;
    std::function<std::optional<std::filesystem::path>()> pick_open_file;
    std::function<std::optional<std::filesystem::path>()> pick_open_dir;
    std::function<std::optional<std::filesystem::path>(ddea::app::RawExportFormat fmt)> pick_save_file;
};

// Transport abstraction over WebView2 WebMessage JSON + CreateSharedBuffer zero-copy channel.
class BridgeTransport {
public:
    using JsonSenderFn = std::function<bool(const std::string& utf8_json)>;
    using SharedBufferSenderFn = std::function<bool(
        std::string_view name, std::span<const std::uint8_t> data, const nlohmann::json& metadata)>;

    void set_json_sender(JsonSenderFn sender);
    void set_shared_buffer_sender(SharedBufferSenderFn sender);

    bool has_shared_buffer_sender() const noexcept { return static_cast<bool>(shared_buffer_sender_); }

    bool post_message(std::string_view type, const nlohmann::json& payload);

    bool postSharedBuffer(std::string_view name,
                          std::span<const std::uint8_t> data,
                          const nlohmann::json& metadata);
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
    bool load_run_directory(const std::filesystem::path& run_dir);

    bool attach_shm(std::string_view mapping_name, std::uint32_t poll_interval_ms = 50);
    void detach_shm(bool notify_ui = true);
    void poll_shm();

    std::optional<std::filesystem::path> resolve_builtin_fixture_path(std::string_view fixture_id) const;

    bool has_dataset() const noexcept { return current_dataset_.has_value(); }
    bool is_shm_attached() const noexcept { return shm_attached_; }

private:
    void handle_ui_ready(const nlohmann::json& payload);
    void handle_load_builtin(const nlohmann::json& payload);
    void handle_open_dialog();
    void handle_open_run_dir();
    void handle_load_run_path(const nlohmann::json& payload);
    void handle_shm_attach(const nlohmann::json& payload);
    void handle_shm_detach();
    void handle_request_envelope(const nlohmann::json& payload);
    void handle_export_raw(const nlohmann::json& payload);
    void handle_scope_rendered(const nlohmann::json& payload);

    bool post_envelope_for_view(double view_start, double view_end, std::size_t pixel_width);

    void send_fixture_loaded(const ddea::app::WaveformDataset& dataset,
                             const std::filesystem::path& source_path);
    void send_fixture_error(std::string_view source,
                            const std::vector<ddea::app::Diagnostic>& diags);
    void send_run_loaded(const ddea::app::RunDirectoryResult& result);
    void send_run_error(std::string_view source,
                        const std::vector<ddea::app::RunDiagnosticEntry>& diags);
    nlohmann::json build_shm_status_payload(const ddea::app::ShmStatusSnapshot& status,
                                            const std::vector<ddea::app::RunDiagnosticEntry>& diags = {}) const;

    BridgeTransport& transport_;
    bool smoke_mode_ = false;
    std::vector<std::filesystem::path> search_roots_;
    HostRuntimeCallbacks callbacks_;

    std::optional<ddea::app::WaveformDataset> current_dataset_;
    std::filesystem::path current_source_path_;
    std::optional<ddea::app::RunDirectoryResult> current_run_;

    ddea::app::MultiResEnvelopeCache envelope_cache_;
    ddea::app::ShmPreviewConsumer shm_consumer_;
    bool shm_attached_ = false;
    std::uint64_t shared_buffer_generation_ = 1;

    std::string current_run_id_;
    std::string current_status_ = "completed";
    bool current_is_complete_ = true;
    std::uint64_t current_verified_prefix_d_ = 0;
    std::optional<std::uint64_t> current_last_commit_s_;
    bool current_has_gap_ = false;
    bool current_has_partial_tail_ = false;
    std::uint64_t current_preview_skipped_frames_ = 0;
    std::optional<std::pair<double, double>> last_envelope_view_;
    std::size_t last_envelope_pixel_width_ = 960;
};

std::string path_to_utf8(const std::filesystem::path& p);
std::filesystem::path path_from_utf8(std::string_view utf8);

} // namespace ddea::host
