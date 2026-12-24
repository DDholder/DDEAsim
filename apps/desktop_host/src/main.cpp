#include "host_window.hpp"

#include <windows.h>
#include <shellapi.h>

#include <cstdio>
#include <string>

namespace {

void ensure_stderr_if_unredirected() {
    const HANDLE h_err = GetStdHandle(STD_ERROR_HANDLE);
    if (h_err == nullptr || h_err == INVALID_HANDLE_VALUE || GetFileType(h_err) == FILE_TYPE_UNKNOWN) {
        if (AttachConsole(ATTACH_PARENT_PROCESS)) {
            FILE* f_out = nullptr;
            FILE* f_err = nullptr;
            freopen_s(&f_out, "CONOUT$", "w", stdout);
            freopen_s(&f_err, "CONOUT$", "w", stderr);
        }
    }
}

} // namespace

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, PWSTR, int show_cmd) {
    ensure_stderr_if_unredirected();

    const HRESULT com_hr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    if (FAILED(com_hr)) {
        std::fprintf(stderr, "[desktop_host] CoInitializeEx failed (HRESULT=%ld)\n", com_hr);
        return 4;
    }

    int argc = 0;
    wchar_t** argv = CommandLineToArgvW(GetCommandLineW(), &argc);

    ddea::host::HostLaunchConfig config;
    std::string parse_err;
    const bool parsed_ok = argv != nullptr && ddea::host::parse_launch_args(argc, argv, config, parse_err);
    if (argv != nullptr) {
        LocalFree(argv);
    }

    if (!parsed_ok) {
        std::fprintf(stderr, "[desktop_host] CLI error: %s\n", parse_err.c_str());
        CoUninitialize();
        return 1;
    }

    int exit_code = 0;
    {
        ddea::host::HostWindowApp app(std::move(config));
        exit_code = app.run(instance, show_cmd);
    }

    CoUninitialize();
    return exit_code;
}
