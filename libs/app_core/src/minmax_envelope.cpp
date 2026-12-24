#include <ddea/app/minmax_envelope.hpp>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <limits>
#include <stdexcept>

namespace ddea::app {
namespace {

std::string trim_fixed_cstr(const char* buf, std::size_t max_len) {
    std::size_t len = 0;
    while (len < max_len && buf[len] != '\0') {
        ++len;
    }
    return std::string(buf, len);
}

void copy_fixed_cstr(char* dst, std::size_t dst_size, std::string_view src) noexcept {
    if (dst_size == 0) return;
    std::memset(dst, 0, dst_size);
    const std::size_t n = std::min(dst_size - 1, src.size());
    if (n > 0) {
        std::memcpy(dst, src.data(), n);
    }
}

SampleSide decode_sample_side_u8(std::uint8_t side) noexcept {
    switch (side) {
    case 1: return SampleSide::Left;
    case 2: return SampleSide::Right;
    default: return SampleSide::Continuous;
    }
}

double evaluate_segment_at(const WaveformSample& a,
                           const WaveformSample& b,
                           double t,
                           bool is_analog) noexcept {
    if (!is_analog) {
        return a.value;
    }
    const double dt = b.time - a.time;
    if (dt <= 0.0) {
        return b.value;
    }
    const double alpha = (t - a.time) / dt;
    return a.value + alpha * (b.value - a.value);
}

} // namespace

void MultiResEnvelopeCache::clear() noexcept {
    timescale_ = Timescale{};
    descriptors_.clear();
    signals_.clear();
    verified_prefix_d_ = 0;
    last_commit_s_ = 0;
    is_complete_ = false;
    has_gap_ = false;
    has_partial_tail_ = false;
}

void MultiResEnvelopeCache::configure(const Timescale& timescale,
                                      const std::vector<SignalDescriptor>& signals) {
    clear();
    timescale_ = timescale;
    descriptors_ = signals;
    signals_.resize(signals.size());
    for (std::size_t i = 0; i < signals.size(); ++i) {
        signals_[i].descriptor = signals[i];
    }
}

void MultiResEnvelopeCache::ingest_dataset(const WaveformDataset& dataset) {
    std::vector<SignalDescriptor> descs;
    descs.reserve(dataset.signals.size());
    for (const auto& s : dataset.signals) {
        descs.push_back(s.descriptor);
    }
    configure(dataset.timescale, descs);
    for (std::size_t i = 0; i < dataset.signals.size(); ++i) {
        append_samples(i, dataset.signals[i].samples);
    }
}

void MultiResEnvelopeCache::ingest_signal(const SignalSeries& series) {
    for (std::size_t i = 0; i < signals_.size(); ++i) {
        if (signals_[i].descriptor.id == series.descriptor.id) {
            append_samples(i, series.samples);
            return;
        }
    }
    descriptors_.push_back(series.descriptor);
    SignalCache sc;
    sc.descriptor = series.descriptor;
    signals_.push_back(std::move(sc));
    append_samples(signals_.size() - 1, series.samples);
}

void MultiResEnvelopeCache::append_sample(std::size_t signal_index, const WaveformSample& sample) {
    if (signal_index >= signals_.size()) {
        throw std::out_of_range("MultiResEnvelopeCache::append_sample: signal_index out of range");
    }
    append_sample_to_signal(signals_[signal_index], sample);
}

void MultiResEnvelopeCache::append_samples(std::size_t signal_index,
                                           std::span<const WaveformSample> samples) {
    if (signal_index >= signals_.size()) {
        throw std::out_of_range("MultiResEnvelopeCache::append_samples: signal_index out of range");
    }
    SignalCache& sig = signals_[signal_index];
    sig.samples.reserve(sig.samples.size() + samples.size());
    for (const auto& s : samples) {
        append_sample_to_signal(sig, s);
    }
}

void MultiResEnvelopeCache::ingest_shm_blocks(std::span<const ShmConsumedBlock> blocks) {
    for (const auto& blk : blocks) {
        for (const auto& s : blk.samples) {
            if (s.signal_index < signals_.size()) {
                append_sample_to_signal(
                    signals_[s.signal_index],
                    WaveformSample{s.time_s, decode_sample_side_u8(s.side), s.value});
            }
        }
    }
}

void MultiResEnvelopeCache::set_run_status(std::uint64_t verified_prefix_d,
                                           std::uint64_t last_commit_s,
                                           bool is_complete,
                                           bool has_gap,
                                           bool has_partial_tail) noexcept {
    verified_prefix_d_ = verified_prefix_d;
    last_commit_s_ = last_commit_s;
    is_complete_ = is_complete;
    has_gap_ = has_gap;
    has_partial_tail_ = has_partial_tail;
}

void MultiResEnvelopeCache::update_pyramid_level(std::vector<EnvelopeBucket>& level,
                                                 std::size_t sample_idx,
                                                 std::size_t bin_factor,
                                                 const WaveformSample& sample) {
    const std::size_t bin_idx = sample_idx / bin_factor;
    if (bin_idx >= level.size()) {
        EnvelopeBucket b;
        b.t_start = sample.time;
        b.t_end = sample.time;
        b.v_min = sample.value;
        b.v_max = sample.value;
        b.v_entry = sample.value;
        b.v_exit = sample.value;
        level.push_back(b);
    } else {
        EnvelopeBucket& b = level[bin_idx];
        b.t_end = sample.time;
        if (sample.value < b.v_min) b.v_min = sample.value;
        if (sample.value > b.v_max) b.v_max = sample.value;
        b.v_exit = sample.value;
    }
}

void MultiResEnvelopeCache::append_sample_to_signal(SignalCache& sig, const WaveformSample& sample) {
    if (!std::isfinite(sample.time) || !std::isfinite(sample.value)) {
        return;
    }
    if (!sig.samples.empty() && sample.time < sig.samples.back().time) {
        return;
    }
    if (!sig.samples.empty() &&
        sig.samples.back().side == SampleSide::Left &&
        sample.side == SampleSide::Right) {
        sig.jumps.push_back(JumpMarker{sample.time, sig.samples.back().value, sample.value});
    }
    const std::size_t idx = sig.samples.size();
    sig.samples.push_back(sample);
    update_pyramid_level(sig.level_16, idx, 16, sample);
    update_pyramid_level(sig.level_256, idx, 256, sample);
    update_pyramid_level(sig.level_4096, idx, 4096, sample);
}

EnvelopeBucket MultiResEnvelopeCache::query_pyramid_range(const SignalCache& sig,
                                                          std::size_t l,
                                                          std::size_t r) {
    EnvelopeBucket out;
    out.t_start = sig.samples[l].time;
    out.t_end = sig.samples[r - 1].time;
    out.v_entry = sig.samples[l].value;
    out.v_exit = sig.samples[r - 1].value;

    double vmin = std::numeric_limits<double>::infinity();
    double vmax = -std::numeric_limits<double>::infinity();

    std::size_t pos = l;
    while (pos < r) {
        if ((pos % 4096 == 0) && (pos + 4096 <= r)) {
            const EnvelopeBucket& b = sig.level_4096[pos / 4096];
            if (b.v_min < vmin) vmin = b.v_min;
            if (b.v_max > vmax) vmax = b.v_max;
            pos += 4096;
        } else if ((pos % 256 == 0) && (pos + 256 <= r)) {
            const EnvelopeBucket& b = sig.level_256[pos / 256];
            if (b.v_min < vmin) vmin = b.v_min;
            if (b.v_max > vmax) vmax = b.v_max;
            pos += 256;
        } else if ((pos % 16 == 0) && (pos + 16 <= r)) {
            const EnvelopeBucket& b = sig.level_16[pos / 16];
            if (b.v_min < vmin) vmin = b.v_min;
            if (b.v_max > vmax) vmax = b.v_max;
            pos += 16;
        } else {
            const double v = sig.samples[pos].value;
            if (v < vmin) vmin = v;
            if (v > vmax) vmax = v;
            ++pos;
        }
    }

    out.v_min = vmin;
    out.v_max = vmax;
    return out;
}

EnvelopeFrame MultiResEnvelopeCache::build_screen_envelope(double view_start,
                                                           double view_end,
                                                           std::size_t pixel_width) const {
    EnvelopeFrame frame;
    frame.view_start = view_start;
    frame.view_end = view_end;
    frame.verified_prefix_d = verified_prefix_d_;
    frame.last_commit_s = last_commit_s_;
    frame.is_complete = is_complete_;
    frame.has_gap = has_gap_;
    frame.has_partial_tail = has_partial_tail_;
    frame.signals.resize(signals_.size());

    const bool valid_view = std::isfinite(view_start) && std::isfinite(view_end) && view_end > view_start;
    const std::size_t width = std::max<std::size_t>(1, pixel_width);

    for (std::size_t si = 0; si < signals_.size(); ++si) {
        const SignalCache& sig = signals_[si];
        EnvelopeSignalFrame& sf = frame.signals[si];
        sf.descriptor = sig.descriptor;

        if (!valid_view || sig.samples.empty()) {
            continue;
        }

        // Preserve all exact (Left, Right) jump markers inside [view_start, view_end].
        const auto j_begin = std::lower_bound(
            sig.jumps.begin(), sig.jumps.end(), view_start,
            [](const JumpMarker& j, double t) { return j.time < t; });
        const auto j_end = std::upper_bound(
            j_begin, sig.jumps.end(), view_end,
            [](double t, const JumpMarker& j) { return t < j.time; });
        sf.jump_markers.assign(j_begin, j_end);

        const auto it_begin = std::lower_bound(
            sig.samples.begin(), sig.samples.end(), view_start,
            [](const WaveformSample& s, double t) { return s.time < t; });
        const auto it_end = std::upper_bound(
            it_begin, sig.samples.end(), view_end,
            [](double t, const WaveformSample& s) { return t < s.time; });

        const std::size_t i_begin = static_cast<std::size_t>(it_begin - sig.samples.begin());
        const std::size_t i_end = static_cast<std::size_t>(it_end - sig.samples.begin());

        if (i_begin == i_end) {
            // No raw sample inside [view_start, view_end], check if view falls strictly between samples.
            if (i_begin > 0 && i_begin < sig.samples.size()) {
                const bool is_analog = (sig.descriptor.kind == "analog");
                const double v0 = evaluate_segment_at(sig.samples[i_begin - 1], sig.samples[i_begin], view_start, is_analog);
                const double v1 = evaluate_segment_at(sig.samples[i_begin - 1], sig.samples[i_begin], view_end, is_analog);
                sf.buckets.push_back(EnvelopeBucket{
                    view_start, view_end, std::min(v0, v1), std::max(v0, v1), v0, v1});
            }
            continue;
        }

        const std::size_t count = i_end - i_begin;
        const double span = view_end - view_start;

        if (count <= 4096) {
            const double inv_span_w = static_cast<double>(width) / span;
            sf.buckets.reserve(std::min(count, width));

            std::size_t current_col = std::numeric_limits<std::size_t>::max();
            EnvelopeBucket active{};

            for (std::size_t idx = i_begin; idx < i_end; ++idx) {
                const WaveformSample& s = sig.samples[idx];
                const double rel = (s.time - view_start) * inv_span_w;
                std::size_t col = 0;
                if (rel > 0.0) {
                    col = static_cast<std::size_t>(rel);
                    if (col >= width) col = width - 1;
                }
                if (col != current_col) {
                    if (current_col != std::numeric_limits<std::size_t>::max()) {
                        sf.buckets.push_back(active);
                    }
                    current_col = col;
                    active = EnvelopeBucket{s.time, s.time, s.value, s.value, s.value, s.value};
                } else {
                    active.t_end = s.time;
                    if (s.value < active.v_min) active.v_min = s.value;
                    if (s.value > active.v_max) active.v_max = s.value;
                    active.v_exit = s.value;
                }
            }
            if (current_col != std::numeric_limits<std::size_t>::max()) {
                sf.buckets.push_back(active);
            }
        } else {
            const double col_dt = span / static_cast<double>(width);
            sf.buckets.reserve(width);

            std::size_t cur_idx = i_begin;
            for (std::size_t col = 0; col < width && cur_idx < i_end; ++col) {
                std::size_t next_idx = i_end;
                if (col + 1 < width) {
                    const double col_end_t = view_start + static_cast<double>(col + 1) * col_dt;
                    if (sig.samples[cur_idx].time >= col_end_t) {
                        continue;
                    }
                    const auto it_next = std::lower_bound(
                        sig.samples.begin() + static_cast<std::ptrdiff_t>(cur_idx),
                        sig.samples.begin() + static_cast<std::ptrdiff_t>(i_end),
                        col_end_t,
                        [](const WaveformSample& s, double t) { return s.time < t; });
                    next_idx = static_cast<std::size_t>(it_next - sig.samples.begin());
                }
                if (next_idx > cur_idx) {
                    sf.buckets.push_back(query_pyramid_range(sig, cur_idx, next_idx));
                    cur_idx = next_idx;
                }
            }
        }
    }

    return frame;
}

const std::vector<WaveformSample>& MultiResEnvelopeCache::raw_samples(std::size_t signal_index) const {
    if (signal_index >= signals_.size()) {
        throw std::out_of_range("MultiResEnvelopeCache::raw_samples: signal_index out of range");
    }
    return signals_[signal_index].samples;
}

const std::vector<JumpMarker>& MultiResEnvelopeCache::jump_markers(std::size_t signal_index) const {
    if (signal_index >= signals_.size()) {
        throw std::out_of_range("MultiResEnvelopeCache::jump_markers: signal_index out of range");
    }
    return signals_[signal_index].jumps;
}

std::size_t MultiResEnvelopeCache::pyramid_level_size(std::size_t signal_index,
                                                      std::size_t bin_factor) const {
    if (signal_index >= signals_.size()) {
        throw std::out_of_range("MultiResEnvelopeCache::pyramid_level_size: signal_index out of range");
    }
    const SignalCache& sig = signals_[signal_index];
    switch (bin_factor) {
    case 16: return sig.level_16.size();
    case 256: return sig.level_256.size();
    case 4096: return sig.level_4096.size();
    default:
        throw std::invalid_argument("Unsupported pyramid bin_factor (expected 16, 256, or 4096)");
    }
}

std::optional<std::pair<double, double>> MultiResEnvelopeCache::time_bounds() const noexcept {
    bool any = false;
    double t_min = std::numeric_limits<double>::infinity();
    double t_max = -std::numeric_limits<double>::infinity();
    for (const auto& sig : signals_) {
        if (!sig.samples.empty()) {
            any = true;
            if (sig.samples.front().time < t_min) t_min = sig.samples.front().time;
            if (sig.samples.back().time > t_max) t_max = sig.samples.back().time;
        }
    }
    if (!any) return std::nullopt;
    return std::make_pair(t_min, t_max);
}

std::vector<std::uint8_t> serialize_envelope_buffer(const EnvelopeFrame& frame) {
    std::uint64_t total_buckets_u64 = 0;
    std::uint64_t total_jumps_u64 = 0;
    for (const auto& sig : frame.signals) {
        total_buckets_u64 += sig.buckets.size();
        total_jumps_u64 += sig.jump_markers.size();
    }

    if (frame.signals.size() > std::numeric_limits<std::uint32_t>::max() ||
        total_buckets_u64 > std::numeric_limits<std::uint32_t>::max() ||
        total_jumps_u64 > std::numeric_limits<std::uint32_t>::max()) {
        throw std::overflow_error("EnvelopeFrame exceeds 32-bit DDEAENV1 count limit");
    }

    const std::size_t sig_count = frame.signals.size();
    const std::size_t total_buckets = static_cast<std::size_t>(total_buckets_u64);
    const std::size_t total_jumps = static_cast<std::size_t>(total_jumps_u64);

    const std::size_t sig_table_offset = sizeof(EnvelopeBinaryHeader);
    const std::size_t buckets_offset = sig_table_offset + sig_count * sizeof(EnvelopeBinarySignalEntry);
    const std::size_t jumps_offset = buckets_offset + total_buckets * sizeof(EnvelopeBucket);
    const std::size_t total_bytes = jumps_offset + total_jumps * sizeof(JumpMarker);

    std::vector<std::uint8_t> buffer(total_bytes, 0);

    EnvelopeBinaryHeader hdr{};
    std::memcpy(hdr.magic, kEnvelopeBinaryMagic, sizeof(hdr.magic));
    hdr.version = kEnvelopeBinaryVersion;
    hdr.signal_count = static_cast<std::uint32_t>(sig_count);
    hdr.view_start = frame.view_start;
    hdr.view_end = frame.view_end;
    hdr.verified_prefix_d = frame.verified_prefix_d;
    hdr.last_commit_s = frame.last_commit_s;
    hdr.flags = (frame.is_complete ? kEnvelopeFlagComplete : 0u) |
                (frame.has_gap ? kEnvelopeFlagHasGap : 0u) |
                (frame.has_partial_tail ? kEnvelopeFlagHasPartialTail : 0u);
    hdr.total_buckets = static_cast<std::uint32_t>(total_buckets);
    hdr.total_jump_markers = static_cast<std::uint32_t>(total_jumps);
    hdr.reserved = 0;
    std::memcpy(buffer.data(), &hdr, sizeof(hdr));

    std::uint32_t cur_bucket_idx = 0;
    std::uint32_t cur_jump_idx = 0;

    for (std::size_t i = 0; i < sig_count; ++i) {
        const EnvelopeSignalFrame& sf = frame.signals[i];
        EnvelopeBinarySignalEntry entry{};
        copy_fixed_cstr(entry.id, sizeof(entry.id), sf.descriptor.id);
        copy_fixed_cstr(entry.unit, sizeof(entry.unit), sf.descriptor.unit);
        entry.kind = encode_signal_kind(sf.descriptor.kind);
        entry.quantity = static_cast<std::uint8_t>(sf.descriptor.quantity);
        entry.bucket_offset = cur_bucket_idx;
        entry.bucket_count = static_cast<std::uint32_t>(sf.buckets.size());
        entry.jump_offset = cur_jump_idx;
        entry.jump_count = static_cast<std::uint32_t>(sf.jump_markers.size());
        entry.reserved = 0;

        std::memcpy(buffer.data() + sig_table_offset + i * sizeof(EnvelopeBinarySignalEntry),
                    &entry, sizeof(entry));

        if (!sf.buckets.empty()) {
            std::memcpy(buffer.data() + buckets_offset +
                            static_cast<std::size_t>(cur_bucket_idx) * sizeof(EnvelopeBucket),
                        sf.buckets.data(),
                        sf.buckets.size() * sizeof(EnvelopeBucket));
        }
        if (!sf.jump_markers.empty()) {
            std::memcpy(buffer.data() + jumps_offset +
                            static_cast<std::size_t>(cur_jump_idx) * sizeof(JumpMarker),
                        sf.jump_markers.data(),
                        sf.jump_markers.size() * sizeof(JumpMarker));
        }

        cur_bucket_idx += entry.bucket_count;
        cur_jump_idx += entry.jump_count;
    }

    return buffer;
}

bool deserialize_envelope_buffer(std::span<const std::uint8_t> bytes,
                                 EnvelopeFrame& out,
                                 std::vector<Diagnostic>& diagnostics) {
    out = EnvelopeFrame{};
    if (bytes.size() < sizeof(EnvelopeBinaryHeader)) {
        diagnostics.push_back({"envelope.truncated_header", "", "", 0,
                               "DDEAENV1 buffer smaller than 64-byte header"});
        return false;
    }

    EnvelopeBinaryHeader hdr{};
    std::memcpy(&hdr, bytes.data(), sizeof(hdr));
    if (std::memcmp(hdr.magic, kEnvelopeBinaryMagic, sizeof(kEnvelopeBinaryMagic)) != 0) {
        diagnostics.push_back({"envelope.invalid_magic", "", "", 0,
                               "DDEAENV1 magic mismatch"});
        return false;
    }
    if (hdr.version != kEnvelopeBinaryVersion) {
        diagnostics.push_back({"envelope.unsupported_version", "", "", 0,
                               "Unsupported DDEAENV1 version " + std::to_string(hdr.version)});
        return false;
    }

    const std::size_t sig_count = hdr.signal_count;
    const std::size_t total_buckets = hdr.total_buckets;
    const std::size_t total_jumps = hdr.total_jump_markers;

    const std::size_t sig_table_offset = sizeof(EnvelopeBinaryHeader);
    if (sig_count > (std::numeric_limits<std::size_t>::max() - sig_table_offset) / sizeof(EnvelopeBinarySignalEntry)) {
        diagnostics.push_back({"envelope.size_overflow", "", "", 0, "Signal table size overflow"});
        return false;
    }
    const std::size_t buckets_offset = sig_table_offset + sig_count * sizeof(EnvelopeBinarySignalEntry);

    if (total_buckets > (std::numeric_limits<std::size_t>::max() - buckets_offset) / sizeof(EnvelopeBucket)) {
        diagnostics.push_back({"envelope.size_overflow", "", "", 0, "Bucket array size overflow"});
        return false;
    }
    const std::size_t jumps_offset = buckets_offset + total_buckets * sizeof(EnvelopeBucket);

    if (total_jumps > (std::numeric_limits<std::size_t>::max() - jumps_offset) / sizeof(JumpMarker)) {
        diagnostics.push_back({"envelope.size_overflow", "", "", 0, "Jump marker array size overflow"});
        return false;
    }
    const std::size_t required_bytes = jumps_offset + total_jumps * sizeof(JumpMarker);

    if (bytes.size() < required_bytes) {
        diagnostics.push_back({"envelope.truncated_payload", "", "", 0,
                               "DDEAENV1 buffer truncated: expected " + std::to_string(required_bytes) +
                                   " bytes, got " + std::to_string(bytes.size())});
        return false;
    }

    out.view_start = hdr.view_start;
    out.view_end = hdr.view_end;
    out.verified_prefix_d = hdr.verified_prefix_d;
    out.last_commit_s = hdr.last_commit_s;
    out.is_complete = (hdr.flags & kEnvelopeFlagComplete) != 0;
    out.has_gap = (hdr.flags & kEnvelopeFlagHasGap) != 0;
    out.has_partial_tail = (hdr.flags & kEnvelopeFlagHasPartialTail) != 0;
    out.signals.resize(sig_count);

    for (std::size_t i = 0; i < sig_count; ++i) {
        EnvelopeBinarySignalEntry entry{};
        std::memcpy(&entry, bytes.data() + sig_table_offset + i * sizeof(EnvelopeBinarySignalEntry),
                    sizeof(entry));

        if (static_cast<std::uint64_t>(entry.bucket_offset) + entry.bucket_count > total_buckets ||
            static_cast<std::uint64_t>(entry.jump_offset) + entry.jump_count > total_jumps) {
            diagnostics.push_back({"envelope.invalid_slice", "", "", 0,
                                   "Signal entry slice exceeds DDEAENV1 payload bounds"});
            return false;
        }
        const std::string_view kind_sv = decode_signal_kind(entry.kind);
        if (kind_sv.empty() || entry.quantity > static_cast<std::uint8_t>(SignalQuantity::Other)) {
            diagnostics.push_back({"envelope.invalid_descriptor", "", "", 0,
                                   "Invalid signal kind or quantity in DDEAENV1 entry"});
            return false;
        }

        EnvelopeSignalFrame& sf = out.signals[i];
        sf.descriptor.id = trim_fixed_cstr(entry.id, sizeof(entry.id));
        sf.descriptor.name = sf.descriptor.id;
        sf.descriptor.unit = trim_fixed_cstr(entry.unit, sizeof(entry.unit));
        sf.descriptor.kind = std::string(kind_sv);
        sf.descriptor.quantity = static_cast<SignalQuantity>(entry.quantity);

        if (entry.bucket_count > 0) {
            sf.buckets.resize(entry.bucket_count);
            std::memcpy(sf.buckets.data(),
                        bytes.data() + buckets_offset +
                            static_cast<std::size_t>(entry.bucket_offset) * sizeof(EnvelopeBucket),
                        static_cast<std::size_t>(entry.bucket_count) * sizeof(EnvelopeBucket));
        }
        if (entry.jump_count > 0) {
            sf.jump_markers.resize(entry.jump_count);
            std::memcpy(sf.jump_markers.data(),
                        bytes.data() + jumps_offset +
                            static_cast<std::size_t>(entry.jump_offset) * sizeof(JumpMarker),
                        static_cast<std::size_t>(entry.jump_count) * sizeof(JumpMarker));
        }
    }

    return true;
}

} // namespace ddea::app
