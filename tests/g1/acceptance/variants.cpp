#include <buck.hpp>
#include <controller.hpp>
#include <ddea/app/minmax_envelope.hpp>
#include <ddea/kernel/project.hpp>
#include <ddea/kernel/transient.hpp>
#include <ddea/platform/recorder.hpp>

#include <algorithm>
#include <cmath>
#include <filesystem>
#include <iostream>
#include <stdexcept>
#include <vector>

namespace {
using namespace ddea;
using platform::Json;
namespace fs = std::filesystem;

void require(bool ok, const char* message) {
    if (!ok) throw std::runtime_error(message);
}

struct Stats {
    double peak = 0, sum = 0;
    int count = 0;
    void add(const Json& frame) {
        for (const auto& row : frame.at("trace")) {
            const double v = row.at(1);
            peak = std::max(peak, v);
            if (count >= 190000) sum += (count == 190000 || count == 200000) ? v / 2 : v;
            ++count;
        }
    }
};

// With two dead ticks the first rising edge would be at tick 2. Assert a
// fault exactly there and keep it through period zero; only D1 may freewheel.
void verify_protection(const Json& input, const fs::path& root) {
    platform::Diagnostics errors;
    const auto snapshot = platform::verify_snapshot(input, root, errors);
    require(errors.empty(), "invalid protection test input");
    kernel::Transient plant(kernel::network_from_snapshot(snapshot, root));
    g1::Controller control(true, false, true, 2);
    for (std::uint64_t t = 0; t < 110; ++t) {
        const auto out = control.step(t, plant.sample().voltages.at("out"), t >= 2 && t < 100);
        require(!out.low && out.high == (t >= 102), "fault or dead time bypassed");
        plant.advance((t + 1) * 1e-7, {{"duty", out.high}});
        if (t == 99) require(std::abs(plant.sample().storage.at("L1")) < 1e-7, "fault did not stop current");
    }
    require(control.calls() == 2 && plant.sample().storage.at("L1") > 0.05, "fault recovery failed");
}

// Exercise a real preview consumer and a deliberately small record queue on
// the same committed samples. Neither path may affect controller decisions.
void verify(const fs::path& source, const fs::path& root, const fs::path& dest) {
    platform::Diagnostics errors;
    const auto input = platform::read_json(source / "snapshot" / "input.json", errors);
    require(errors.empty(), "invalid snapshot");
    const auto expected = platform::Recorder::read_verified(source);
    require(expected.size() == 2001, "missing input commits");
    verify_protection(input, root);
    g1::BuckRun perturbed({.cache=false, .inject_rejected=true});
    g1::BuckRun refined({.refine=true});
    perturbed.start(input, root);
    refined.start(input, root);
    app::MultiResEnvelopeCache preview;
    preview.configure({"s", 1e-7, 0}, {{"vout", "Voltage", app::SignalQuantity::Voltage, "V", "analog"}});
    require(fs::create_directory(dest), "expected fresh record directory");
    platform::Recorder recorder(dest, 17, 1);
    std::vector<Json> burst;
    Stats normal, fine;
    for (const auto& frame : expected) {
        auto actual = perturbed.step();
        require(actual == frame, "rejection or cache policy changed a committed frame");
        for (const auto& row : actual.at("trace")) {
            preview.append_sample(0, {row.at(0).get<double>(), app::SampleSide::Continuous, row.at(1).get<double>()});
        }
        if (actual.at("s").get<unsigned>() % 250 == 0) {
            const auto image = preview.build_screen_envelope(0, actual.at("time"), 640);
            require(!image.signals.at(0).buckets.empty(), "empty live preview");
        }
        // A burst rather than a sleep or an assumed disk speed. Count actual
        // queue saturation; 2001 commits leave a 12-frame tail in block 118.
        burst.push_back(std::move(actual));
        if (burst.size() == 68 || &frame == &expected.back()) {
            for (auto& item : burst) recorder.push(std::move(item));
            burst.clear();
        }
        normal.add(frame);
        fine.add(refined.step());
    }
    recorder.flush();
    require(recorder.backpressure_count() > 0, "no record backpressure exercised");
    require(recorder.durable() == expected.size() && platform::Recorder::read_verified(dest) == expected,
            "record queue or short tail changed trajectory");
    require(normal.count == 200001 && fine.count == normal.count && preview.raw_samples(0).size() == 200001,
            "missing trace samples");
    require(std::abs(normal.peak / fine.peak - 1) <= 0.005 && std::abs(normal.sum / fine.sum - 1) <= 0.005,
            "refinement exceeded voltage threshold");
    std::cout << Json{{"ok", true}, {"commits", expected.size()}, {"previewSamples", normal.count},
                      {"backpressureCount", recorder.backpressure_count()}, {"faultRecovery", true},
                      {"peak", normal.peak}, {"refinedPeak", fine.peak}, {"mean", normal.sum / 10000},
                      {"refinedMean", fine.sum / 10000}}.dump() << '\n';
}
} // namespace

int wmain(int argc, wchar_t** argv) {
    try {
        require(argc == 4, "expected record, project root and fresh destination");
        verify(argv[1], argv[2], argv[3]);
        return 0;
    } catch (const std::exception& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
}
