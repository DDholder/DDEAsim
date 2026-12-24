#include <ddea/app/shm_consumer.hpp>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <limits>
#include <unordered_set>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

namespace ddea::app {
namespace {

static_assert(std::atomic_ref<const std::uint32_t>::is_always_lock_free);

std::string trim_fixed_cstr(const char* buf, std::size_t max_len) {
    std::size_t len = 0;
    while (len < max_len && buf[len] != '\0') {
        ++len;
    }
    return std::string(buf, len);
}

#ifdef _WIN32
std::string wide_to_utf8(std::wstring_view text) {
    if (text.empty()) return {};
    const int needed = ::WideCharToMultiByte(
        CP_UTF8, 0, text.data(), static_cast<int>(text.size()), nullptr, 0, nullptr, nullptr);
    if (needed <= 0) return {};
    std::string out(static_cast<std::size_t>(needed), '\0');
    ::WideCharToMultiByte(
        CP_UTF8, 0, text.data(), static_cast<int>(text.size()), out.data(), needed, nullptr, nullptr);
    return out;
}

bool utf8_to_wide(std::string_view text, std::wstring& out) {
    if (text.empty()) {
        out.clear();
        return true;
    }
    const int needed = ::MultiByteToWideChar(
        CP_UTF8, MB_ERR_INVALID_CHARS, text.data(), static_cast<int>(text.size()), nullptr, 0);
    if (needed <= 0) return false;
    out.resize(static_cast<std::size_t>(needed));
    ::MultiByteToWideChar(
        CP_UTF8, MB_ERR_INVALID_CHARS, text.data(), static_cast<int>(text.size()), out.data(), needed);
    return true;
}
#endif

ShmProducerStatus parse_producer_status(std::uint64_t raw) noexcept {
    switch (raw) {
    case 0: return ShmProducerStatus::Running;
    case 1: return ShmProducerStatus::Paused;
    case 2: return ShmProducerStatus::Completed;
    case 3: return ShmProducerStatus::Failed;
    case 4: return ShmProducerStatus::Cancelled;
    default: return ShmProducerStatus::Failed;
    }
}

void push_diag(std::vector<RunDiagnosticEntry>& out,
               std::string severity,
               std::string code,
               std::string message) {
    RunDiagnosticEntry d;
    d.severity = std::move(severity);
    d.code = std::move(code);
    d.message = std::move(message);
    out.push_back(std::move(d));
}

} // namespace

std::string_view to_string(ShmProducerStatus status) noexcept {
    switch (status) {
    case ShmProducerStatus::Running: return "running";
    case ShmProducerStatus::Paused: return "paused";
    case ShmProducerStatus::Completed: return "completed";
    case ShmProducerStatus::Failed: return "failed";
    case ShmProducerStatus::Cancelled: return "cancelled";
    }
    return "failed";
}

std::uint8_t encode_signal_kind(std::string_view kind) noexcept {
    if (kind == "discrete") return 1;
    if (kind == "register") return 2;
    return 0; // "analog"
}

std::string_view decode_signal_kind(std::uint8_t kind) noexcept {
    switch (kind) {
    case 0: return "analog";
    case 1: return "discrete";
    case 2: return "register";
    default: return "";
    }
}

ShmPreviewConsumer::~ShmPreviewConsumer() {
    detach();
}

ShmPreviewConsumer::ShmPreviewConsumer(ShmPreviewConsumer&& other) noexcept
    : base_ptr_(other.base_ptr_),
      mapped_bytes_(other.mapped_bytes_),
      win32_mapping_handle_(other.win32_mapping_handle_),
      owns_win32_view_(other.owns_win32_view_),
      mapping_name_(std::move(other.mapping_name_)),
      timescale_(std::move(other.timescale_)),
      signals_(std::move(other.signals_)),
      signal_count_(other.signal_count_),
      slot_capacity_(other.slot_capacity_),
      max_samples_per_block_(other.max_samples_per_block_),
      slots_offset_(other.slots_offset_),
      slot_stride_(other.slot_stride_),
      last_consumed_block_seq_(other.last_consumed_block_seq_),
      preview_skipped_frames_(other.preview_skipped_frames_),
      has_gap_(other.has_gap_),
      first_gap_block_seq_(other.first_gap_block_seq_),
      has_partial_tail_(other.has_partial_tail_),
      mismatch_diag_emitted_(other.mismatch_diag_emitted_) {
    other.base_ptr_ = nullptr;
    other.mapped_bytes_ = 0;
    other.win32_mapping_handle_ = nullptr;
    other.owns_win32_view_ = false;
}

ShmPreviewConsumer& ShmPreviewConsumer::operator=(ShmPreviewConsumer&& other) noexcept {
    if (this != &other) {
        detach();
        base_ptr_ = other.base_ptr_;
        mapped_bytes_ = other.mapped_bytes_;
        win32_mapping_handle_ = other.win32_mapping_handle_;
        owns_win32_view_ = other.owns_win32_view_;
        mapping_name_ = std::move(other.mapping_name_);
        timescale_ = std::move(other.timescale_);
        signals_ = std::move(other.signals_);
        signal_count_ = other.signal_count_;
        slot_capacity_ = other.slot_capacity_;
        max_samples_per_block_ = other.max_samples_per_block_;
        slots_offset_ = other.slots_offset_;
        slot_stride_ = other.slot_stride_;
        last_consumed_block_seq_ = other.last_consumed_block_seq_;
        preview_skipped_frames_ = other.preview_skipped_frames_;
        has_gap_ = other.has_gap_;
        first_gap_block_seq_ = other.first_gap_block_seq_;
        has_partial_tail_ = other.has_partial_tail_;
        mismatch_diag_emitted_ = other.mismatch_diag_emitted_;
        other.base_ptr_ = nullptr;
        other.mapped_bytes_ = 0;
        other.win32_mapping_handle_ = nullptr;
        other.owns_win32_view_ = false;
    }
    return *this;
}

void ShmPreviewConsumer::detach() noexcept {
#ifdef _WIN32
    if (owns_win32_view_ && base_ptr_ != nullptr) {
        ::UnmapViewOfFile(base_ptr_);
    }
    if (win32_mapping_handle_ != nullptr) {
        ::CloseHandle(static_cast<HANDLE>(win32_mapping_handle_));
    }
#endif
    base_ptr_ = nullptr;
    mapped_bytes_ = 0;
    win32_mapping_handle_ = nullptr;
    owns_win32_view_ = false;
    mapping_name_.clear();
    timescale_ = Timescale{};
    signals_.clear();
    signal_count_ = 0;
    slot_capacity_ = 0;
    max_samples_per_block_ = 0;
    slots_offset_ = 0;
    slot_stride_ = 0;
    last_consumed_block_seq_ = 0;
    preview_skipped_frames_ = 0;
    has_gap_ = false;
    first_gap_block_seq_.reset();
    has_partial_tail_ = false;
    mismatch_diag_emitted_ = false;
}

bool ShmPreviewConsumer::attach_named(std::wstring_view mapping_name,
                                      std::vector<RunDiagnosticEntry>& diagnostics) {
    detach();
#ifdef _WIN32
    if (mapping_name.empty()) {
        push_diag(diagnostics, "error", "shm.empty_name", "Shared memory mapping name must not be empty");
        return false;
    }
    std::wstring wide_name(mapping_name);
    HANDLE mapping = ::OpenFileMappingW(FILE_MAP_READ, FALSE, wide_name.c_str());
    if (mapping == nullptr) {
        push_diag(diagnostics, "error", "shm.open_failed",
                  "OpenFileMappingW(FILE_MAP_READ) failed for '" + wide_to_utf8(wide_name) +
                      "' (Win32 error " + std::to_string(::GetLastError()) + ")");
        return false;
    }

    const void* view = ::MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
    if (view == nullptr) {
        const DWORD err = ::GetLastError();
        ::CloseHandle(mapping);
        push_diag(diagnostics, "error", "shm.map_failed",
                  "MapViewOfFile(FILE_MAP_READ) failed for '" + wide_to_utf8(wide_name) +
                      "' (Win32 error " + std::to_string(err) + ")");
        return false;
    }

    MEMORY_BASIC_INFORMATION mbi{};
    if (::VirtualQuery(view, &mbi, sizeof(mbi)) == 0 || mbi.RegionSize < sizeof(ShmHeader)) {
        ::UnmapViewOfFile(view);
        ::CloseHandle(mapping);
        push_diag(diagnostics, "error", "shm.query_failed",
                  "VirtualQuery failed or mapped region smaller than ShmHeader");
        return false;
    }

    base_ptr_ = static_cast<const std::uint8_t*>(view);
    mapped_bytes_ = static_cast<std::size_t>(mbi.RegionSize);
    win32_mapping_handle_ = mapping;
    owns_win32_view_ = true;
    mapping_name_ = wide_to_utf8(wide_name);

    if (!validate_and_init_header(diagnostics)) {
        detach();
        return false;
    }
    return true;
#else
    (void)mapping_name;
    push_diag(diagnostics, "error", "shm.unsupported_platform",
              "Named Win32 shared memory mapping is only supported on Windows");
    return false;
#endif
}

bool ShmPreviewConsumer::attach_named(std::string_view mapping_name_utf8,
                                      std::vector<RunDiagnosticEntry>& diagnostics) {
#ifdef _WIN32
    std::wstring wide_name;
    if (!utf8_to_wide(mapping_name_utf8, wide_name)) {
        push_diag(diagnostics, "error", "shm.invalid_name_utf8",
                  "Shared memory mapping name is not valid UTF-8");
        return false;
    }
    return attach_named(std::wstring_view(wide_name), diagnostics);
#else
    (void)mapping_name_utf8;
    push_diag(diagnostics, "error", "shm.unsupported_platform",
              "Named Win32 shared memory mapping is only supported on Windows");
    return false;
#endif
}

bool ShmPreviewConsumer::attach_buffer(std::span<const std::uint8_t> buffer,
                                       std::vector<RunDiagnosticEntry>& diagnostics,
                                       std::string_view label) {
    detach();
    if (buffer.size() < sizeof(ShmHeader)) {
        push_diag(diagnostics, "error", "shm.buffer_too_small",
                  "Shared memory buffer is smaller than 128-byte ShmHeader");
        return false;
    }
    const auto addr = reinterpret_cast<std::uintptr_t>(buffer.data());
    if (addr % std::atomic_ref<const std::uint64_t>::required_alignment != 0) {
        push_diag(diagnostics, "error", "shm.unaligned_buffer",
                  "Shared memory buffer base address must be 8-byte aligned for atomic_ref");
        return false;
    }

    base_ptr_ = buffer.data();
    mapped_bytes_ = buffer.size();
    win32_mapping_handle_ = nullptr;
    owns_win32_view_ = false;
    mapping_name_ = std::string(label);

    if (!validate_and_init_header(diagnostics)) {
        detach();
        return false;
    }
    return true;
}

bool ShmPreviewConsumer::validate_and_init_header(std::vector<RunDiagnosticEntry>& diagnostics) {
    ShmHeader hdr{};
    std::memcpy(&hdr, base_ptr_, sizeof(ShmHeader));

    if (hdr.magic != kShmMagic) {
        push_diag(diagnostics, "error", "shm.invalid_magic",
                  "Shared memory magic mismatch (expected 'DDEA')");
        return false;
    }
    if (hdr.version_major != kShmVersionMajor) {
        push_diag(diagnostics, "error", "shm.unsupported_version",
                  "Unsupported shared memory major version " + std::to_string(hdr.version_major));
        return false;
    }
    if (hdr.header_size != kShmHeaderSize) {
        push_diag(diagnostics, "error", "shm.invalid_header_size",
                  "Unexpected ShmHeader size " + std::to_string(hdr.header_size));
        return false;
    }
    if (hdr.slot_capacity < 2) {
        push_diag(diagnostics, "error", "shm.invalid_slot_capacity",
                  "Shared memory slot_capacity must be >= 2");
        return false;
    }
    if (hdr.max_samples_per_block < 1) {
        push_diag(diagnostics, "error", "shm.invalid_max_samples",
                  "Shared memory max_samples_per_block must be >= 1");
        return false;
    }
    if (!std::isfinite(hdr.tick_seconds) || hdr.tick_seconds <= 0.0) {
        push_diag(diagnostics, "error", "shm.invalid_tick_seconds",
                  "Shared memory tick_seconds must be finite and > 0");
        return false;
    }

    const std::size_t sig_count = hdr.signal_count;
    const std::size_t slot_cap = hdr.slot_capacity;
    const std::size_t max_samples = hdr.max_samples_per_block;

    if (sig_count > (std::numeric_limits<std::size_t>::max() - sizeof(ShmHeader)) / sizeof(ShmSignalEntry)) {
        push_diag(diagnostics, "error", "shm.size_overflow", "Signal table size overflow");
        return false;
    }
    const std::size_t slots_offset = sizeof(ShmHeader) + sig_count * sizeof(ShmSignalEntry);

    if (max_samples > (std::numeric_limits<std::size_t>::max() - sizeof(ShmBlockHeader)) / sizeof(ShmSample)) {
        push_diag(diagnostics, "error", "shm.size_overflow", "Slot stride size overflow");
        return false;
    }
    const std::size_t slot_stride = sizeof(ShmBlockHeader) + max_samples * sizeof(ShmSample);

    if (slot_cap > (std::numeric_limits<std::size_t>::max() - slots_offset) / slot_stride) {
        push_diag(diagnostics, "error", "shm.size_overflow", "Total shared memory size overflow");
        return false;
    }
    const std::size_t required_bytes = slots_offset + slot_cap * slot_stride;
    if (mapped_bytes_ < required_bytes) {
        push_diag(diagnostics, "error", "shm.buffer_too_small",
                  "Mapped shared memory size (" + std::to_string(mapped_bytes_) +
                      " B) is smaller than required layout size (" + std::to_string(required_bytes) + " B)");
        return false;
    }

    std::vector<SignalDescriptor> parsed_signals;
    parsed_signals.reserve(sig_count);
    std::unordered_set<std::string> seen_ids;

    for (std::size_t i = 0; i < sig_count; ++i) {
        ShmSignalEntry entry{};
        std::memcpy(&entry, base_ptr_ + sizeof(ShmHeader) + i * sizeof(ShmSignalEntry), sizeof(ShmSignalEntry));

        SignalDescriptor desc;
        desc.id = trim_fixed_cstr(entry.id, sizeof(entry.id));
        desc.name = desc.id;
        if (desc.id.empty() || !seen_ids.insert(desc.id).second) {
            push_diag(diagnostics, "error", "shm.invalid_signal_id",
                      "Empty or duplicate signal ID at index " + std::to_string(i));
            return false;
        }

        if (entry.quantity > static_cast<std::uint8_t>(SignalQuantity::Other)) {
            push_diag(diagnostics, "error", "shm.invalid_signal_quantity",
                      "Invalid SignalQuantity enum value for signal '" + desc.id + "'");
            return false;
        }
        desc.quantity = static_cast<SignalQuantity>(entry.quantity);

        const std::string_view kind_sv = decode_signal_kind(entry.kind);
        if (kind_sv.empty()) {
            push_diag(diagnostics, "error", "shm.invalid_signal_kind",
                      "Invalid signal kind code for signal '" + desc.id + "'");
            return false;
        }
        desc.kind = std::string(kind_sv);

        desc.unit = normalize_si_unit(trim_fixed_cstr(entry.unit, sizeof(entry.unit)));
        if (!is_canonical_si_unit(desc.unit) || !is_quantity_unit_compatible(desc.quantity, desc.unit)) {
            push_diag(diagnostics, "error", "shm.invalid_signal_unit",
                      "Incompatible unit '" + desc.unit + "' for signal '" + desc.id + "'");
            return false;
        }

        parsed_signals.push_back(std::move(desc));
    }

    timescale_ = Timescale{"s", hdr.tick_seconds, 0.0};
    signals_ = std::move(parsed_signals);
    signal_count_ = hdr.signal_count;
    slot_capacity_ = hdr.slot_capacity;
    max_samples_per_block_ = hdr.max_samples_per_block;
    slots_offset_ = slots_offset;
    slot_stride_ = slot_stride;
    return true;
}

ShmStatusSnapshot ShmPreviewConsumer::status() const noexcept {
    ShmStatusSnapshot snap;
    snap.mapping_name = mapping_name_;
    snap.last_consumed_block_seq = last_consumed_block_seq_;
    snap.preview_skipped_frames = preview_skipped_frames_;
    snap.has_gap = has_gap_;
    snap.first_gap_block_seq = first_gap_block_seq_;
    snap.has_partial_tail = has_partial_tail_;

    if (base_ptr_ == nullptr) {
        return snap;
    }

    const auto* hdr = reinterpret_cast<const ShmHeader*>(base_ptr_);
    snap.connected = true;
    snap.committed_seq = std::atomic_ref<const std::uint64_t>(hdr->committed_seq).load(std::memory_order_acquire);
    snap.verified_prefix_seq = std::atomic_ref<const std::uint64_t>(hdr->verified_prefix_seq).load(std::memory_order_acquire);
    snap.write_block_index = std::atomic_ref<const std::uint64_t>(hdr->write_block_index).load(std::memory_order_acquire);
    snap.producer_status = parse_producer_status(
        std::atomic_ref<const std::uint64_t>(hdr->producer_status).load(std::memory_order_acquire));
    const std::uint32_t flags = std::atomic_ref<const std::uint32_t>(hdr->flags).load(std::memory_order_acquire);
    snap.backpressure_active = (flags & kShmFlagBackpressure) != 0;
    snap.tail_flushed = (flags & kShmFlagTailFlushed) != 0;

    if (snap.producer_status != ShmProducerStatus::Running &&
        snap.verified_prefix_seq < snap.committed_seq) {
        snap.has_gap = true;
    }
    snap.is_complete = !snap.has_gap &&
                       snap.producer_status == ShmProducerStatus::Completed &&
                       snap.verified_prefix_seq == snap.committed_seq &&
                       snap.last_consumed_block_seq >= snap.write_block_index;
    return snap;
}

ShmPollResult ShmPreviewConsumer::poll() {
    ShmPollResult result;
    if (base_ptr_ == nullptr) {
        push_diag(result.diagnostics, "error", "shm.not_attached",
                  "ShmPreviewConsumer::poll() called while detached");
        return result;
    }

    const auto* hdr = reinterpret_cast<const ShmHeader*>(base_ptr_);
    std::atomic_ref<const std::uint64_t> write_idx_ref(hdr->write_block_index);
    std::atomic_ref<const std::uint64_t> status_ref(hdr->producer_status);

    std::uint64_t write_block_index = write_idx_ref.load(std::memory_order_acquire);
    std::uint64_t cursor = last_consumed_block_seq_ + 1;

    std::vector<ShmSample> scratch_samples(max_samples_per_block_);

    while (!has_gap_ && cursor <= write_block_index) {
        const std::uint64_t w_now = write_idx_ref.load(std::memory_order_acquire);
        write_block_index = std::max(write_block_index, w_now);

        const std::uint64_t window_start =
            (write_block_index > slot_capacity_) ? (write_block_index - slot_capacity_ + 1) : 1;
        if (cursor < window_start) {
            preview_skipped_frames_ += (window_start - cursor);
            cursor = window_start;
        }

        const std::size_t slot_idx = static_cast<std::size_t>((cursor - 1) % slot_capacity_);
        const std::uint8_t* slot_ptr = base_ptr_ + slots_offset_ + slot_idx * slot_stride_;
        const auto* blk_ptr = reinterpret_cast<const ShmBlockHeader*>(slot_ptr);
        std::atomic_ref<const std::uint64_t> seq_gen_ref(blk_ptr->seq_gen);

        bool slot_done = false;
        bool stop_polling = false;
        for (int attempt = 0; attempt < 3; ++attempt) {
            const std::uint64_t g1 = seq_gen_ref.load(std::memory_order_acquire);
            if ((g1 & 1u) != 0) {
                // Producer is actively writing this slot; do not block or mark as gap.
                stop_polling = true;
                break;
            }
            if (g1 == 0) {
                has_gap_ = true;
                if (!first_gap_block_seq_.has_value()) {
                    first_gap_block_seq_ = cursor;
                }
                push_diag(result.diagnostics, "error", "shm.missing_slot",
                          "Shared memory slot for block_seq " + std::to_string(cursor) +
                              " is empty while write_block_index is " + std::to_string(write_block_index));
                stop_polling = true;
                break;
            }

            ShmBlockHeader blk_hdr{};
            std::memcpy(&blk_hdr, blk_ptr, sizeof(ShmBlockHeader));

            const std::uint32_t copy_count = std::min(blk_hdr.sample_count, max_samples_per_block_);
            if (copy_count > 0) {
                std::memcpy(scratch_samples.data(),
                            slot_ptr + sizeof(ShmBlockHeader),
                            static_cast<std::size_t>(copy_count) * sizeof(ShmSample));
            }

            std::atomic_thread_fence(std::memory_order_seq_cst);
            const std::uint64_t g2 = seq_gen_ref.load(std::memory_order_relaxed);
            if (g1 != g2) {
                // Concurrent modification during read; check for wraparound or retry.
                const std::uint64_t w_after = write_idx_ref.load(std::memory_order_acquire);
                if (w_after > cursor + slot_capacity_ - 1) {
                    write_block_index = w_after;
                    break; // Outer loop advances cursor and records preview_skipped_frames_.
                }
                continue;
            }

            // Stable seqlock read (g1 == g2, even, non-zero).
            if (blk_hdr.sample_count > max_samples_per_block_) {
                has_gap_ = true;
                if (!first_gap_block_seq_.has_value()) {
                    first_gap_block_seq_ = cursor;
                }
                push_diag(result.diagnostics, "error", "shm.invalid_sample_count",
                          "Block " + std::to_string(blk_hdr.block_seq) + " sample_count " +
                              std::to_string(blk_hdr.sample_count) + " exceeds max_samples_per_block " +
                              std::to_string(max_samples_per_block_));
                stop_polling = true;
                break;
            }

            const std::size_t payload_bytes =
                static_cast<std::size_t>(blk_hdr.sample_count) * sizeof(ShmSample);
            const std::uint32_t actual_crc = compute_crc32(scratch_samples.data(), payload_bytes);
            if (actual_crc != blk_hdr.payload_crc32) {
                has_gap_ = true;
                if (!first_gap_block_seq_.has_value()) {
                    first_gap_block_seq_ = cursor;
                }
                push_diag(result.diagnostics, "error", "shm.crc_mismatch",
                          "Stable-read CRC-32 mismatch in shared memory block_seq " +
                              std::to_string(blk_hdr.block_seq));
                stop_polling = true;
                break;
            }

            if (blk_hdr.block_seq != cursor) {
                const auto prod_status = parse_producer_status(status_ref.load(std::memory_order_acquire));
                const std::uint64_t w_latest = write_idx_ref.load(std::memory_order_acquire);
                if (blk_hdr.block_seq > cursor &&
                    (blk_hdr.block_seq - cursor) % slot_capacity_ == 0 &&
                    (prod_status == ShmProducerStatus::Running || w_latest >= blk_hdr.block_seq)) {
                    // Benign ring-overrun wraparound: producer overwrote this slot (either still
                    // running before updating write_block_index, or subsequently finished/paused).
                    preview_skipped_frames_ += (blk_hdr.block_seq - cursor);
                    cursor = blk_hdr.block_seq;
                    write_block_index = std::max(write_block_index, std::max(w_latest, blk_hdr.block_seq));
                } else {
                    has_gap_ = true;
                    if (!first_gap_block_seq_.has_value()) {
                        first_gap_block_seq_ = cursor;
                    }
                    push_diag(result.diagnostics, "error", "shm.block_seq_gap",
                              "Non-contiguous block_seq in shared memory ring: expected " +
                                  std::to_string(cursor) + ", found " +
                                  std::to_string(blk_hdr.block_seq));
                    stop_polling = true;
                    break;
                }
            }

            if (g1 != blk_hdr.block_seq * 2u) {
                has_gap_ = true;
                if (!first_gap_block_seq_.has_value()) {
                    first_gap_block_seq_ = cursor;
                }
                push_diag(result.diagnostics, "error", "shm.seq_gen_mismatch",
                          "seq_gen (" + std::to_string(g1) + ") does not match 2 * block_seq (" +
                              std::to_string(blk_hdr.block_seq * 2u) + ")");
                stop_polling = true;
                break;
            }

            bool samples_valid = true;
            for (std::uint32_t i = 0; i < blk_hdr.sample_count; ++i) {
                const ShmSample& s = scratch_samples[i];
                if (s.signal_index >= signal_count_ || s.side > 2 ||
                    !std::isfinite(s.time_s) || !std::isfinite(s.value)) {
                    samples_valid = false;
                    break;
                }
            }
            if (!samples_valid) {
                has_gap_ = true;
                if (!first_gap_block_seq_.has_value()) {
                    first_gap_block_seq_ = cursor;
                }
                push_diag(result.diagnostics, "error", "shm.sample_invalid",
                          "Out-of-bounds or non-finite sample in block_seq " +
                              std::to_string(blk_hdr.block_seq));
                stop_polling = true;
                break;
            }

            if ((blk_hdr.flags & kBlockFlagPartialTail) != 0) {
                has_partial_tail_ = true;
            }

            ShmConsumedBlock out_blk;
            out_blk.block_seq = blk_hdr.block_seq;
            out_blk.commit_seq_start = blk_hdr.commit_seq_start;
            out_blk.commit_seq_end = blk_hdr.commit_seq_end;
            out_blk.flags = blk_hdr.flags;
            out_blk.min_time = blk_hdr.min_time;
            out_blk.max_time = blk_hdr.max_time;
            out_blk.samples.assign(scratch_samples.begin(),
                                   scratch_samples.begin() + blk_hdr.sample_count);

            result.blocks.push_back(std::move(out_blk));
            last_consumed_block_seq_ = blk_hdr.block_seq;
            cursor = blk_hdr.block_seq + 1;
            slot_done = true;
            break;
        }

        if (stop_polling) {
            break;
        }
        if (!slot_done) {
            // Contended seqlock after retries; yield to next poll without blocking producer.
            const std::uint64_t w_after = write_idx_ref.load(std::memory_order_acquire);
            if (w_after <= cursor + slot_capacity_ - 1) {
                break;
            }
            write_block_index = w_after;
        }
    }

    result.status = status();
    if (result.status.producer_status != ShmProducerStatus::Running &&
        result.status.verified_prefix_seq < result.status.committed_seq) {
        has_gap_ = true;
        result.status.has_gap = true;
        result.status.is_complete = false;
        if (!mismatch_diag_emitted_) {
            mismatch_diag_emitted_ = true;
            push_diag(result.diagnostics, "error", "shm.incomplete_prefix",
                      "Producer stopped in state '" +
                          std::string(to_string(result.status.producer_status)) +
                          "' with verified_prefix_seq (" +
                          std::to_string(result.status.verified_prefix_seq) +
                          ") < committed_seq (" +
                          std::to_string(result.status.committed_seq) + ")");
        }
    }
    return result;
}

} // namespace ddea::app
