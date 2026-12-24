#pragma once

#include <ddea/platform/project.hpp>

#include <cstddef>
#include <cstdint>
#include <memory>
#include <stop_token>

namespace ddea::platform {

// One producer calls push/flush; a private consumer publishes blocks in order.
// The run directory must exist and not already contain waves/ or events.jsonl.
class Recorder {
public:
    explicit Recorder(const std::filesystem::path& existing_run_dir, std::size_t block_size = 64,
                      std::size_t queue_capacity = 4);
    // Best-effort flush and join. Explicitly flush to observe write failures.
    ~Recorder() noexcept;

    // s starts at 1. A full queue backpressures the producer without dropping frames.
    // Cancellation throws std::runtime_error before accepting the new frame. An
    // interrupted flush does not retract accepted frames; it can be called again.
    void push(Json frame);
    void push(Json frame, std::stop_token stop);
    void flush();
    void flush(std::stop_token stop);
    // Last published commit, also available after a sticky writer error.
    std::uint64_t durable() const;
    // Number of times the producer encountered a full queue at admission.
    std::uint64_t backpressure_count() const;

    // Both readers stop at the first missing or invalid block. Compare the prefix
    // length against the run's final commit before treating a replay as complete.
    static std::uint64_t recover(const std::filesystem::path& run_dir);
    static std::vector<Json> read_verified(const std::filesystem::path& run_dir);

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace ddea::platform
