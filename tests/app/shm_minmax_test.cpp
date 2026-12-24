#include "check.hpp"

#include <ddea/app/minmax_envelope.hpp>
#include <ddea/app/shm_consumer.hpp>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

namespace {

using namespace ddea::app;

void copy_cstr(char* dst, std::size_t cap, std::string_view src) {
    std::memset(dst, 0, cap);
    const std::size_t n = std::min(cap - 1, src.size());
    if (n > 0) std::memcpy(dst, src.data(), n);
}

std::size_t compute_shm_total_bytes(std::uint32_t signal_count,
                                    std::uint32_t slot_capacity,
                                    std::uint32_t max_samples_per_block) {
    const std::size_t slots_offset = sizeof(ShmHeader) + signal_count * sizeof(ShmSignalEntry);
    const std::size_t slot_stride = sizeof(ShmBlockHeader) + max_samples_per_block * sizeof(ShmSample);
    return slots_offset + static_cast<std::size_t>(slot_capacity) * slot_stride;
}

void init_shm_region(std::uint8_t* base,
                     const std::vector<SignalDescriptor>& signals,
                     std::uint32_t slot_capacity,
                     std::uint32_t max_samples_per_block,
                     double tick_seconds = 1e-8) {
    const std::size_t total_bytes = compute_shm_total_bytes(
        static_cast<std::uint32_t>(signals.size()), slot_capacity, max_samples_per_block);
    std::memset(base, 0, total_bytes);

    auto* hdr = reinterpret_cast<ShmHeader*>(base);
    hdr->magic = kShmMagic;
    hdr->version_major = kShmVersionMajor;
    hdr->version_minor = kShmVersionMinor;
    hdr->header_size = kShmHeaderSize;
    hdr->signal_count = static_cast<std::uint32_t>(signals.size());
    hdr->slot_capacity = slot_capacity;
    hdr->max_samples_per_block = max_samples_per_block;
    hdr->flags = 0;
    hdr->tick_seconds = tick_seconds;
    hdr->committed_seq = 0;
    hdr->verified_prefix_seq = 0;
    hdr->write_block_index = 0;
    hdr->producer_status = static_cast<std::uint64_t>(ShmProducerStatus::Running);

    for (std::size_t i = 0; i < signals.size(); ++i) {
        auto* ent = reinterpret_cast<ShmSignalEntry*>(
            base + sizeof(ShmHeader) + i * sizeof(ShmSignalEntry));
        copy_cstr(ent->id, sizeof(ent->id), signals[i].id);
        copy_cstr(ent->unit, sizeof(ent->unit), signals[i].unit);
        ent->quantity = static_cast<std::uint8_t>(signals[i].quantity);
        ent->kind = encode_signal_kind(signals[i].kind);
    }
}

void write_shm_slot(std::uint8_t* base,
                    std::uint64_t block_seq,
                    std::uint64_t commit_start,
                    std::uint64_t commit_end,
                    std::uint32_t block_flags,
                    const std::vector<ShmSample>& samples) {
    const auto* hdr = reinterpret_cast<const ShmHeader*>(base);
    const std::size_t slots_offset =
        sizeof(ShmHeader) + static_cast<std::size_t>(hdr->signal_count) * sizeof(ShmSignalEntry);
    const std::size_t slot_stride =
        sizeof(ShmBlockHeader) + static_cast<std::size_t>(hdr->max_samples_per_block) * sizeof(ShmSample);
    const std::size_t slot_idx = static_cast<std::size_t>((block_seq - 1) % hdr->slot_capacity);
    std::uint8_t* slot_ptr = base + slots_offset + slot_idx * slot_stride;
    auto* blk = reinterpret_cast<ShmBlockHeader*>(slot_ptr);

    std::atomic_ref<std::uint64_t> seq_gen_ref(blk->seq_gen);
    // Enter odd seqlock state
    seq_gen_ref.store(block_seq * 2u - 1u, std::memory_order_release);
    std::atomic_thread_fence(std::memory_order_seq_cst);

    blk->block_seq = block_seq;
    blk->commit_seq_start = commit_start;
    blk->commit_seq_end = commit_end;
    blk->sample_count = static_cast<std::uint32_t>(samples.size());
    blk->flags = block_flags;
    double tmin = 0.0;
    double tmax = 0.0;
    if (!samples.empty()) {
        tmin = samples.front().time_s;
        tmax = samples.back().time_s;
        std::memcpy(slot_ptr + sizeof(ShmBlockHeader), samples.data(),
                    samples.size() * sizeof(ShmSample));
    }
    blk->min_time = tmin;
    blk->max_time = tmax;
    blk->payload_crc32 = compute_crc32(samples.data(), samples.size() * sizeof(ShmSample));

    std::atomic_thread_fence(std::memory_order_seq_cst);
    // Commit even seqlock state = 2 * block_seq
    seq_gen_ref.store(block_seq * 2u, std::memory_order_release);

    auto* mut_hdr = reinterpret_cast<ShmHeader*>(base);
    std::atomic_ref<std::uint64_t>(mut_hdr->committed_seq).store(commit_end, std::memory_order_release);
    std::atomic_ref<std::uint64_t>(mut_hdr->write_block_index).store(block_seq, std::memory_order_release);
}

struct AlignedBuffer {
    alignas(64) std::vector<std::uint8_t> storage;
    explicit AlignedBuffer(std::size_t n) : storage(n + 64, 0) {}
    std::span<std::uint8_t> span(std::size_t n) {
        const auto addr = reinterpret_cast<std::uintptr_t>(storage.data());
        const std::size_t offset = (64 - (addr % 64)) % 64;
        return {storage.data() + offset, n};
    }
};

#ifdef _WIN32
struct Win32ShmProducerMapping {
    HANDLE handle = nullptr;
    std::uint8_t* view = nullptr;
    std::size_t size = 0;
    std::wstring name;

    Win32ShmProducerMapping(const std::wstring& map_name, std::size_t bytes)
        : size(bytes), name(map_name) {
        handle = ::CreateFileMappingW(
            INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0,
            static_cast<DWORD>(bytes), map_name.c_str());
        CHECK(handle != nullptr);
        view = static_cast<std::uint8_t*>(
            ::MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, bytes));
        CHECK(view != nullptr);
    }

    ~Win32ShmProducerMapping() {
        if (view != nullptr) ::UnmapViewOfFile(view);
        if (handle != nullptr) ::CloseHandle(handle);
    }
};

std::wstring unique_mapping_name(std::wstring_view tag) {
    static std::atomic<std::uint64_t> counter{0};
    return L"Local\\DDEA_Test_Shm_" + std::wstring(tag) + L"_" +
           std::to_wstring(::GetCurrentProcessId()) + L"_" +
           std::to_wstring(++counter);
}
#endif

const RunDiagnosticEntry* find_shm_diag(const std::vector<RunDiagnosticEntry>& diags,
                                        std::string_view code) {
    for (const auto& d : diags) {
        if (d.code == code) return &d;
    }
    return nullptr;
}

void test_win32_named_shm_and_buffer_validation() {
    const std::vector<SignalDescriptor> descs{
        {"v_out", "Output Voltage", SignalQuantity::Voltage, "V", "analog"},
        {"i_l", "Inductor Current", SignalQuantity::Current, "A", "analog"},
    };
    const std::size_t total_bytes = compute_shm_total_bytes(2, 4, 8);

    // Invalid / unaligned attach_buffer checks
    {
        AlignedBuffer ab(total_bytes + 8);
        auto sp = ab.span(total_bytes + 8);
        ShmPreviewConsumer consumer;
        std::vector<RunDiagnosticEntry> diags;
        // Unaligned pointer
        CHECK(!consumer.attach_buffer(sp.subspan(1), diags));
        CHECK(find_shm_diag(diags, "shm.unaligned_buffer") != nullptr);

        // Wrong magic
        diags.clear();
        CHECK(!consumer.attach_buffer(sp.subspan(0, total_bytes), diags));
        CHECK(find_shm_diag(diags, "shm.invalid_magic") != nullptr);
    }

#ifdef _WIN32
    const std::wstring map_name = unique_mapping_name(L"NamedBasic");
    Win32ShmProducerMapping producer(map_name, total_bytes);
    init_shm_region(producer.view, descs, 4, 8);

    ShmPreviewConsumer consumer;
    std::vector<RunDiagnosticEntry> diags;
    CHECK(consumer.attach_named(std::wstring_view(map_name), diags));
    CHECK(diags.empty());
    CHECK(consumer.is_attached());
    CHECK(consumer.signals().size() == 2);
    CHECK(consumer.slot_capacity() == 4);
    CHECK(consumer.max_samples_per_block() == 8);

    for (std::uint64_t b = 1; b <= 3; ++b) {
        std::vector<ShmSample> samples{
            {static_cast<double>(b) * 1e-4, 12.0 + 0.1 * static_cast<double>(b), 0, 0, {}},
            {static_cast<double>(b) * 1e-4, 2.0 + 0.05 * static_cast<double>(b), 1, 0, {}},
        };
        write_shm_slot(producer.view, b, (b - 1) * 10 + 1, b * 10, 0, samples);
    }
    auto* hdr = reinterpret_cast<ShmHeader*>(producer.view);
    std::atomic_ref<std::uint64_t>(hdr->verified_prefix_seq).store(30, std::memory_order_release);
    std::atomic_ref<std::uint64_t>(hdr->producer_status).store(
        static_cast<std::uint64_t>(ShmProducerStatus::Completed), std::memory_order_release);

    const ShmPollResult poll = consumer.poll();
    CHECK(poll.diagnostics.empty());
    CHECK(poll.blocks.size() == 3);
    CHECK(poll.status.connected);
    CHECK(poll.status.is_complete);
    CHECK(!poll.status.has_gap);
    CHECK(poll.status.committed_seq == 30);
    CHECK(poll.status.verified_prefix_seq == 30);
    CHECK(poll.blocks[2].samples[0].signal_index == 0);
    CHECK(std::abs(poll.blocks[2].samples[0].value - 12.3) < 1e-12);
#endif
}

void test_concurrent_backpressure_frame_skip_non_blocking() {
    const std::vector<SignalDescriptor> descs{
        {"v_sw", "Switch Voltage", SignalQuantity::Voltage, "V", "analog"},
    };
    const std::uint32_t slot_cap = 4;
    const std::uint32_t max_samples = 8;
    const std::uint64_t total_blocks = 120;
    const std::size_t total_bytes = compute_shm_total_bytes(1, slot_cap, max_samples);

#ifdef _WIN32
    const std::wstring map_name = unique_mapping_name(L"Backpressure");
    Win32ShmProducerMapping mapping(map_name, total_bytes);
    std::uint8_t* region = mapping.view;
#else
    AlignedBuffer buf(total_bytes);
    auto sp = buf.span(total_bytes);
    std::uint8_t* region = sp.data();
#endif
    init_shm_region(region, descs, slot_cap, max_samples);

    ShmPreviewConsumer consumer;
    std::vector<RunDiagnosticEntry> diags;
#ifdef _WIN32
    CHECK(consumer.attach_named(std::wstring_view(map_name), diags));
#else
    CHECK(consumer.attach_buffer(sp, diags));
#endif
    CHECK(diags.empty());

    std::atomic<bool> producer_done{false};
    std::uint64_t producer_elapsed_ms = 0;

    // Producer writes 120 blocks rapidly without waiting for slow consumer.
    std::thread producer([&]() {
        const auto t0 = std::chrono::steady_clock::now();
        auto* hdr = reinterpret_cast<ShmHeader*>(region);
        std::atomic_ref<std::uint32_t>(hdr->flags).store(kShmFlagBackpressure, std::memory_order_release);

        for (std::uint64_t b = 1; b <= total_blocks; ++b) {
            std::vector<ShmSample> samples;
            samples.reserve(max_samples);
            for (std::uint32_t i = 0; i < max_samples; ++i) {
                const double t = static_cast<double>((b - 1) * max_samples + i) * 1e-6;
                const double val = static_cast<double>(b * 1000 + i);
                samples.push_back({t, val, 0, 0, {}});
            }
            write_shm_slot(region, b, (b - 1) * 5 + 1, b * 5, 0, samples);
            std::atomic_ref<std::uint64_t>(hdr->verified_prefix_seq).store(b * 5, std::memory_order_release);
            // Tiny yield to let consumer contend mid-stream while still heavily overrunning 4 slots.
            if (b % 20 == 0) {
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }
        }
        std::atomic_ref<std::uint64_t>(hdr->producer_status).store(
            static_cast<std::uint64_t>(ShmProducerStatus::Completed), std::memory_order_release);
        const auto t1 = std::chrono::steady_clock::now();
        producer_elapsed_ms = static_cast<std::uint64_t>(
            std::chrono::duration_cast<std::chrono::milliseconds>(t1 - t0).count());
        producer_done.store(true, std::memory_order_release);
    });

    std::uint64_t consumed_blocks = 0;
    std::uint64_t last_seen_block = 0;
    while (!producer_done.load(std::memory_order_acquire)) {
        // Deliberately slow consumer: sleeps 8 ms between polls so 4-slot ring overruns!
        std::this_thread::sleep_for(std::chrono::milliseconds(8));
        const ShmPollResult r = consumer.poll();
        CHECK(!r.status.has_gap);
        for (const auto& blk : r.blocks) {
            CHECK(blk.block_seq > last_seen_block);
            last_seen_block = blk.block_seq;
            CHECK(blk.samples.size() == max_samples);
            for (std::uint32_t i = 0; i < max_samples; ++i) {
                CHECK(blk.samples[i].value == static_cast<double>(blk.block_seq * 1000 + i));
            }
            ++consumed_blocks;
        }
    }
    producer.join();

    // Final drain after producer completion
    const ShmPollResult final_r = consumer.poll();
    CHECK(!final_r.status.has_gap);
    for (const auto& blk : final_r.blocks) {
        CHECK(blk.block_seq > last_seen_block);
        last_seen_block = blk.block_seq;
        for (std::uint32_t i = 0; i < max_samples; ++i) {
            CHECK(blk.samples[i].value == static_cast<double>(blk.block_seq * 1000 + i));
        }
        ++consumed_blocks;
    }

    const ShmStatusSnapshot st = consumer.status();
    CHECK(producer_elapsed_ms < 1000);
    CHECK(st.preview_skipped_frames > 0);
    CHECK(!st.has_gap);
    CHECK(st.is_complete);
    CHECK(st.backpressure_active);
    CHECK(st.last_consumed_block_seq == total_blocks);
    CHECK(consumed_blocks < total_blocks);

    // Verify the final 4 committed raw blocks in the ring remain bit-for-bit intact.
    const std::size_t slots_offset = sizeof(ShmHeader) + sizeof(ShmSignalEntry);
    const std::size_t slot_stride = sizeof(ShmBlockHeader) + max_samples * sizeof(ShmSample);
    for (std::uint64_t b = total_blocks - slot_cap + 1; b <= total_blocks; ++b) {
        const std::size_t slot_idx = static_cast<std::size_t>((b - 1) % slot_cap);
        const std::uint8_t* slot_ptr = region + slots_offset + slot_idx * slot_stride;
        const auto* blk = reinterpret_cast<const ShmBlockHeader*>(slot_ptr);
        CHECK(blk->block_seq == b);
        CHECK(blk->seq_gen == 2u * b);
        const auto* smp = reinterpret_cast<const ShmSample*>(slot_ptr + sizeof(ShmBlockHeader));
        for (std::uint32_t i = 0; i < max_samples; ++i) {
            CHECK(smp[i].value == static_cast<double>(b * 1000 + i));
        }
    }
}

void test_gap_detection_vs_benign_live_lag_and_partial_tail() {
    const std::vector<SignalDescriptor> descs{
        {"v_out", "Vout", SignalQuantity::Voltage, "V", "analog"},
    };
    const std::uint32_t slot_cap = 8;
    const std::uint32_t max_samples = 16;
    const std::size_t total_bytes = compute_shm_total_bytes(1, slot_cap, max_samples);

    // 1) Benign live lag D < S while Running vs integrity gap when stopped with D < S + partial tail
    {
        AlignedBuffer ab(total_bytes);
        auto sp = ab.span(total_bytes);
        init_shm_region(sp.data(), descs, slot_cap, max_samples);

        ShmPreviewConsumer consumer;
        std::vector<RunDiagnosticEntry> diags;
        CHECK(consumer.attach_buffer(sp, diags));

        // Write full block 1 (16 samples, commit 1..50), disk verified_prefix_seq lagging at 30 while Running
        std::vector<ShmSample> full_samples;
        for (int i = 0; i < 16; ++i) {
            full_samples.push_back({static_cast<double>(i) * 1e-6, 12.0, 0, 0, {}});
        }
        write_shm_slot(sp.data(), 1, 1, 50, 0, full_samples);
        auto* hdr = reinterpret_cast<ShmHeader*>(sp.data());
        std::atomic_ref<std::uint64_t>(hdr->verified_prefix_seq).store(30, std::memory_order_release);

        const ShmPollResult r_live = consumer.poll();
        CHECK(r_live.blocks.size() == 1);
        CHECK(!r_live.status.has_gap); // Benign live D < S while Running
        CHECK(!r_live.status.is_complete);

        // Flush partial tail block 2 (3 samples < 16) on pause/complete
        std::vector<ShmSample> tail_samples{
            {16e-6, 12.1, 0, 0, {}},
            {17e-6, 12.2, 0, 0, {}},
            {18e-6, 12.3, 0, 0, {}},
        };
        write_shm_slot(sp.data(), 2, 51, 55, kBlockFlagPartialTail, tail_samples);
        std::atomic_ref<std::uint32_t>(hdr->flags).store(kShmFlagTailFlushed, std::memory_order_release);
        std::atomic_ref<std::uint64_t>(hdr->verified_prefix_seq).store(55, std::memory_order_release);
        std::atomic_ref<std::uint64_t>(hdr->producer_status).store(
            static_cast<std::uint64_t>(ShmProducerStatus::Completed), std::memory_order_release);

        const ShmPollResult r_tail = consumer.poll();
        CHECK(r_tail.blocks.size() == 1);
        CHECK(r_tail.blocks[0].samples.size() == 3);
        CHECK((r_tail.blocks[0].flags & kBlockFlagPartialTail) != 0);
        CHECK(r_tail.status.has_partial_tail);
        CHECK(r_tail.status.tail_flushed);
        CHECK(!r_tail.status.has_gap);
        CHECK(r_tail.status.is_complete);
    }

    // 2) Stopped with D < S -> integrity gap!
    {
        AlignedBuffer ab(total_bytes);
        auto sp = ab.span(total_bytes);
        init_shm_region(sp.data(), descs, slot_cap, max_samples);
        ShmPreviewConsumer consumer;
        std::vector<RunDiagnosticEntry> diags;
        CHECK(consumer.attach_buffer(sp, diags));

        write_shm_slot(sp.data(), 1, 1, 50, 0, {{0.0, 12.0, 0, 0, {}}});
        auto* hdr = reinterpret_cast<ShmHeader*>(sp.data());
        std::atomic_ref<std::uint64_t>(hdr->verified_prefix_seq).store(30, std::memory_order_release);
        std::atomic_ref<std::uint64_t>(hdr->producer_status).store(
            static_cast<std::uint64_t>(ShmProducerStatus::Cancelled), std::memory_order_release);

        const ShmPollResult r = consumer.poll();
        CHECK(r.status.has_gap);
        CHECK(!r.status.is_complete);
        CHECK(find_shm_diag(r.diagnostics, "shm.incomplete_prefix") != nullptr);
    }

    // 3) Missing block_seq inside un-overwritten ring window
    {
        AlignedBuffer ab(total_bytes);
        auto sp = ab.span(total_bytes);
        init_shm_region(sp.data(), descs, slot_cap, max_samples);
        ShmPreviewConsumer consumer;
        std::vector<RunDiagnosticEntry> diags;
        CHECK(consumer.attach_buffer(sp, diags));

        write_shm_slot(sp.data(), 1, 1, 10, 0, {{0.0, 1.0, 0, 0, {}}});
        // Skip block 2 (slot 1 left empty with seq_gen == 0) and write block 3
        write_shm_slot(sp.data(), 3, 21, 30, 0, {{2e-6, 3.0, 0, 0, {}}});

        const ShmPollResult r = consumer.poll();
        CHECK(r.blocks.size() == 1);
        CHECK(r.status.has_gap);
        CHECK(r.status.first_gap_block_seq.has_value() && *r.status.first_gap_block_seq == 2);
        CHECK(find_shm_diag(r.diagnostics, "shm.missing_slot") != nullptr);
    }

    // 4) Stable-read CRC mismatch
    {
        AlignedBuffer ab(total_bytes);
        auto sp = ab.span(total_bytes);
        init_shm_region(sp.data(), descs, slot_cap, max_samples);
        ShmPreviewConsumer consumer;
        std::vector<RunDiagnosticEntry> diags;
        CHECK(consumer.attach_buffer(sp, diags));

        write_shm_slot(sp.data(), 1, 1, 10, 0, {{0.0, 5.0, 0, 0, {}}});
        // Corrupt sample payload byte after commit without updating seq_gen or payload_crc32
        const std::size_t slots_offset = sizeof(ShmHeader) + sizeof(ShmSignalEntry);
        sp.data()[slots_offset + sizeof(ShmBlockHeader) + 8] ^= 0xFFu;

        const ShmPollResult r = consumer.poll();
        CHECK(r.blocks.empty());
        CHECK(r.status.has_gap);
        CHECK(r.status.first_gap_block_seq.has_value() && *r.status.first_gap_block_seq == 1);
        CHECK(find_shm_diag(r.diagnostics, "shm.crc_mismatch") != nullptr);
    }
}

void test_minmax_envelope_and_ddeaenv1_alignment() {
    MultiResEnvelopeCache cache;
    const std::vector<SignalDescriptor> descs{
        {"v_sw", "Switch Node", SignalQuantity::Voltage, "V", "analog"},
        {"i_l", "Inductor Current", SignalQuantity::Current, "A", "analog"},
        {"duty", "Duty Cycle", SignalQuantity::Dimensionless, "1", "register"},
    };
    cache.configure({"s", 1e-8, 0.0}, descs);

    // Feed 12,000 samples per signal (exceeding 4096 pyramid threshold) with extreme spikes and (Left, Right) jumps.
    const std::size_t n = 12000;
    for (std::size_t i = 0; i < n; ++i) {
        const double t = static_cast<double>(i) * 1e-6;
        double v_sw = 12.0 + std::sin(static_cast<double>(i) * 0.05);
        if (i == 3500) v_sw = 48.75;  // sharp positive spike
        if (i == 8200) v_sw = -9.25;  // sharp negative spike

        if (i == 5000) {
            cache.append_sample(0, {t, SampleSide::Left, v_sw});
            cache.append_sample(0, {t, SampleSide::Right, 0.0});
        } else {
            cache.append_sample(0, {t, SampleSide::Continuous, v_sw});
        }
        cache.append_sample(1, {t, SampleSide::Continuous, 2.0 + 0.5 * std::cos(static_cast<double>(i) * 0.03)});
        cache.append_sample(2, {t, SampleSide::Continuous, (i < 6000) ? 0.50 : 0.65});
    }
    cache.set_run_status(100, 105, false, true, true);

    // Verify pyramid levels and unmutated raw samples
    CHECK(cache.raw_samples(0).size() == n + 1); // +1 for (Left, Right) pair at i=5000
    CHECK(cache.pyramid_level_size(0, 16) > 0);
    CHECK(cache.pyramid_level_size(0, 256) > 0);
    CHECK(cache.pyramid_level_size(0, 4096) >= 3);
    CHECK(cache.jump_markers(0).size() == 1);
    CHECK(std::abs(cache.jump_markers(0)[0].time - 5000e-6) < 1e-12);
    CHECK(std::abs(cache.jump_markers(0)[0].right_value - 0.0) < 1e-12);

    const auto bounds = cache.time_bounds();
    CHECK(bounds.has_value());
    const EnvelopeFrame frame = cache.build_screen_envelope(bounds->first, bounds->second, 200);
    CHECK(frame.signals.size() == 3);
    CHECK(!frame.is_complete);
    CHECK(frame.has_gap);
    CHECK(frame.has_partial_tail);
    CHECK(frame.verified_prefix_d == 100);
    CHECK(frame.last_commit_s == 105);

    const auto& sig0 = frame.signals[0];
    CHECK(!sig0.buckets.empty() && sig0.buckets.size() <= 200);
    CHECK(sig0.jump_markers.size() == 1);

    // Extrema preservation: global min/max across buckets must capture exact -9.25 and +48.75 spikes!
    double env_min = sig0.buckets[0].v_min;
    double env_max = sig0.buckets[0].v_max;
    for (const auto& b : sig0.buckets) {
        if (b.v_min < env_min) env_min = b.v_min;
        if (b.v_max > env_max) env_max = b.v_max;
    }
    CHECK(std::abs(env_min - (-9.25)) < 1e-12);
    CHECK(std::abs(env_max - 48.75) < 1e-12);

    // DDEAENV1 serialization + 8-byte alignment check (with odd signal count = 3!)
    const std::vector<std::uint8_t> bytes = serialize_envelope_buffer(frame);
    CHECK(bytes.size() >= sizeof(EnvelopeBinaryHeader));
    EnvelopeBinaryHeader hdr{};
    std::memcpy(&hdr, bytes.data(), sizeof(hdr));
    CHECK(std::memcmp(hdr.magic, kEnvelopeBinaryMagic, 8) == 0);
    CHECK(hdr.signal_count == 3);
    const std::size_t buckets_offset =
        sizeof(EnvelopeBinaryHeader) + hdr.signal_count * sizeof(EnvelopeBinarySignalEntry);
    const std::size_t jumps_offset =
        buckets_offset + static_cast<std::size_t>(hdr.total_buckets) * sizeof(EnvelopeBucket);
    CHECK((buckets_offset % 8) == 0);
    CHECK((jumps_offset % 8) == 0);
    CHECK(bytes.size() == jumps_offset + static_cast<std::size_t>(hdr.total_jump_markers) * sizeof(JumpMarker));

    // Round-trip deserialization
    EnvelopeFrame decoded;
    std::vector<Diagnostic> diags;
    CHECK(deserialize_envelope_buffer(bytes, decoded, diags));
    CHECK(diags.empty());
    CHECK(decoded.verified_prefix_d == 100);
    CHECK(decoded.last_commit_s == 105);
    CHECK(!decoded.is_complete && decoded.has_gap && decoded.has_partial_tail);
    CHECK(decoded.signals.size() == 3);
    CHECK(decoded.signals[0].buckets.size() == sig0.buckets.size());
    CHECK(decoded.signals[0].jump_markers.size() == 1);
    CHECK(std::abs(decoded.signals[0].jump_markers[0].left_value - sig0.jump_markers[0].left_value) < 1e-12);
    CHECK(std::abs(decoded.signals[0].buckets[0].v_min - sig0.buckets[0].v_min) < 1e-12);

    // Truncated buffer must fail cleanly
    {
        std::vector<Diagnostic> errs;
        EnvelopeFrame bad;
        CHECK(!deserialize_envelope_buffer(std::span<const std::uint8_t>(bytes.data(), bytes.size() - 4), bad, errs));
        CHECK(!errs.empty());
    }
}

void test_tight_ring_overrun_immediate_completion_race() {
    const std::vector<SignalDescriptor> descs{
        {"v_sw", "Switch Voltage", SignalQuantity::Voltage, "V", "analog"},
    };
    const std::uint32_t slot_cap = 4;
    const std::uint32_t max_samples = 4;
    const std::uint64_t total_blocks = 2000;
    const std::size_t total_bytes = compute_shm_total_bytes(1, slot_cap, max_samples);

    for (int trial = 0; trial < 5; ++trial) {
        AlignedBuffer buf(total_bytes);
        auto sp = buf.span(total_bytes);
        init_shm_region(sp.data(), descs, slot_cap, max_samples);

        ShmPreviewConsumer consumer;
        std::vector<RunDiagnosticEntry> diags;
        CHECK(consumer.attach_buffer(sp, diags));
        CHECK(diags.empty());

        std::atomic<bool> start_flag{false};
        std::atomic<bool> producer_done{false};

        std::thread producer([&]() {
            while (!start_flag.load(std::memory_order_acquire)) {
                std::this_thread::yield();
            }
            auto* hdr = reinterpret_cast<ShmHeader*>(sp.data());
            for (std::uint64_t b = 1; b <= total_blocks; ++b) {
                std::vector<ShmSample> samples;
                samples.reserve(max_samples);
                for (std::uint32_t i = 0; i < max_samples; ++i) {
                    const double t = static_cast<double>((b - 1) * max_samples + i) * 1e-6;
                    samples.push_back({t, static_cast<double>(b * 100 + i), 0, 0, {}});
                }
                write_shm_slot(sp.data(), b, b, b, 0, samples);
                std::atomic_ref<std::uint64_t>(hdr->verified_prefix_seq).store(b, std::memory_order_release);
            }
            // Immediate completion transition right after rapid ring overrun
            std::atomic_ref<std::uint64_t>(hdr->producer_status).store(
                static_cast<std::uint64_t>(ShmProducerStatus::Completed), std::memory_order_release);
            producer_done.store(true, std::memory_order_release);
        });

        start_flag.store(true, std::memory_order_release);
        while (!producer_done.load(std::memory_order_acquire)) {
            const ShmPollResult r = consumer.poll();
            CHECK(!r.status.has_gap);
            CHECK(find_shm_diag(r.diagnostics, "shm.block_seq_gap") == nullptr);
        }
        producer.join();

        const ShmPollResult tail_r = consumer.poll();
        CHECK(!tail_r.status.has_gap);
        CHECK(find_shm_diag(tail_r.diagnostics, "shm.block_seq_gap") == nullptr);
        CHECK(tail_r.status.is_complete);
        CHECK(!tail_r.status.first_gap_block_seq.has_value());
        CHECK(tail_r.status.last_consumed_block_seq == total_blocks);
    }
}

} // namespace

int main() {
    test_win32_named_shm_and_buffer_validation();
    test_concurrent_backpressure_frame_skip_non_blocking();
    test_gap_detection_vs_benign_live_lag_and_partial_tail();
    test_minmax_envelope_and_ddeaenv1_alignment();
    test_tight_ring_overrun_immediate_completion_race();
    return 0;
}
