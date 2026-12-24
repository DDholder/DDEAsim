// Standalone timed consumer, linked only in the disposable benchmark tree.
#include <buck.hpp>
#include <ddea/kernel/project.hpp>
#include <ddea/kernel/transient.hpp>
#include <ddea/platform/recorder.hpp>
#include <chrono>
#include <iostream>

int wmain(int argc, wchar_t** argv) {
    using namespace ddea;
    using Clock = std::chrono::steady_clock;
    if (argc != 3) return 1;
    const std::filesystem::path file(argv[2]);
    const std::wstring mode(argv[1]);
    if (mode == L"stream" || mode == L"retain") {
        auto count = mode == L"stream" ? platform::Recorder::recover(file)
                                        : platform::Recorder::read_verified(file).size();
        std::cout << count << '\n';
        return count == 2001 ? 0 : 3;
    }
    platform::Diagnostics errors;
    const auto snapshot = platform::prepare_project(file, errors);
    if (!errors.empty()) return 2;
    double seconds, voltage, current;
    if (mode == L"kernel") {
        kernel::SwitchOptions options;
        options.tick_seconds = options.max_step = 1e-7;
        options.cache_capacity = 16;
        kernel::Transient plant(kernel::network_from_snapshot(snapshot, file.parent_path()), options);
        const kernel::Gates on{{"duty", true}}, off{{"duty", false}};
        const auto start = Clock::now();
        for (int t = 0; t < 200000; ++t) {
            if (t == 50000) plant.set_resistance("load", 6.0);
            plant.advance((t + 1) * 1e-7, t % 100 < 50 ? on : off);
        }
        seconds = std::chrono::duration<double>(Clock::now() - start).count();
        const auto point = plant.sample();
        voltage = point.voltages.at("out");
        current = point.storage.at("L1");
    } else {
        g1::BuckRun run;
        run.start(platform::encode_snapshot(snapshot), file.parent_path());
        platform::Json frame;
        const auto start = Clock::now();
        for (int i = 0; i < 2001; ++i) frame = run.step();
        seconds = std::chrono::duration<double>(Clock::now() - start).count();
        run.boundary("finish");
        voltage = frame.at("values").at("vout");
        current = frame.at("values").at("iL");
    }
    std::cout << platform::Json{{"seconds", seconds}, {"v", voltage}, {"i", current}} << '\n';
}
