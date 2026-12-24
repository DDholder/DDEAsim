#pragma once

#include "bridge_protocol.hpp"

#include <windows.h>
#include <wrl.h>
#include <WebView2.h>

#include <chrono>
#include <cstdint>
#include <filesystem>
#include <memory>
#include <optional>
#include <string>
#include <vector>

namespace ddea::host {

struct HostLaunchConfig {
    std::optional<std::filesystem::path> fixture_path;
    std::optional<std::filesystem::path> run_dir;
    std::optional<std::string> shm_name;
    std::string mode = "circuit";
    std::optional<std::filesystem::path> ui_dir;
    std::optional<std::string> dev_url;
    std::optional<std::filesystem::path> user_data_dir;
    bool smoke = false;
    std::uint32_t smoke_timeout_ms = 20000;
    std::optional<std::filesystem::path> smoke_report_path;
};

bool parse_launch_args(int argc, wchar_t** argv, HostLaunchConfig& config, std::string& error_message);

class HostWindowApp {
public:
    explicit HostWindowApp(HostLaunchConfig config);
    ~HostWindowApp();

    HostWindowApp(const HostWindowApp&) = delete;
    HostWindowApp& operator=(const HostWindowApp&) = delete;

    int run(HINSTANCE instance, int show_cmd);

private:
    static LRESULT CALLBACK wnd_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam);
    LRESULT handle_message(UINT msg, WPARAM wparam, LPARAM lparam);

    bool resolve_paths(std::string& error_message);
    bool create_main_window(HINSTANCE instance, int show_cmd, std::string& error_message);
    void init_webview2();
    void on_environment_created(HRESULT result, ICoreWebView2Environment* env);
    void on_controller_created(HRESULT result, ICoreWebView2Controller* controller);
    void on_navigation_completed(ICoreWebView2NavigationCompletedEventArgs* args);
    void on_web_message_received(ICoreWebView2WebMessageReceivedEventArgs* args);

    void update_webview_bounds();
    void trigger_smoke_failure(int exit_code, std::string_view stage, std::string_view message);
    void trigger_smoke_success(const ScopeRenderedInfo* info);
    void write_smoke_report(bool ok,
                            int exit_code,
                            bool timed_out,
                            std::string_view stage,
                            std::string_view message,
                            const ScopeRenderedInfo* render_info = nullptr,
                            const std::vector<ddea::app::Diagnostic>* diags = nullptr,
                            const std::vector<ddea::app::RunDiagnosticEntry>* run_diags = nullptr);
    void shutdown_webview_and_quit(int exit_code);
    void cleanup_temp_user_data_dir();

    std::optional<std::filesystem::path> show_open_file_dialog();
    std::optional<std::filesystem::path> show_open_dir_dialog();
    std::optional<std::filesystem::path> show_save_file_dialog(ddea::app::RawExportFormat fmt);

    HostLaunchConfig config_;
    std::filesystem::path exe_dir_;
    std::filesystem::path resolved_ui_dir_;
    std::filesystem::path resolved_user_data_dir_;
    bool cleanup_user_data_dir_ = false;
    bool using_dev_url_ = false;

    HWND hwnd_ = nullptr;
    Microsoft::WRL::ComPtr<ICoreWebView2Environment> webview_env_;
    Microsoft::WRL::ComPtr<ICoreWebView2Environment12> webview_env12_;
    Microsoft::WRL::ComPtr<ICoreWebView2Controller> webview_controller_;
    Microsoft::WRL::ComPtr<ICoreWebView2> webview_;
    Microsoft::WRL::ComPtr<ICoreWebView2_17> webview17_;
    EventRegistrationToken web_message_token_{};
    EventRegistrationToken nav_completed_token_{};

    BridgeTransport transport_;
    std::unique_ptr<BridgeProtocolHandler> protocol_;

    std::chrono::steady_clock::time_point start_time_;
    std::string smoke_stage_ = "init";
    UINT32 browser_pid_ = 0;
    bool fixture_sent_ = false;
    bool smoke_finished_ = false;
    bool report_written_ = false;
    bool a2_mode_active_ = false;
    bool shared_buffer_posted_ = false;
    std::size_t shared_buffer_bytes_ = 0;
    int exit_code_ = 0;
};

} // namespace ddea::host
