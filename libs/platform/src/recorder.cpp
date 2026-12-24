#include <ddea/platform/recorder.hpp>

#include <cmath>
#include <condition_variable>
#include <deque>
#include <exception>
#include <fstream>
#include <mutex>
#include <stdexcept>
#include <thread>
#include <utility>

namespace ddea::platform {
namespace {
namespace fs = std::filesystem;
using Sequence = std::uint64_t;
using Block = std::vector<Json>;

void require(bool ok, const char* message) {
    if (!ok) throw std::runtime_error(message);
}

bool natural(const Json& value) {
    return value.is_number_unsigned() || (value.is_number_integer() && value.get<std::int64_t>() >= 0);
}

// JSON would silently turn NaN and infinity into null and binary into an object.
bool lossless(const Json& value) {
    if (value.is_number_float()) return std::isfinite(value.get<double>());
    if (value.is_structured()) {
        for (const auto& child : value)
            if (!lossless(child)) return false;
    }
    return !value.is_binary() && !value.is_discarded();
}

void validate(const Json& frame, Sequence next) {
    require(next && frame.contains("s") && natural(frame["s"]) && frame["s"].get<Sequence>() == next,
            "recorder: non-contiguous commit");
    require(frame.contains("time") && frame["time"].is_number() &&
            frame.contains("microstep") && natural(frame["microstep"]) &&
            frame.contains("values") && frame["values"].is_object() &&
            frame.contains("events") && frame["events"].is_array() && lossless(frame),
            "recorder: invalid frame");
    for (const auto& event : frame["events"])
        require(event.contains("left") && event.contains("right") &&
                event.contains("source") && event["source"].is_string(), "recorder: invalid event");
}

// FNV-1a detects recording corruption, not malicious re-signing of an entire run.
Sequence checksum(const std::string& bytes) {
    Sequence hash = 14695981039346656037ULL;
    for (unsigned char byte : bytes) hash = (hash ^ byte) * 1099511628211ULL;
    return hash;
}

struct Cursor {
    Sequence block = 1;
    Sequence last = 0;
    Sequence event_offset = 0;
};

struct Encoded {
    std::string wave, events, index;
    Cursor next;
};

// Rebuild the same canonical bytes on recovery. Never seek or allocate from a
// possibly damaged index. Empty intervals still publish event coverage [first,last].
Encoded encode(const Block& frames, Cursor start) {
    require(!frames.empty(), "recorder: empty block");
    Encoded out;
    Json signals = Json::object();
    auto last = start.last;
    Sequence count = 0;
    for (const auto& frame : frames) {
        validate(frame, ++last);
        for (const auto& [name, value] : frame["values"].items()) {
            // Unknown units stay explicit rather than guessing a physical unit.
            if (!signals.contains(name)) signals[name] = nullptr;
            if (frame.contains("units") && frame["units"].contains(name))
                signals[name] = frame["units"][name];
        }
        Sequence ordinal = 0;
        for (auto event : frame["events"]) {
            for (const auto* key : {"s", "time", "microstep"}) event[key] = frame[key];
            event["eventIndex"] = ordinal++;
            out.events += event.dump() + '\n';
            ++count;
        }
    }
    out.wave = Json{{"version", 1}, {"block", start.block}, {"timeUnit", "s"},
                    {"dictionaryVersion", 1}, {"signals", signals}, {"frames", frames}}.dump();
    out.index = Json{{"version", 1}, {"block", start.block}, {"first", start.last + 1},
                     {"last", last}, {"waveBytes", out.wave.size()}, {"waveFnv1a64", checksum(out.wave)},
                     {"events", {{"first", start.last + 1}, {"last", last}, {"count", count},
                                 {"offset", start.event_offset}, {"bytes", out.events.size()},
                                 {"fnv1a64", checksum(out.events)}}}}.dump();
    out.next = {start.block + 1, last, start.event_offset + out.events.size()};
    return out;
}

struct Paths {
    fs::path wave, events, index;
    Paths(const fs::path& run, Sequence block)
        : wave(run / "waves" / (std::to_string(block) + ".json")), events(run / "events.jsonl"),
          index(run / "waves" / (std::to_string(block) + ".index.json")) {}
};

void write_bytes(const fs::path& path, const std::string& bytes, bool append = false) {
    if (!append) require(!fs::exists(fs::symlink_status(path)), "recorder: output path occupied");
    std::ofstream file(path, std::ios::binary | (append ? std::ios::app : std::ios::trunc));
    file.write(bytes.data(), static_cast<std::streamsize>(bytes.size()));
    file.close();
    require(file.good(), "recorder: write failed");
}

void verify_bytes(const fs::path& path, const std::string& expected, Sequence offset = 0,
                  bool allow_suffix = false) {
    require(fs::is_regular_file(fs::symlink_status(path)), "recorder: missing data");
    std::ifstream file(path, std::ios::binary);
    file.seekg(static_cast<std::streamoff>(offset));
    std::string actual(expected.size(), '\0');
    file.read(actual.data(), static_cast<std::streamsize>(actual.size()));
    require(file.good() && actual == expected && (allow_suffix || file.peek() == std::char_traits<char>::eof()),
            "recorder: data verification failed");
}

Cursor publish(const fs::path& run, Cursor start, const Block& frames) {
    const Paths paths(run, start.block);
    const auto data = encode(frames, start);
    require(fs::is_regular_file(fs::symlink_status(paths.events)) &&
            fs::file_size(paths.events) == start.event_offset, "recorder: event log changed");
    write_bytes(paths.wave, data.wave);
    write_bytes(paths.events, data.events, true);
    verify_bytes(paths.wave, data.wave);
    verify_bytes(paths.events, data.events, start.event_offset);

    // Only the final index name is visible to prefix readers. A crash before
    // rename leaves at most unreferenced bytes, never a partially published block.
    auto pending = paths.index;
    pending += ".tmp";
    write_bytes(pending, data.index);
    verify_bytes(pending, data.index);
    require(!fs::exists(fs::symlink_status(paths.index)), "recorder: index path occupied");
    fs::rename(pending, paths.index);
    return data.next;
}

Sequence scan(const fs::path& run, Block* output) {
    Cursor cursor;
    for (;;) {
        try {
            const Paths paths(run, cursor.block);
            if (!fs::is_regular_file(fs::symlink_status(paths.index)) ||
                !fs::is_regular_file(fs::symlink_status(paths.wave))) break;
            std::ifstream input(paths.wave, std::ios::binary);
            auto frames = Json::parse(input).at("frames").get<Block>();
            const auto data = encode(frames, cursor);
            verify_bytes(paths.index, data.index);
            verify_bytes(paths.wave, data.wave);
            verify_bytes(paths.events, data.events, cursor.event_offset, true);
            if (output) {
                for (auto& frame : frames) output->push_back(std::move(frame));
            }
            cursor = data.next;
        } catch (const Json::exception&) {
            break;
        } catch (const std::runtime_error&) {
            break;
        }
    }
    return cursor.last;
}
} // namespace

struct Recorder::Impl {
    const fs::path run;
    const std::size_t block_size, capacity;
    Block tail;
    Sequence accepted = 0;

    mutable std::mutex mutex;
    std::condition_variable_any changed;
    std::deque<Block> queue;
    Sequence published = 0;
    std::uint64_t backpressure = 0;
    std::exception_ptr error;
    bool closing = false;
    std::thread writer;

    Impl(const fs::path& dir, std::size_t size, std::size_t limit)
        : run(fs::absolute(dir)), block_size(size), capacity(limit) {
        require(size && limit, "recorder: sizes must be positive");
        require(fs::is_directory(run) && !fs::exists(fs::symlink_status(run / "events.jsonl")) &&
                fs::create_directory(run / "waves"), "recorder: expected a fresh run directory");
        write_bytes(run / "events.jsonl", {});
        writer = std::thread([this] { consume(); });
    }

    ~Impl() noexcept {
        try { flush({}); } catch (...) { /* Caller must flush to observe errors. */ }
        {
            std::lock_guard lock(mutex);
            closing = true;
        }
        changed.notify_all();
        writer.join();
    }

    void consume() noexcept {
        Cursor cursor;
        try {
            for (;;) {
                std::unique_lock lock(mutex);
                changed.wait(lock, [&] { return closing || !queue.empty(); });
                if (queue.empty()) return;
                // Count the in-flight block against capacity until publication.
                auto block = std::move(queue.front());
                lock.unlock();
                cursor = publish(run, cursor, block);
                lock.lock();
                queue.pop_front();
                published = cursor.last;
                lock.unlock();
                changed.notify_all();
            }
        } catch (...) {
            std::lock_guard lock(mutex);
            error = std::current_exception();
            changed.notify_all();
        }
    }

    void check(std::stop_token stop) const {
        if (error) {
            try { std::rethrow_exception(error); }
            catch (const std::exception& e) { throw std::runtime_error(e.what()); }
            catch (...) { throw std::runtime_error("recorder: writer failed"); }
        }
        require(!stop.stop_requested(), "recorder: cancelled");
    }

    void wait_for_space(std::unique_lock<std::mutex>& lock, std::stop_token stop) {
        if (queue.size() == capacity && !error && !stop.stop_requested()) ++backpressure;
        changed.wait(lock, stop, [&] { return error || queue.size() < capacity; });
        check(stop);
    }

    void enqueue() {
        queue.emplace_back().swap(tail);
        changed.notify_all();
    }

    void push(Json frame, std::stop_token stop) {
        validate(frame, accepted + 1);
        std::unique_lock lock(mutex);
        check(stop);
        // Wait before accepting the frame, so cancellation leaves s retryable.
        if (tail.size() + 1 == block_size) wait_for_space(lock, stop);
        tail.push_back(std::move(frame));
        ++accepted;
        if (tail.size() == block_size) enqueue();
    }

    void flush(std::stop_token stop) {
        std::unique_lock lock(mutex);
        if (!tail.empty()) {
            wait_for_space(lock, stop);
            enqueue();
        }
        changed.wait(lock, stop, [&] { return error || published == accepted; });
        check(stop);
    }
};

Recorder::Recorder(const fs::path& dir, std::size_t size, std::size_t limit)
    : impl_(std::make_unique<Impl>(dir, size, limit)) {}
Recorder::~Recorder() noexcept = default;
void Recorder::push(Json frame) { push(std::move(frame), {}); }
void Recorder::push(Json frame, std::stop_token stop) { impl_->push(std::move(frame), stop); }
void Recorder::flush() { flush({}); }
void Recorder::flush(std::stop_token stop) { impl_->flush(stop); }
Sequence Recorder::durable() const {
    std::lock_guard lock(impl_->mutex);
    return impl_->published;
}
std::uint64_t Recorder::backpressure_count() const {
    std::lock_guard lock(impl_->mutex);
    return impl_->backpressure;
}
Sequence Recorder::recover(const fs::path& dir) { return scan(dir, nullptr); }
std::vector<Json> Recorder::read_verified(const fs::path& dir) {
    Block frames;
    scan(dir, &frames);
    return frames;
}

} // namespace ddea::platform
