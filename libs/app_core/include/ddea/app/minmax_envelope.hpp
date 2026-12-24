#pragma once

#include <ddea/app/fixture_loader.hpp>
#include <ddea/app/shm_consumer.hpp>
#include <ddea/app/waveform.hpp>

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace ddea::app {

inline constexpr char kEnvelopeBinaryMagic[8] = {'D', 'D', 'E', 'A', 'E', 'N', 'V', '1'};
inline constexpr std::uint32_t kEnvelopeBinaryVersion = 1;

inline constexpr std::uint32_t kEnvelopeFlagComplete = 1u << 0;
inline constexpr std::uint32_t kEnvelopeFlagHasGap = 1u << 1;
inline constexpr std::uint32_t kEnvelopeFlagHasPartialTail = 1u << 2;

inline constexpr std::array<std::size_t, 3> kEnvelopePyramidLevels{16, 256, 4096};

struct EnvelopeBucket {
    double t_start{};
    double t_end{};
    double v_min{};
    double v_max{};
    double v_entry{};
    double v_exit{};
};

static_assert(sizeof(EnvelopeBucket) == 48);
static_assert(sizeof(EnvelopeBucket) % 8 == 0);
static_assert(std::is_trivially_copyable_v<EnvelopeBucket>);

struct JumpMarker {
    double time{};
    double left_value{};
    double right_value{};
};

static_assert(sizeof(JumpMarker) == 24);
static_assert(sizeof(JumpMarker) % 8 == 0);
static_assert(std::is_trivially_copyable_v<JumpMarker>);

struct EnvelopeBinaryHeader {
    char magic[8]{};
    std::uint32_t version = kEnvelopeBinaryVersion;
    std::uint32_t signal_count{};
    double view_start{};
    double view_end{};
    std::uint64_t verified_prefix_d{};
    std::uint64_t last_commit_s{};
    std::uint32_t flags{};
    std::uint32_t total_buckets{};
    std::uint32_t total_jump_markers{};
    std::uint32_t reserved{};
};

static_assert(sizeof(EnvelopeBinaryHeader) == 64);
static_assert(sizeof(EnvelopeBinaryHeader) % 8 == 0);
static_assert(std::is_trivially_copyable_v<EnvelopeBinaryHeader>);
static_assert(offsetof(EnvelopeBinaryHeader, view_start) == 16);
static_assert(offsetof(EnvelopeBinaryHeader, view_end) == 24);
static_assert(offsetof(EnvelopeBinaryHeader, verified_prefix_d) == 32);
static_assert(offsetof(EnvelopeBinaryHeader, last_commit_s) == 40);

struct EnvelopeBinarySignalEntry {
    char id[64]{};
    char unit[16]{};
    std::uint8_t kind{};
    std::uint8_t quantity{};
    std::uint8_t pad[2]{};
    std::uint32_t bucket_offset{};
    std::uint32_t bucket_count{};
    std::uint32_t jump_offset{};
    std::uint32_t jump_count{};
    std::uint32_t reserved{};
};

static_assert(sizeof(EnvelopeBinarySignalEntry) == 104);
static_assert(sizeof(EnvelopeBinarySignalEntry) % 8 == 0);
static_assert(std::is_trivially_copyable_v<EnvelopeBinarySignalEntry>);

// Verify JS Float64Array 8-byte alignment for every DDEAENV1 section regardless of signal/bucket count.
static_assert((sizeof(EnvelopeBinaryHeader) % 8) == 0);
static_assert((sizeof(EnvelopeBinarySignalEntry) % 8) == 0);
static_assert(((sizeof(EnvelopeBinaryHeader) + 1 * sizeof(EnvelopeBinarySignalEntry)) % 8) == 0);
static_assert(((sizeof(EnvelopeBinaryHeader) + 3 * sizeof(EnvelopeBinarySignalEntry)) % 8) == 0);

struct EnvelopeSignalFrame {
    SignalDescriptor descriptor;
    std::vector<EnvelopeBucket> buckets;
    std::vector<JumpMarker> jump_markers;
};

struct EnvelopeFrame {
    double view_start{};
    double view_end{};
    std::uint64_t verified_prefix_d{};
    std::uint64_t last_commit_s{};
    bool is_complete = false;
    bool has_gap = false;
    bool has_partial_tail = false;
    std::vector<EnvelopeSignalFrame> signals;
};

class MultiResEnvelopeCache {
public:
    MultiResEnvelopeCache() = default;

    void clear() noexcept;

    void configure(const Timescale& timescale,
                   const std::vector<SignalDescriptor>& signals);

    void ingest_dataset(const WaveformDataset& dataset);
    void ingest_signal(const SignalSeries& series);

    void append_sample(std::size_t signal_index, const WaveformSample& sample);
    void append_samples(std::size_t signal_index, std::span<const WaveformSample> samples);
    void ingest_shm_blocks(std::span<const ShmConsumedBlock> blocks);

    void set_run_status(std::uint64_t verified_prefix_d,
                        std::uint64_t last_commit_s,
                        bool is_complete,
                        bool has_gap,
                        bool has_partial_tail) noexcept;

    EnvelopeFrame build_screen_envelope(double view_start,
                                        double view_end,
                                        std::size_t pixel_width) const;

    const Timescale& timescale() const noexcept { return timescale_; }
    std::size_t signal_count() const noexcept { return signals_.size(); }
    const std::vector<SignalDescriptor>& descriptors() const noexcept { return descriptors_; }

    const std::vector<WaveformSample>& raw_samples(std::size_t signal_index) const;
    const std::vector<JumpMarker>& jump_markers(std::size_t signal_index) const;
    std::size_t pyramid_level_size(std::size_t signal_index, std::size_t bin_factor) const;
    std::optional<std::pair<double, double>> time_bounds() const noexcept;

private:
    struct SignalCache {
        SignalDescriptor descriptor;
        std::vector<WaveformSample> samples; // Append-only raw buffer; never mutated.
        std::vector<JumpMarker> jumps;
        std::vector<EnvelopeBucket> level_16;
        std::vector<EnvelopeBucket> level_256;
        std::vector<EnvelopeBucket> level_4096;
    };

    static void append_sample_to_signal(SignalCache& sig, const WaveformSample& sample);
    static void update_pyramid_level(std::vector<EnvelopeBucket>& level,
                                     std::size_t sample_idx,
                                     std::size_t bin_factor,
                                     const WaveformSample& sample);
    static EnvelopeBucket query_pyramid_range(const SignalCache& sig,
                                              std::size_t l,
                                              std::size_t r);

    Timescale timescale_;
    std::vector<SignalDescriptor> descriptors_;
    std::vector<SignalCache> signals_;

    std::uint64_t verified_prefix_d_ = 0;
    std::uint64_t last_commit_s_ = 0;
    bool is_complete_ = false;
    bool has_gap_ = false;
    bool has_partial_tail_ = false;
};

std::vector<std::uint8_t> serialize_envelope_buffer(const EnvelopeFrame& frame);

bool deserialize_envelope_buffer(std::span<const std::uint8_t> bytes,
                                 EnvelopeFrame& out,
                                 std::vector<Diagnostic>& diagnostics);

} // namespace ddea::app
