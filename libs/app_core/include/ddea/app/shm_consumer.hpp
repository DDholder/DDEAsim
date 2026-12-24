#pragma once

#include <ddea/app/run_reader.hpp>
#include <ddea/app/waveform.hpp>

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <type_traits>
#include <vector>

namespace ddea::app {

inline constexpr std::uint32_t kShmMagic = 0x41454444u; // "DDEA" little-endian
inline constexpr std::uint16_t kShmVersionMajor = 1;
inline constexpr std::uint16_t kShmVersionMinor = 0;
inline constexpr std::uint32_t kShmHeaderSize = 128;

inline constexpr std::uint32_t kShmFlagBackpressure = 1u << 0;
inline constexpr std::uint32_t kShmFlagTailFlushed = 1u << 1;

inline constexpr std::uint32_t kBlockFlagPartialTail = 1u << 0;

enum class ShmProducerStatus : std::uint64_t {
    Running = 0,
    Paused = 1,
    Completed = 2,
    Failed = 3,
    Cancelled = 4,
};

struct ShmHeader {
    std::uint32_t magic = kShmMagic;
    std::uint16_t version_major = kShmVersionMajor;
    std::uint16_t version_minor = kShmVersionMinor;
    std::uint32_t header_size = kShmHeaderSize;
    std::uint32_t signal_count{};
    std::uint32_t slot_capacity{};
    std::uint32_t max_samples_per_block{};
    std::uint32_t flags{};
    std::uint32_t header_pad{};
    double tick_seconds = 1e-8;
    std::uint64_t committed_seq{};
    std::uint64_t verified_prefix_seq{};
    std::uint64_t write_block_index{};
    std::uint64_t producer_status{};
    std::uint8_t reserved[56]{};
};

static_assert(sizeof(ShmHeader) == 128);
static_assert(std::is_trivially_copyable_v<ShmHeader>);
static_assert(offsetof(ShmHeader, tick_seconds) == 32);
static_assert(offsetof(ShmHeader, committed_seq) == 40);
static_assert(offsetof(ShmHeader, verified_prefix_seq) == 48);
static_assert(offsetof(ShmHeader, write_block_index) == 56);
static_assert(offsetof(ShmHeader, producer_status) == 64);

struct ShmSignalEntry {
    char id[64]{};
    char unit[16]{};
    std::uint8_t quantity{};
    std::uint8_t kind{}; // 0 = analog, 1 = discrete, 2 = register
    std::uint8_t reserved[6]{};
};

static_assert(sizeof(ShmSignalEntry) == 88);
static_assert(sizeof(ShmSignalEntry) % 8 == 0);
static_assert(std::is_trivially_copyable_v<ShmSignalEntry>);

struct ShmBlockHeader {
    std::uint64_t seq_gen{};
    std::uint64_t block_seq{};
    std::uint64_t commit_seq_start{};
    std::uint64_t commit_seq_end{};
    std::uint32_t sample_count{};
    std::uint32_t flags{};
    double min_time{};
    double max_time{};
    std::uint32_t payload_crc32{};
    std::uint32_t reserved{};
};

static_assert(sizeof(ShmBlockHeader) == 64);
static_assert(sizeof(ShmBlockHeader) % 8 == 0);
static_assert(std::is_trivially_copyable_v<ShmBlockHeader>);
static_assert(offsetof(ShmBlockHeader, seq_gen) == 0);
static_assert(offsetof(ShmBlockHeader, min_time) == 40);

struct ShmSample {
    double time_s{};
    double value{};
    std::uint32_t signal_index{};
    std::uint8_t side{}; // 0 = Continuous, 1 = Left, 2 = Right
    std::uint8_t pad[3]{};
};

static_assert(sizeof(ShmSample) == 24);
static_assert(sizeof(ShmSample) % 8 == 0);
static_assert(std::is_trivially_copyable_v<ShmSample>);

static_assert(std::atomic_ref<const std::uint64_t>::is_always_lock_free);

struct ShmConsumedBlock {
    std::uint64_t block_seq{};
    std::uint64_t commit_seq_start{};
    std::uint64_t commit_seq_end{};
    std::uint32_t flags{};
    double min_time{};
    double max_time{};
    std::vector<ShmSample> samples;
};

struct ShmStatusSnapshot {
    bool connected = false;
    std::string mapping_name;
    ShmProducerStatus producer_status = ShmProducerStatus::Running;
    std::uint64_t committed_seq = 0;       // S
    std::uint64_t verified_prefix_seq = 0; // D
    std::uint64_t write_block_index = 0;
    std::uint64_t last_consumed_block_seq = 0;
    std::uint64_t preview_skipped_frames = 0;
    bool has_gap = false;
    std::optional<std::uint64_t> first_gap_block_seq;
    bool is_complete = false;
    bool has_partial_tail = false;
    bool backpressure_active = false;
    bool tail_flushed = false;
};

struct ShmPollResult {
    ShmStatusSnapshot status;
    std::vector<ShmConsumedBlock> blocks;
    std::vector<RunDiagnosticEntry> diagnostics;
};

std::string_view to_string(ShmProducerStatus status) noexcept;
std::uint8_t encode_signal_kind(std::string_view kind) noexcept;
std::string_view decode_signal_kind(std::uint8_t kind) noexcept;

class ShmPreviewConsumer {
public:
    ShmPreviewConsumer() = default;
    ~ShmPreviewConsumer();

    ShmPreviewConsumer(const ShmPreviewConsumer&) = delete;
    ShmPreviewConsumer& operator=(const ShmPreviewConsumer&) = delete;
    ShmPreviewConsumer(ShmPreviewConsumer&& other) noexcept;
    ShmPreviewConsumer& operator=(ShmPreviewConsumer&& other) noexcept;

    // Opens a Win32 named file mapping strictly read-only (FILE_MAP_READ).
    bool attach_named(std::wstring_view mapping_name,
                      std::vector<RunDiagnosticEntry>& diagnostics);
    bool attach_named(std::string_view mapping_name_utf8,
                      std::vector<RunDiagnosticEntry>& diagnostics);

    // Attaches to an in-memory read-only byte span (must remain valid until detach()).
    bool attach_buffer(std::span<const std::uint8_t> buffer,
                       std::vector<RunDiagnosticEntry>& diagnostics,
                       std::string_view label = "<memory>");

    void detach() noexcept;

    bool is_attached() const noexcept { return base_ptr_ != nullptr; }

    const Timescale& timescale() const noexcept { return timescale_; }
    const std::vector<SignalDescriptor>& signals() const noexcept { return signals_; }
    std::uint32_t slot_capacity() const noexcept { return slot_capacity_; }
    std::uint32_t max_samples_per_block() const noexcept { return max_samples_per_block_; }

    ShmPollResult poll();
    ShmStatusSnapshot status() const noexcept;

private:
    bool validate_and_init_header(std::vector<RunDiagnosticEntry>& diagnostics);

    const std::uint8_t* base_ptr_ = nullptr;
    std::size_t mapped_bytes_ = 0;
    void* win32_mapping_handle_ = nullptr;
    bool owns_win32_view_ = false;

    std::string mapping_name_;
    Timescale timescale_;
    std::vector<SignalDescriptor> signals_;
    std::uint32_t signal_count_ = 0;
    std::uint32_t slot_capacity_ = 0;
    std::uint32_t max_samples_per_block_ = 0;
    std::size_t slots_offset_ = 0;
    std::size_t slot_stride_ = 0;

    std::uint64_t last_consumed_block_seq_ = 0;
    std::uint64_t preview_skipped_frames_ = 0;
    bool has_gap_ = false;
    std::optional<std::uint64_t> first_gap_block_seq_;
    bool has_partial_tail_ = false;
    bool mismatch_diag_emitted_ = false;
};

} // namespace ddea::app
