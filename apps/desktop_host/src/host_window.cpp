#include "host_window.hpp"

#include <commdlg.h>
#include <shlobj.h>
#include <shobjidl.h>

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <system_error>
#include <thread>

namespace ddea::host {
namespace {

namespace fs = std::filesystem;
using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;

constexpr UINT_PTR kSmokeWatchdogTimerId = 1001;
constexpr UINT_PTR kShmPollTimerId = 1002;
constexpr wchar_t kWindowClassName[] = L"DDEAsimDesktopHostWindow";
constexpr wchar_t kVirtualHostName[] = L"app.ddea.local";

std::string wide_to_utf8(std::wstring_view wide) {
    if (wide.empty()) return {};
    const int bytes = WideCharToMultiByte(
        CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), nullptr, 0, nullptr, nullptr);
    if (bytes <= 0) return {};
    std::string out(static_cast<std::size_t>(bytes), '\0');
    WideCharToMultiByte(
        CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), out.data(), bytes, nullptr, nullptr);
    return out;
}

std::wstring utf8_to_wide(std::string_view utf8) {
    if (utf8.empty()) return {};
    const int chars = MultiByteToWideChar(
        CP_UTF8, 0, utf8.data(), static_cast<int>(utf8.size()), nullptr, 0);
    if (chars <= 0) return {};
    std::wstring out(static_cast<std::size_t>(chars), L'\0');
    MultiByteToWideChar(
        CP_UTF8, 0, utf8.data(), static_cast<int>(utf8.size()), out.data(), chars);
    return out;
}

fs::path get_executable_dir() {
    std::wstring buf(MAX_PATH, L'\0');
    for (;;) {
        const DWORD len = GetModuleFileNameW(nullptr, buf.data(), static_cast<DWORD>(buf.size()));
        if (len == 0) return fs::current_path();
        if (len < buf.size() - 1) {
            buf.resize(len);
            return fs::path(buf).parent_path();
        }
        buf.resize(buf.size() * 2);
    }
}

std::optional<fs::path> find_ui_dist_from_roots(const std::vector<fs::path>& roots) {
    std::error_code ec;
    for (const auto& root : roots) {
        if (root.empty()) continue;
        fs::path cur = fs::weakly_canonical(root, ec);
        if (ec) {
            cur = root;
            ec.clear();
        }
        if (fs::is_regular_file(cur, ec)) {
            cur = cur.parent_path();
        }
        for (int depth = 0; depth < 8 && !cur.empty(); ++depth) {
            const fs::path candidate1 = cur / "ui" / "index.html";
            if (fs::is_regular_file(candidate1, ec)) {
                return candidate1.parent_path();
            }
            const fs::path candidate2 = cur / "ui" / "packages" / "workbench" / "dist" / "index.html";
            if (fs::is_regular_file(candidate2, ec)) {
                return candidate2.parent_path();
            }
            const fs::path parent = cur.parent_path();
            if (parent == cur) break;
            cur = parent;
        }
    }
    return std::nullopt;
}

fs::path default_interactive_user_data_dir() {
    PWSTR local_app_data = nullptr;
    fs::path base;
    if (SUCCEEDED(SHGetKnownFolderPath(FOLDERID_LocalAppData, 0, nullptr, &local_app_data)) &&
        local_app_data != nullptr) {
        base = fs::path(local_app_data);
        CoTaskMemFree(local_app_data);
    } else {
        base = fs::temp_directory_path();
    }
    return base / "DDEAsim" / "WebView2";
}

fs::path create_smoke_temp_user_data_dir() {
    std::error_code ec;
    fs::path tmp = fs::temp_directory_path(ec);
    if (ec || tmp.empty()) {
        tmp = get_executable_dir();
    }
    const DWORD pid = GetCurrentProcessId();
    const ULONGLONG tick = GetTickCount64();
    return tmp / ("ddea_smoke_" + std::to_string(pid) + "_" + std::to_string(tick));
}

void log_error_message(const std::string& msg) {
    std::fprintf(stderr, "[desktop_host] %s\n", msg.c_str());
    std::fflush(stderr);
    const std::wstring wmsg = utf8_to_wide("[desktop_host] " + msg + "\n");
    OutputDebugStringW(wmsg.c_str());
}

} // namespace

bool parse_launch_args(int argc, wchar_t** argv, HostLaunchConfig& config, std::string& error_message) {
    for (int i = 1; i < argc; ++i) {
        const std::wstring warg = argv[i] ? argv[i] : L"";
        const std::string arg = wide_to_utf8(warg);

        auto require_value = [&](std::wstring& out) -> bool {
            if (i + 1 >= argc || argv[i + 1] == nullptr) {
                error_message = "Missing value after CLI flag '" + arg + "'";
                return false;
            }
            out = argv[++i];
            return true;
        };

        if (arg == "--fixture") {
            std::wstring v;
            if (!require_value(v)) return false;
            config.fixture_path = fs::path(v);
        } else if (arg == "--run-dir") {
            std::wstring v;
            if (!require_value(v)) return false;
            config.run_dir = fs::path(v);
        } else if (arg == "--shm") {
            std::wstring v;
            if (!require_value(v)) return false;
            config.shm_name = wide_to_utf8(v);
        } else if (arg == "--mode") {
            std::wstring v;
            if (!require_value(v)) return false;
            const std::string m = wide_to_utf8(v);
            if (m != "circuit" && m != "control") {
                error_message = "Invalid --mode '" + m + "' (expected 'circuit' or 'control')";
                return false;
            }
            config.mode = m;
        } else if (arg == "--ui-dir") {
            std::wstring v;
            if (!require_value(v)) return false;
            config.ui_dir = fs::path(v);
        } else if (arg == "--dev-url") {
            std::wstring v;
            if (!require_value(v)) return false;
            config.dev_url = wide_to_utf8(v);
        } else if (arg == "--user-data-dir") {
            std::wstring v;
            if (!require_value(v)) return false;
            config.user_data_dir = fs::path(v);
        } else if (arg == "--smoke") {
            config.smoke = true;
        } else if (arg == "--smoke-timeout-ms") {
            std::wstring v;
            if (!require_value(v)) return false;
            const std::string num_s = wide_to_utf8(v);
            try {
                std::size_t idx = 0;
                const unsigned long long parsed = std::stoull(num_s, &idx);
                if (idx != num_s.size() || parsed == 0 || parsed > 3600000ULL) {
                    error_message = "Invalid --smoke-timeout-ms '" + num_s + "' (expected 1..3600000)";
                    return false;
                }
                config.smoke_timeout_ms = static_cast<std::uint32_t>(parsed);
            } catch (...) {
                error_message = "Invalid numeric value for --smoke-timeout-ms: '" + num_s + "'";
                return false;
            }
        } else if (arg == "--smoke-report") {
            std::wstring v;
            if (!require_value(v)) return false;
            config.smoke_report_path = fs::path(v);
        } else {
            error_message = "Unknown CLI argument: '" + arg + "'";
            return false;
        }
    }
    return true;
}

HostWindowApp::HostWindowApp(HostLaunchConfig config)
    : config_(std::move(config))
    , start_time_(std::chrono::steady_clock::now()) {}

HostWindowApp::~HostWindowApp() {
    cleanup_temp_user_data_dir();
}

int HostWindowApp::run(HINSTANCE instance, int show_cmd) {
    exe_dir_ = get_executable_dir();

    std::string err;
    if (!resolve_paths(err)) {
        log_error_message(err);
        if (config_.smoke) {
            write_smoke_report(false, 2, false, "resolve_paths", err);
        } else {
            MessageBoxW(nullptr, utf8_to_wide(err).c_str(), L"DDEAsim Desktop Host Error",
                        MB_OK | MB_ICONERROR);
        }
        cleanup_temp_user_data_dir();
        return 2;
    }

    std::vector<fs::path> search_roots;
    if (config_.run_dir.has_value()) {
        search_roots.push_back(*config_.run_dir);
    }
    if (config_.fixture_path.has_value()) {
        search_roots.push_back(*config_.fixture_path);
    }
    if (!resolved_ui_dir_.empty()) {
        search_roots.push_back(resolved_ui_dir_);
    }
    search_roots.push_back(exe_dir_);
    search_roots.push_back(fs::current_path());

    HostRuntimeCallbacks callbacks;
    callbacks.on_ui_ready = [this](const std::string& mode) {
        smoke_stage_ = "ui_ready";
        if (config_.shm_name.has_value()) {
            a2_mode_active_ = true;
            smoke_stage_ = "attaching_shm";
            fixture_sent_ = true;
            protocol_->attach_shm(*config_.shm_name);
        } else if (config_.run_dir.has_value()) {
            a2_mode_active_ = true;
            smoke_stage_ = "loading_run_dir";
            fixture_sent_ = true;
            protocol_->load_run_directory(*config_.run_dir);
        } else if (config_.fixture_path.has_value()) {
            std::error_code ec;
            if (fs::is_directory(*config_.fixture_path, ec)) {
                a2_mode_active_ = true;
            }
            smoke_stage_ = "loading_fixture";
            fixture_sent_ = true;
            protocol_->load_fixture_file(*config_.fixture_path);
        } else if (config_.smoke) {
            ScopeRenderedInfo empty_info;
            empty_info.fixture_id = "none(" + mode + ")";
            trigger_smoke_success(&empty_info);
        }
    };
    callbacks.on_fixture_loaded = [this](const std::string& /*fixture_id*/, const fs::path& /*path*/) {
        smoke_stage_ = "waiting_scope_rendered";
    };
    callbacks.on_fixture_error = [this](const std::string& source,
                                        const std::vector<ddea::app::Diagnostic>& diags) {
        if (config_.smoke && !smoke_finished_) {
            const std::string msg =
                diags.empty() ? ("Fixture error from " + source) : diags.front().message;
            write_smoke_report(false, 2, false, "fixture_error", msg, nullptr, &diags);
            smoke_finished_ = true;
            shutdown_webview_and_quit(2);
        }
    };
    callbacks.on_run_loaded = [this](const ddea::app::RunDirectoryResult& /*result*/) {
        a2_mode_active_ = true;
        smoke_stage_ = "waiting_scope_rendered";
    };
    callbacks.on_run_error = [this](const std::string& source,
                                    const std::vector<ddea::app::RunDiagnosticEntry>& diags) {
        if (config_.smoke && !smoke_finished_) {
            const std::string msg =
                diags.empty() ? ("Run error from " + source) : diags.front().message;
            write_smoke_report(false, 2, false, "run_error", msg, nullptr, nullptr, &diags);
            smoke_finished_ = true;
            shutdown_webview_and_quit(2);
        }
    };
    callbacks.on_shared_buffer_posted = [this](std::size_t byte_length, const nlohmann::json& /*metadata*/) {
        shared_buffer_posted_ = true;
        shared_buffer_bytes_ = byte_length;
    };
    callbacks.on_shm_attached = [this](bool attached, std::uint32_t poll_interval_ms) {
        if (!hwnd_) return;
        if (attached) {
            SetTimer(hwnd_, kShmPollTimerId, std::max<std::uint32_t>(16, poll_interval_ms), nullptr);
        } else {
            KillTimer(hwnd_, kShmPollTimerId);
        }
    };
    callbacks.on_scope_rendered = [this](const ScopeRenderedInfo& info) {
        const bool has_target =
            config_.shm_name.has_value() || config_.run_dir.has_value() || config_.fixture_path.has_value();
        if (config_.smoke && !smoke_finished_) {
            if (!has_target || fixture_sent_) {
                smoke_stage_ = "scope.rendered";
                trigger_smoke_success(&info);
            }
        }
    };
    callbacks.pick_open_file = [this]() { return show_open_file_dialog(); };
    callbacks.pick_open_dir = [this]() { return show_open_dir_dialog(); };
    callbacks.pick_save_file = [this](ddea::app::RawExportFormat fmt) {
        return show_save_file_dialog(fmt);
    };

    protocol_ = std::make_unique<BridgeProtocolHandler>(
        transport_, config_.smoke, std::move(search_roots), std::move(callbacks));

    if (!create_main_window(instance, show_cmd, err)) {
        log_error_message(err);
        if (config_.smoke) {
            write_smoke_report(false, 4, false, "create_window", err);
        }
        cleanup_temp_user_data_dir();
        return 4;
    }

    if (config_.smoke) {
        SetTimer(hwnd_, kSmokeWatchdogTimerId, config_.smoke_timeout_ms, nullptr);
    }

    smoke_stage_ = "init_webview2";
    init_webview2();

    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    protocol_.reset();

    // Ensure WebView2 COM references are released before deleting temp user-data-dir.
    HANDLE browser_proc = nullptr;
    if (cleanup_user_data_dir_ && browser_pid_ != 0) {
        browser_proc = OpenProcess(SYNCHRONIZE, FALSE, browser_pid_);
    }
    if (webview_controller_) {
        webview_controller_->Close();
    }
    webview17_.Reset();
    webview_.Reset();
    webview_controller_.Reset();
    webview_env12_.Reset();
    webview_env_.Reset();

    if (browser_proc != nullptr) {
        WaitForSingleObject(browser_proc, 4000);
        CloseHandle(browser_proc);
    }

    cleanup_temp_user_data_dir();
    return exit_code_;
}

bool HostWindowApp::resolve_paths(std::string& error_message) {
    std::error_code ec;

    if (config_.user_data_dir.has_value()) {
        resolved_user_data_dir_ = fs::absolute(*config_.user_data_dir, ec);
        if (ec) resolved_user_data_dir_ = *config_.user_data_dir;
        cleanup_user_data_dir_ = false;
    } else if (config_.smoke) {
        resolved_user_data_dir_ = create_smoke_temp_user_data_dir();
        cleanup_user_data_dir_ = true;
    } else {
        resolved_user_data_dir_ = default_interactive_user_data_dir();
        cleanup_user_data_dir_ = false;
    }

    fs::create_directories(resolved_user_data_dir_, ec);
    if (ec) {
        error_message = "Failed creating WebView2 user-data-dir '" +
                        path_to_utf8(resolved_user_data_dir_) + "': " + ec.message();
        return false;
    }

    if (config_.dev_url.has_value() && !config_.dev_url->empty()) {
        using_dev_url_ = true;
        return true;
    }

    using_dev_url_ = false;
    if (config_.ui_dir.has_value()) {
        const fs::path candidate = fs::absolute(*config_.ui_dir, ec);
        resolved_ui_dir_ = ec ? *config_.ui_dir : candidate;
        const fs::path index_html = resolved_ui_dir_ / "index.html";
        if (!fs::is_regular_file(index_html, ec)) {
            error_message = "UI dist not found at '" + path_to_utf8(index_html) +
                            "'; run pnpm --filter @ddea/workbench build";
            return false;
        }
        return true;
    }

    const auto found = find_ui_dist_from_roots({exe_dir_, fs::current_path()});
    if (!found.has_value()) {
        error_message =
            "UI dist not found (missing <ui_dir>/index.html); run pnpm --filter @ddea/workbench build "
            "or pass --ui-dir <path>";
        return false;
    }
    resolved_ui_dir_ = *found;
    return true;
}

bool HostWindowApp::create_main_window(HINSTANCE instance, int show_cmd, std::string& error_message) {
    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = &HostWindowApp::wnd_proc;
    wc.hInstance = instance;
    wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_WINDOW + 1);
    wc.lpszClassName = kWindowClassName;

    if (!RegisterClassExW(&wc) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) {
        error_message = "RegisterClassExW failed with Win32 error " + std::to_string(GetLastError());
        return false;
    }

    const std::wstring title = config_.mode == "control"
        ? L"DDEAsim Workbench [control]"
        : L"DDEAsim Workbench [circuit]";

    hwnd_ = CreateWindowExW(
        0,
        kWindowClassName,
        title.c_str(),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        1360,
        860,
        nullptr,
        nullptr,
        instance,
        this);

    if (!hwnd_) {
        error_message = "CreateWindowExW failed with Win32 error " + std::to_string(GetLastError());
        return false;
    }

    ShowWindow(hwnd_, config_.smoke ? SW_SHOWNOACTIVATE : show_cmd);
    UpdateWindow(hwnd_);
    return true;
}

void HostWindowApp::init_webview2() {
    const std::wstring user_data_w = resolved_user_data_dir_.wstring();
    const HRESULT hr = CreateCoreWebView2EnvironmentWithOptions(
        nullptr,
        user_data_w.c_str(),
        nullptr,
        Callback<ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler>(
            [this](HRESULT result, ICoreWebView2Environment* env) -> HRESULT {
                on_environment_created(result, env);
                return S_OK;
            })
            .Get());

    if (FAILED(hr)) {
        const std::string msg =
            "CreateCoreWebView2EnvironmentWithOptions failed (HRESULT=" + std::to_string(hr) + ")";
        log_error_message(msg);
        if (config_.smoke) {
            trigger_smoke_failure(4, "webview2_env", msg);
        } else {
            MessageBoxW(hwnd_, utf8_to_wide(msg).c_str(), L"WebView2 Initialization Error",
                        MB_OK | MB_ICONERROR);
            shutdown_webview_and_quit(4);
        }
    }
}

void HostWindowApp::on_environment_created(HRESULT result, ICoreWebView2Environment* env) {
    if (FAILED(result) || !env) {
        const std::string msg =
            "WebView2 environment creation failed (HRESULT=" + std::to_string(result) + ")";
        log_error_message(msg);
        if (config_.smoke) {
            trigger_smoke_failure(4, "webview2_env_callback", msg);
        } else {
            MessageBoxW(hwnd_, utf8_to_wide(msg).c_str(), L"WebView2 Initialization Error",
                        MB_OK | MB_ICONERROR);
            shutdown_webview_and_quit(4);
        }
        return;
    }

    webview_env_ = env;
    if (FAILED(webview_env_.As(&webview_env12_))) {
        webview_env12_.Reset();
    }

    smoke_stage_ = "creating_controller";
    const HRESULT hr = env->CreateCoreWebView2Controller(
        hwnd_,
        Callback<ICoreWebView2CreateCoreWebView2ControllerCompletedHandler>(
            [this](HRESULT ctrl_res, ICoreWebView2Controller* controller) -> HRESULT {
                on_controller_created(ctrl_res, controller);
                return S_OK;
            })
            .Get());

    if (FAILED(hr)) {
        const std::string msg =
            "CreateCoreWebView2Controller failed (HRESULT=" + std::to_string(hr) + ")";
        log_error_message(msg);
        if (config_.smoke) {
            trigger_smoke_failure(4, "webview2_controller", msg);
        } else {
            shutdown_webview_and_quit(4);
        }
    }
}

void HostWindowApp::on_controller_created(HRESULT result, ICoreWebView2Controller* controller) {
    if (FAILED(result) || !controller) {
        const std::string msg =
            "WebView2 controller creation failed (HRESULT=" + std::to_string(result) + ")";
        log_error_message(msg);
        if (config_.smoke) {
            trigger_smoke_failure(4, "webview2_controller_callback", msg);
        } else {
            shutdown_webview_and_quit(4);
        }
        return;
    }

    webview_controller_ = controller;
    webview_controller_->get_CoreWebView2(&webview_);
    if (!webview_) {
        if (config_.smoke) {
            trigger_smoke_failure(4, "webview2_get_core", "get_CoreWebView2 returned null");
        } else {
            shutdown_webview_and_quit(4);
        }
        return;
    }
    if (FAILED(webview_.As(&webview17_))) {
        webview17_.Reset();
    }
    webview_->get_BrowserProcessId(&browser_pid_);

    update_webview_bounds();

    ComPtr<ICoreWebView2Settings> settings;
    if (SUCCEEDED(webview_->get_Settings(&settings)) && settings) {
        settings->put_IsStatusBarEnabled(FALSE);
        if (config_.smoke) {
            settings->put_AreDefaultScriptDialogsEnabled(FALSE);
        }
    }

    transport_.set_json_sender([this](const std::string& utf8_json) -> bool {
        if (!webview_) return false;
        const std::wstring wide_json = utf8_to_wide(utf8_json);
        return SUCCEEDED(webview_->PostWebMessageAsJson(wide_json.c_str()));
    });

    if (webview_env12_ && webview17_) {
        transport_.set_shared_buffer_sender(
            [this](std::string_view /*name*/,
                   std::span<const std::uint8_t> data,
                   const nlohmann::json& metadata) -> bool {
                if (!webview_env12_ || !webview17_ || data.empty()) {
                    return false;
                }
                ComPtr<ICoreWebView2SharedBuffer> sb;
                HRESULT hr = webview_env12_->CreateSharedBuffer(
                    static_cast<UINT64>(data.size()), &sb);
                if (FAILED(hr) || !sb) {
                    return false;
                }
                BYTE* dst = nullptr;
                hr = sb->get_Buffer(&dst);
                if (FAILED(hr) || !dst) {
                    return false;
                }
                std::memcpy(dst, data.data(), data.size());

                const std::string meta_utf8 =
                    metadata.dump(-1, ' ', false, nlohmann::json::error_handler_t::replace);
                const std::wstring meta_wide = utf8_to_wide(meta_utf8);
                hr = webview17_->PostSharedBufferToScript(
                    sb.Get(),
                    COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
                    meta_wide.c_str());
                // Do NOT call sb->Close() here; release only local ComPtr so WebView2
                // keeps the mapping alive until JS calls releaseBuffer(buf).
                return SUCCEEDED(hr);
            });
    } else {
        log_error_message("WebView2 ICoreWebView2Environment12 / ICoreWebView2_17 unavailable; falling back to inline mode");
    }

    webview_->add_WebMessageReceived(
        Callback<ICoreWebView2WebMessageReceivedEventHandler>(
            [this](ICoreWebView2*, ICoreWebView2WebMessageReceivedEventArgs* args) -> HRESULT {
                on_web_message_received(args);
                return S_OK;
            })
            .Get(),
        &web_message_token_);

    webview_->add_NavigationCompleted(
        Callback<ICoreWebView2NavigationCompletedEventHandler>(
            [this](ICoreWebView2*, ICoreWebView2NavigationCompletedEventArgs* args) -> HRESULT {
                on_navigation_completed(args);
                return S_OK;
            })
            .Get(),
        &nav_completed_token_);

    std::wstring target_url;
    if (using_dev_url_) {
        std::string url = *config_.dev_url;
        if (config_.mode == "control" && url.find("mode=") == std::string::npos) {
            url += (url.find('?') == std::string::npos ? "?mode=control" : "&mode=control");
        }
        target_url = utf8_to_wide(url);
    } else {
        ComPtr<ICoreWebView2_3> webview3;
        if (FAILED(webview_.As(&webview3)) || !webview3) {
            const std::string msg = "ICoreWebView2_3 interface unavailable for virtual host mapping";
            log_error_message(msg);
            if (config_.smoke) {
                trigger_smoke_failure(4, "virtual_host_qi", msg);
            } else {
                shutdown_webview_and_quit(4);
            }
            return;
        }

        const std::wstring ui_dir_w = resolved_ui_dir_.wstring();
        const HRESULT map_hr = webview3->SetVirtualHostNameToFolderMapping(
            kVirtualHostName,
            ui_dir_w.c_str(),
            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW);
        if (FAILED(map_hr)) {
            const std::string msg =
                "SetVirtualHostNameToFolderMapping failed (HRESULT=" + std::to_string(map_hr) + ")";
            log_error_message(msg);
            if (config_.smoke) {
                trigger_smoke_failure(4, "virtual_host_map", msg);
            } else {
                shutdown_webview_and_quit(4);
            }
            return;
        }

        target_url = std::wstring(L"https://") + kVirtualHostName + L"/index.html";
        if (config_.mode == "control") {
            target_url += L"?mode=control";
        }
    }

    smoke_stage_ = "navigating";
    const HRESULT nav_hr = webview_->Navigate(target_url.c_str());
    if (FAILED(nav_hr)) {
        const std::string msg = "WebView2 Navigate failed (HRESULT=" + std::to_string(nav_hr) + ")";
        log_error_message(msg);
        if (config_.smoke) {
            trigger_smoke_failure(4, "navigate", msg);
        }
    }
}

void HostWindowApp::on_navigation_completed(ICoreWebView2NavigationCompletedEventArgs* args) {
    if (!args) return;
    BOOL success = FALSE;
    args->get_IsSuccess(&success);
    if (!success) {
        COREWEBVIEW2_WEB_ERROR_STATUS status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
        args->get_WebErrorStatus(&status);
        const std::string msg =
            "WebView2 navigation failed (WebErrorStatus=" + std::to_string(static_cast<int>(status)) + ")";
        log_error_message(msg);
        if (config_.smoke && !smoke_finished_) {
            trigger_smoke_failure(2, "navigation_failed", msg);
        }
    }
}

void HostWindowApp::on_web_message_received(ICoreWebView2WebMessageReceivedEventArgs* args) {
    if (!args || !protocol_) return;
    LPWSTR json_ptr = nullptr;
    if (SUCCEEDED(args->get_WebMessageAsJson(&json_ptr)) && json_ptr != nullptr) {
        const std::string utf8 = wide_to_utf8(json_ptr);
        CoTaskMemFree(json_ptr);
        protocol_->handle_web_message_json(utf8);
    }
}

void HostWindowApp::update_webview_bounds() {
    if (!webview_controller_ || !hwnd_) return;
    RECT bounds{};
    GetClientRect(hwnd_, &bounds);
    webview_controller_->put_Bounds(bounds);
}

void HostWindowApp::trigger_smoke_failure(int exit_code,
                                          std::string_view stage,
                                          std::string_view message) {
    if (smoke_finished_) return;
    smoke_finished_ = true;
    write_smoke_report(false, exit_code, false, stage, message);
    shutdown_webview_and_quit(exit_code);
}

void HostWindowApp::trigger_smoke_success(const ScopeRenderedInfo* info) {
    if (smoke_finished_) return;
    smoke_finished_ = true;
    const std::string final_stage =
        (smoke_stage_ == "scope.rendered") ? "scope.rendered" : smoke_stage_;
    write_smoke_report(true, 0, false, final_stage, "Smoke verification passed", info);
    shutdown_webview_and_quit(0);
}

void HostWindowApp::write_smoke_report(bool ok,
                                       int exit_code,
                                       bool timed_out,
                                       std::string_view stage,
                                       std::string_view message,
                                       const ScopeRenderedInfo* render_info,
                                       const std::vector<ddea::app::Diagnostic>* diags,
                                       const std::vector<ddea::app::RunDiagnosticEntry>* run_diags) {
    if (!config_.smoke_report_path.has_value() || report_written_) {
        return;
    }
    report_written_ = true;

    const auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now() - start_time_);
    const bool scope_rendered = ok && (stage == "scope.rendered");

    nlohmann::json report{
        {"ok", ok},
        {"exitCode", exit_code},
        {"timedOut", timed_out},
        {"stage", std::string(stage)},
        {"scopeRendered", scope_rendered},
        {"message", std::string(message)},
        {"mode", config_.mode},
        {"uiDir", path_to_utf8(resolved_ui_dir_)},
        {"userDataDir", path_to_utf8(resolved_user_data_dir_)},
        {"elapsedMs", elapsed.count()},
    };

    if (config_.fixture_path.has_value()) {
        report["fixturePath"] = path_to_utf8(*config_.fixture_path);
    }
    if (config_.run_dir.has_value()) {
        report["runDir"] = path_to_utf8(*config_.run_dir);
    }
    if (config_.shm_name.has_value()) {
        report["shmName"] = *config_.shm_name;
    }
    if (render_info != nullptr) {
        report["fixtureId"] = render_info->fixture_id;
        report["signalCount"] = render_info->signal_count;
        report["renderedVertexCount"] = render_info->rendered_vertex_count;
        report["rawSampleCount"] = render_info->raw_sample_count;
    }

    const bool include_a2_fields =
        a2_mode_active_ ||
        shared_buffer_posted_ ||
        (render_info != nullptr &&
         (render_info->shared_buffer_received ||
          render_info->incomplete_banner_rendered ||
          render_info->verified_prefix_d.has_value()));

    if (include_a2_fields) {
        report["sharedBufferPosted"] = shared_buffer_posted_;
        report["sharedBufferBytes"] = shared_buffer_bytes_;
        if (render_info != nullptr) {
            report["sharedBufferReceived"] = render_info->shared_buffer_received;
            report["envelopeSignalCount"] = render_info->envelope_signal_count;
            report["envelopeBucketCount"] = render_info->envelope_bucket_count;
            report["incompleteBannerRendered"] = render_info->incomplete_banner_rendered;
            report["incompleteBannerText"] = render_info->incomplete_banner_text;
            if (render_info->verified_prefix_d.has_value()) {
                report["verifiedPrefixD"] = *render_info->verified_prefix_d;
            }
            if (render_info->is_complete.has_value()) {
                report["isComplete"] = *render_info->is_complete;
            }
            if (render_info->diagnostic_count.has_value()) {
                report["diagnosticCount"] = *render_info->diagnostic_count;
            }
        }
    }

    if (diags != nullptr && !diags->empty()) {
        nlohmann::json arr = nlohmann::json::array();
        for (const auto& d : *diags) {
            arr.push_back(ddea::app::to_json(d));
        }
        report["diagnostics"] = std::move(arr);
    } else if (run_diags != nullptr && !run_diags->empty()) {
        nlohmann::json arr = nlohmann::json::array();
        for (const auto& d : *run_diags) {
            arr.push_back(ddea::app::to_json(d));
        }
        report["diagnostics"] = std::move(arr);
    }

    std::error_code ec;
    const fs::path& out_path = *config_.smoke_report_path;
    if (!out_path.parent_path().empty()) {
        fs::create_directories(out_path.parent_path(), ec);
    }
    std::ofstream out(out_path, std::ios::binary | std::ios::trunc);
    if (out) {
        out << report.dump(2, ' ', false, nlohmann::json::error_handler_t::replace) << '\n';
    }
}

void HostWindowApp::shutdown_webview_and_quit(int exit_code) {
    exit_code_ = exit_code;
    if (hwnd_) {
        KillTimer(hwnd_, kSmokeWatchdogTimerId);
        KillTimer(hwnd_, kShmPollTimerId);
    }
    if (webview_controller_) {
        webview_controller_->Close();
        webview_controller_.Reset();
    }
    webview17_.Reset();
    webview_.Reset();
    webview_env12_.Reset();
    webview_env_.Reset();
    if (hwnd_) {
        DestroyWindow(hwnd_);
        hwnd_ = nullptr;
    } else {
        PostQuitMessage(exit_code_);
    }
}

void HostWindowApp::cleanup_temp_user_data_dir() {
    if (!cleanup_user_data_dir_ || resolved_user_data_dir_.empty()) {
        return;
    }
    cleanup_user_data_dir_ = false;
    std::error_code ec;
    for (int attempt = 0; attempt < 25; ++attempt) {
        ec.clear();
        fs::remove_all(resolved_user_data_dir_, ec);
        std::error_code exists_ec;
        if (!fs::exists(resolved_user_data_dir_, exists_ec)) {
            return;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(100));
    }
}

std::optional<fs::path> HostWindowApp::show_open_file_dialog() {
    if (config_.smoke) {
        return std::nullopt;
    }
    std::wstring file_buf(4096, L'\0');
    OPENFILENAMEW ofn{};
    ofn.lStructSize = sizeof(ofn);
    ofn.hwndOwner = hwnd_;
    ofn.lpstrFilter =
        L"DDEAsim Fixtures (*.json;*.raw.json;*.ddec;*.ddea)\0*.json;*.raw.json;*.ddec;*.ddea\0All Files (*.*)\0*.*\0";
    ofn.lpstrFile = file_buf.data();
    ofn.nMaxFile = static_cast<DWORD>(file_buf.size());
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if (!GetOpenFileNameW(&ofn)) {
        return std::nullopt;
    }
    return fs::path(file_buf.c_str());
}

std::optional<fs::path> HostWindowApp::show_open_dir_dialog() {
    if (config_.smoke) {
        return std::nullopt;
    }
    ComPtr<IFileOpenDialog> dlg;
    HRESULT hr = CoCreateInstance(
        CLSID_FileOpenDialog, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&dlg));
    if (FAILED(hr) || !dlg) {
        return std::nullopt;
    }
    DWORD opts = 0;
    if (SUCCEEDED(dlg->GetOptions(&opts))) {
        dlg->SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
    }
    dlg->SetTitle(L"Open DDEAsim Run Directory");
    hr = dlg->Show(hwnd_);
    if (FAILED(hr)) {
        return std::nullopt;
    }
    ComPtr<IShellItem> item;
    hr = dlg->GetResult(&item);
    if (FAILED(hr) || !item) {
        return std::nullopt;
    }
    PWSTR path_ptr = nullptr;
    hr = item->GetDisplayName(SIGDN_FILESYSPATH, &path_ptr);
    if (FAILED(hr) || !path_ptr) {
        return std::nullopt;
    }
    fs::path selected(path_ptr);
    CoTaskMemFree(path_ptr);
    return selected;
}

std::optional<fs::path> HostWindowApp::show_save_file_dialog(ddea::app::RawExportFormat fmt) {
    if (config_.smoke) {
        return std::nullopt;
    }
    std::wstring file_buf(4096, L'\0');
    const std::wstring default_name =
        fmt == ddea::app::RawExportFormat::Json ? L"waveform.raw.json" : L"waveform.raw.csv";
    std::copy(default_name.begin(), default_name.end(), file_buf.begin());

    OPENFILENAMEW ofn{};
    ofn.lStructSize = sizeof(ofn);
    ofn.hwndOwner = hwnd_;
    if (fmt == ddea::app::RawExportFormat::Json) {
        ofn.lpstrFilter = L"Raw Waveform JSON (*.raw.json;*.json)\0*.raw.json;*.json\0All Files (*.*)\0*.*\0";
        ofn.lpstrDefExt = L"json";
    } else {
        ofn.lpstrFilter = L"Raw Waveform CSV (*.csv)\0*.csv\0All Files (*.*)\0*.*\0";
        ofn.lpstrDefExt = L"csv";
    }
    ofn.lpstrFile = file_buf.data();
    ofn.nMaxFile = static_cast<DWORD>(file_buf.size());
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if (!GetSaveFileNameW(&ofn)) {
        return std::nullopt;
    }
    return fs::path(file_buf.c_str());
}

LRESULT CALLBACK HostWindowApp::wnd_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    HostWindowApp* self = nullptr;
    if (msg == WM_NCCREATE) {
        auto* cs = reinterpret_cast<CREATESTRUCTW*>(lparam);
        self = static_cast<HostWindowApp*>(cs->lpCreateParams);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(self));
        if (self) {
            self->hwnd_ = hwnd;
        }
    } else {
        self = reinterpret_cast<HostWindowApp*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    }

    if (self) {
        return self->handle_message(msg, wparam, lparam);
    }
    return DefWindowProcW(hwnd, msg, wparam, lparam);
}

LRESULT HostWindowApp::handle_message(UINT msg, WPARAM wparam, LPARAM lparam) {
    switch (msg) {
    case WM_SIZE:
        update_webview_bounds();
        return 0;

    case WM_TIMER:
        if (wparam == kShmPollTimerId && protocol_) {
            protocol_->poll_shm();
            return 0;
        }
        if (wparam == kSmokeWatchdogTimerId && config_.smoke && !smoke_finished_) {
            smoke_finished_ = true;
            const std::string timeout_msg =
                "Smoke watchdog timed out after " + std::to_string(config_.smoke_timeout_ms) +
                " ms at stage '" + smoke_stage_ + "'";
            log_error_message(timeout_msg);
            write_smoke_report(false, 5, true, smoke_stage_, timeout_msg);
            shutdown_webview_and_quit(5);
            return 0;
        }
        break;

    case WM_CLOSE:
        if (config_.smoke && !smoke_finished_) {
            smoke_finished_ = true;
            write_smoke_report(false, 4, false, smoke_stage_, "Window closed before smoke completion");
            exit_code_ = 4;
        }
        DestroyWindow(hwnd_);
        hwnd_ = nullptr;
        return 0;

    case WM_DESTROY:
        KillTimer(hwnd_, kSmokeWatchdogTimerId);
        KillTimer(hwnd_, kShmPollTimerId);
        hwnd_ = nullptr;
        PostQuitMessage(exit_code_);
        return 0;

    default:
        break;
    }
    return DefWindowProcW(hwnd_, msg, wparam, lparam);
}

} // namespace ddea::host
