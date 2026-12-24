#include <ddea/platform/recorder.hpp>

#include <fstream>
#include <iostream>
#include <limits>
#include <random>
#include <stdexcept>

using namespace ddea::platform;
namespace fs = std::filesystem;

namespace {
void check(bool ok, const char* message) {
    if (!ok) throw std::runtime_error(message);
}

template<class F>
void expect_error(F operation, const char* message) {
    try { operation(); } catch (const std::runtime_error&) { return; }
    throw std::runtime_error(message);
}

struct Scratch {
    fs::path path = fs::temp_directory_path() / ("ddea-recorder-" + std::to_string(std::random_device{}()));
    Scratch() { check(fs::create_directory(path), "Cannot create scratch directory"); }
    ~Scratch() { std::error_code ec; fs::remove_all(path, ec); }
};

Json frame(int s) {
    return {{"s", s}, {"time", ((s - 1) / 2) * 1e-6}, {"microstep", (s - 1) % 2},
            {"values", {{"y", s * 0.25}}}, {"units", {{"y", "V"}}}, {"events", Json::array()}};
}

Json transition(int s) {
    auto sample = frame(s);
    sample["events"] = Json::array({{{"left", 0.1}, {"right", 0.5}, {"source", "pi"}, {"priority", 7}},
                                    {{"left", 0.5}, {"right", 0.9}, {"source", "pwm"}}});
    return sample;
}

Json read_json_file(const fs::path& path) {
    std::ifstream in(path, std::ios::binary);
    return Json::parse(in);
}

void prefix(const fs::path& dir, const std::vector<Json>& expected) {
    check(Recorder::recover(dir) == expected.size(), "Wrong recovery boundary");
    check(Recorder::read_verified(dir) == expected, "Wrong verified frame prefix");
}

void test_pause_and_resume() {
    Scratch run;
    const auto waves = run.path / "waves";
    {
        Recorder recorder(run.path, 3, 1);
        recorder.flush();
        prefix(run.path, {});
        recorder.push(frame(1));
        recorder.push(transition(2));
        check(recorder.durable() == 0, "Unflushed tail published early");
        recorder.flush();
        recorder.flush();
        check(recorder.durable() == 2, "Tail not published on pause");
        prefix(run.path, {frame(1), transition(2)});
        const auto wave = read_json_file(waves / "1.json");
        check(wave.at("timeUnit") == "s" && wave.at("signals").at("y") == "V", "Lost time or signal units");
        std::ifstream log(run.path / "events.jsonl");
        for (int i = 0; i < 2; ++i) {
            std::string line;
            std::getline(log, line);
            const auto event = Json::parse(line);
            check(event.at("s") == 2 && event.at("time") == 0.0 && event.at("microstep") == 1 &&
                  event.at("eventIndex") == i && event.at("left") == (i ? 0.5 : 0.1) &&
                  event.at("right") == (i ? 0.9 : 0.5) && event.at("source") == (i ? "pwm" : "pi"),
                  "Lost event identity, order or sides");
        }
        log.close();
        for (int i = 3; i <= 5; ++i) recorder.push(frame(i));
        recorder.flush();
        const auto coverage = read_json_file(waves / "2.index.json").at("events");
        check(coverage.at("first") == 3 && coverage.at("last") == 5 && coverage.at("count") == 0 &&
              coverage.at("bytes") == 0 && coverage.at("offset") == fs::file_size(run.path / "events.jsonl"),
              "Missing explicit empty event interval");
        recorder.push(transition(6)); // destructor flush
    }
    prefix(run.path, {frame(1), transition(2), frame(3), frame(4), frame(5), transition(6)});
    expect_error([&] { Recorder duplicate(run.path); }, "Reused an existing recording");
    check(Recorder::recover(run.path) == 6, "Existing recording overwritten");
}

void test_backpressure() {
    Scratch run;
    Recorder recorder(run.path, 2, 1);
    std::vector<Json> expected;
    std::stop_source cancelled;
    cancelled.request_stop();
    for (int i = 1; i <= 65; ++i) {
        expected.push_back(i % 3 ? frame(i) : transition(i));
        if (i == 4) {
            expect_error([&] { recorder.push(expected.back(), cancelled.get_token()); },
                         "Cancelled push accepted a commit");
        }
        recorder.push(expected.back());
        // With one slot (including the in-flight block), accepting a whole
        // block requires publication of the preceding one, regardless of timing.
        if (i % 2 == 0)
            check(recorder.durable() >= expected.size() - 2, "Exceeded one-slot queue capacity");
    }
    expect_error([&] { recorder.flush(cancelled.get_token()); }, "Cancelled flush ignored stop request");
    recorder.flush();
    check(recorder.durable() == expected.size(), "Dropped frames under backpressure");
    prefix(run.path, expected);
}

void test_corruption() {
    Scratch run;
    const auto waves = run.path / "waves";
    const auto index = waves / "2.index.json";
    const auto wave = waves / "2.json";
    const auto events = run.path / "events.jsonl";
    {
        Recorder recorder(run.path, 1, 1);
        recorder.push(transition(1));
        recorder.push(transition(2));
        recorder.push(transition(3));
        recorder.flush();
    }
    const std::vector<Json> all{transition(1), transition(2), transition(3)};
    prefix(run.path, all);
    const auto original_wave = read_json_file(wave);
    auto changed = original_wave;
    changed["frames"][0]["values"]["y"] = 0.6; // same length and still well-formed
    std::ofstream(wave, std::ios::binary) << changed.dump();
    prefix(run.path, {transition(1)});
    std::ofstream(wave, std::ios::binary) << original_wave.dump();
    prefix(run.path, all);

    const auto original_index = read_json_file(index);
    auto broken = original_index;
    broken["events"]["offset"] = 0;
    std::ofstream(index, std::ios::binary) << broken.dump();
    prefix(run.path, {transition(1)});
    fs::rename(index, waves / "2.index.json.tmp");
    prefix(run.path, {transition(1)});
    std::ofstream(index, std::ios::binary) << original_index.dump();
    std::ofstream(events, std::ios::app | std::ios::binary) << "{unfinished";
    prefix(run.path, all); // unindexed crash debris does not extend the prefix

    const auto offset = original_index.at("events").at("offset").get<std::streamoff>();
    std::fstream(events, std::ios::in | std::ios::out | std::ios::binary).seekp(offset).put('!');
    prefix(run.path, {transition(1)});
    fs::resize_file(events, offset - 1);
    prefix(run.path, {});
}

void test_failures() {
    Scratch run;
    expect_error([&] { Recorder invalid(run.path, 0); }, "Zero block size accepted");
    expect_error([&] { Recorder invalid(run.path, 1, 0); }, "Zero queue capacity accepted");
    expect_error([&] { Recorder invalid(run.path / "missing"); }, "Missing directory accepted");
    {
        Recorder recorder(run.path, 1, 1);
        expect_error([&] { recorder.push(frame(2)); }, "Initial gap accepted");
        auto invalid = transition(1);
        invalid["events"][0].erase("left");
        expect_error([&] { recorder.push(invalid); }, "Missing left side accepted");
        invalid = frame(1);
        invalid["values"]["y"] = std::numeric_limits<double>::quiet_NaN();
        expect_error([&] { recorder.push(invalid); }, "Lossy value accepted");
        recorder.push(frame(1));
        recorder.flush();
        expect_error([&] { recorder.push(frame(1)); }, "Duplicate commit accepted");
        fs::create_directory(run.path / "waves" / "2.index.json.tmp");
        recorder.push(transition(2));
        expect_error([&] { recorder.push(frame(3)); }, "Blocked producer did not see writer failure");
        expect_error([&] { recorder.flush(); }, "Failed publish reported success");
        check(recorder.durable() == 1, "Advanced past failed publication");
    }
    check(fs::exists(run.path / "waves" / "2.json") && fs::file_size(run.path / "events.jsonl") > 0,
          "Failure did not occur between data and publication");
    prefix(run.path, {frame(1)});
    fs::remove(run.path / "events.jsonl");
    prefix(run.path, {}); // even an empty interval requires the matching event log

    Scratch unavailable;
    Recorder recorder(unavailable.path, 1);
    fs::remove(unavailable.path / "waves"); // force a real file-open failure
    recorder.push(frame(1));
    expect_error([&] { recorder.flush(); }, "Write failure not surfaced");
    check(recorder.durable() == 0, "Advanced after failed write");
    prefix(unavailable.path, {});
}
} // namespace

int main() {
    try {
        test_pause_and_resume();
        test_backpressure();
        test_corruption();
        test_failures();
        std::cout << "recorder tests passed\n";
        return 0;
    } catch (const std::exception& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
}
