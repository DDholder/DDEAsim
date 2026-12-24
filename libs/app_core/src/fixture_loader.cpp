#include <ddea/app/fixture_loader.hpp>

#include <ddea/platform/project.hpp>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <fstream>
#include <iterator>
#include <sstream>
#include <unordered_map>
#include <unordered_set>

namespace ddea::app {
namespace {

namespace fs = std::filesystem;

std::string escape_pointer(std::string_view token) {
    std::string out;
    out.reserve(token.size());
    for (char ch : token) {
        if (ch == '~') out += "~0";
        else if (ch == '/') out += "~1";
        else out += ch;
    }
    return out;
}

bool is_nonblank_string(const nlohmann::json& v) noexcept {
    if (!v.is_string()) return false;
    const auto& s = v.get_ref<const std::string&>();
    return s.find_first_not_of(" \t\r\n") != std::string::npos;
}

bool is_valid_version_format(std::string_view v) noexcept {
    const auto dot = v.find('.');
    if (dot == std::string_view::npos || dot == 0 || dot + 1 == v.size()) return false;
    if (v.find_first_not_of("0123456789") != dot) return false;
    if (v.find_first_not_of("0123456789", dot + 1) != std::string_view::npos) return false;
    return true;
}

struct ByteTracker {
    const char* base = nullptr;
    std::size_t size = 0;
    std::size_t last_non_ws_offset = 0;
    std::vector<std::size_t> line_starts;

    void init(std::string_view text) {
        base = text.data();
        size = text.size();
        last_non_ws_offset = 0;
        line_starts.clear();
        line_starts.push_back(0);
        for (std::size_t i = 0; i < size; ++i) {
            if (text[i] == '\n') {
                line_starts.push_back(i + 1);
            }
        }
    }

    std::size_t line_at(std::size_t offset) const noexcept {
        if (line_starts.empty()) return 1;
        const std::size_t clamped = std::min(offset, size);
        const auto it = std::upper_bound(line_starts.begin(), line_starts.end(), clamped);
        return static_cast<std::size_t>(it - line_starts.begin());
    }

    std::size_t current_line() const noexcept {
        return line_at(last_non_ws_offset);
    }
};

struct TrackingIterator {
    using iterator_category = std::input_iterator_tag;
    using value_type = char;
    using difference_type = std::ptrdiff_t;
    using pointer = const char*;
    using reference = char;

    const char* ptr = nullptr;
    ByteTracker* tracker = nullptr;

    char operator*() const noexcept {
        if (tracker && ptr) {
            const unsigned char ch = static_cast<unsigned char>(*ptr);
            if (ch != ' ' && ch != '\t' && ch != '\n' && ch != '\r') {
                tracker->last_non_ws_offset = static_cast<std::size_t>(ptr - tracker->base);
            }
        }
        return *ptr;
    }

    TrackingIterator& operator++() noexcept {
        ++ptr;
        return *this;
    }

    TrackingIterator operator++(int) noexcept {
        TrackingIterator tmp = *this;
        ++ptr;
        return tmp;
    }

    bool operator==(const TrackingIterator& other) const noexcept {
        return ptr == other.ptr;
    }

    bool operator!=(const TrackingIterator& other) const noexcept {
        return ptr != other.ptr;
    }
};

struct SaxDomLineParser : nlohmann::json::json_sax_t {
    struct Frame {
        nlohmann::json* node = nullptr;
        std::string pointer;
        bool is_object = false;
        std::unordered_set<std::string> keys;
        std::string pending_key;
        std::size_t next_index = 0;
    };

    const ByteTracker& tracker;
    nlohmann::json root;
    std::vector<Frame> stack;
    std::unordered_map<std::string, std::size_t> pointer_lines;
    std::vector<Diagnostic> errors;

    explicit SaxDomLineParser(const ByteTracker& t) : tracker(t) {}

    std::string current_value_pointer() const {
        if (stack.empty()) return "";
        const auto& top = stack.back();
        if (top.is_object) {
            return top.pointer + "/" + escape_pointer(top.pending_key);
        }
        return top.pointer + "/" + std::to_string(top.next_index);
    }

    nlohmann::json* attach_value(nlohmann::json val, std::string& out_ptr) {
        const std::size_t line = tracker.current_line();
        if (stack.empty()) {
            out_ptr = "";
            root = std::move(val);
            pointer_lines[out_ptr] = line;
            return &root;
        }
        auto& top = stack.back();
        if (top.is_object) {
            out_ptr = top.pointer + "/" + escape_pointer(top.pending_key);
            auto& slot = (*top.node)[top.pending_key];
            slot = std::move(val);
            pointer_lines[out_ptr] = line;
            return &slot;
        }
        const std::size_t idx = top.next_index++;
        out_ptr = top.pointer + "/" + std::to_string(idx);
        top.node->push_back(std::move(val));
        pointer_lines[out_ptr] = line;
        return &top.node->back();
    }

    bool null() override {
        std::string ptr;
        attach_value(nullptr, ptr);
        return true;
    }

    bool boolean(bool val) override {
        std::string ptr;
        attach_value(val, ptr);
        return true;
    }

    bool number_integer(number_integer_t val) override {
        std::string ptr;
        attach_value(val, ptr);
        return true;
    }

    bool number_unsigned(number_unsigned_t val) override {
        std::string ptr;
        attach_value(val, ptr);
        return true;
    }

    bool number_float(number_float_t val, const string_t& /*s*/) override {
        std::string ptr;
        attach_value(val, ptr);
        return true;
    }

    bool string(string_t& val) override {
        std::string ptr;
        attach_value(std::move(val), ptr);
        return true;
    }

    bool binary(binary_t& val) override {
        std::string ptr;
        attach_value(nlohmann::json(std::move(val)), ptr);
        return true;
    }

    bool start_object(std::size_t /*elements*/) override {
        if (stack.size() >= 128) {
            errors.push_back({"input.json", current_value_pointer(), "", tracker.current_line(),
                              "JSON nesting depth exceeds 128"});
            return false;
        }
        std::string ptr;
        nlohmann::json* node = attach_value(nlohmann::json::object(), ptr);
        stack.push_back(Frame{node, std::move(ptr), true, {}, {}, 0});
        return true;
    }

    bool key(string_t& val) override {
        auto& top = stack.back();
        const std::string key_ptr = top.pointer + "/" + escape_pointer(val);
        const std::size_t line = tracker.current_line();
        if (!top.keys.insert(val).second) {
            errors.push_back({"input.json", key_ptr, "", line,
                              "Duplicate JSON key '" + val + "'"});
            return false;
        }
        pointer_lines[key_ptr] = line;
        top.pending_key = std::move(val);
        return true;
    }

    bool end_object() override {
        stack.pop_back();
        return true;
    }

    bool start_array(std::size_t /*elements*/) override {
        if (stack.size() >= 128) {
            errors.push_back({"input.json", current_value_pointer(), "", tracker.current_line(),
                              "JSON nesting depth exceeds 128"});
            return false;
        }
        std::string ptr;
        nlohmann::json* node = attach_value(nlohmann::json::array(), ptr);
        stack.push_back(Frame{node, std::move(ptr), false, {}, {}, 0});
        return true;
    }

    bool end_array() override {
        stack.pop_back();
        return true;
    }

    bool parse_error(std::size_t position, const std::string& /*last_token*/,
                     const nlohmann::detail::exception& ex) override {
        const std::size_t byte_pos = position > 0 ? position - 1 : 0;
        errors.push_back({"input.json", current_value_pointer(), "", tracker.line_at(byte_pos),
                          ex.what()});
        return false;
    }
};

class LineResolver {
public:
    explicit LineResolver(const std::unordered_map<std::string, std::size_t>* map = nullptr)
        : map_(map) {}

    std::size_t resolve(std::string_view pointer) const noexcept {
        if (!map_ || map_->empty()) return 0;
        std::string probe(pointer);
        while (true) {
            if (const auto it = map_->find(probe); it != map_->end()) {
                return it->second;
            }
            if (probe.empty()) break;
            const auto slash = probe.rfind('/');
            if (slash == std::string::npos) break;
            probe.resize(slash);
        }
        if (const auto it = map_->find(""); it != map_->end()) {
            return it->second;
        }
        return 1;
    }

private:
    const std::unordered_map<std::string, std::size_t>* map_;
};

void add_diag(std::vector<Diagnostic>& diags, const LineResolver& lines,
              std::string code, std::string pointer, std::string signal_id, std::string message) {
    const std::size_t line = lines.resolve(pointer);
    diags.push_back(Diagnostic{
        std::move(code),
        std::move(pointer),
        std::move(signal_id),
        line,
        std::move(message),
    });
}

bool validate_signal_samples(const std::string& signal_id,
                             const std::string& samples_ptr,
                             const std::vector<WaveformSample>& samples,
                             const LineResolver& lines,
                             std::vector<Diagnostic>& diagnostics) {
    if (samples.empty()) {
        add_diag(diagnostics, lines, "samples.empty", samples_ptr, signal_id,
                 "Signal '" + signal_id + "' must contain at least one waveform sample");
        return false;
    }

    bool ok = true;
    const std::size_t n = samples.size();
    for (std::size_t j = 0; j < n; ++j) {
        const std::string s_ptr = samples_ptr + "/" + std::to_string(j);
        const auto& cur = samples[j];

        if (!std::isfinite(cur.time) || cur.time < 0.0) {
            add_diag(diagnostics, lines, "sample.time", s_ptr + "/time", signal_id,
                     "Sample time must be a finite non-negative number");
            ok = false;
        }
        if (!std::isfinite(cur.value)) {
            add_diag(diagnostics, lines, "sample.value", s_ptr + "/value", signal_id,
                     "Sample value must be a finite number");
            ok = false;
        }

        if (j > 0) {
            const auto& prev = samples[j - 1];
            if (std::isfinite(cur.time) && std::isfinite(prev.time)) {
                if (cur.time < prev.time) {
                    add_diag(diagnostics, lines, "sample.order", s_ptr + "/time", signal_id,
                             "Sample timestamps must be monotonically non-decreasing");
                    ok = false;
                } else if (cur.time == prev.time) {
                    if (cur.side == prev.side) {
                        add_diag(diagnostics, lines, "side.duplicate", s_ptr + "/side", signal_id,
                                 "Duplicate sample side '" + std::string(to_string(cur.side)) +
                                     "' at identical timestamp");
                        ok = false;
                    } else if (!(prev.side == SampleSide::Left && cur.side == SampleSide::Right)) {
                        add_diag(diagnostics, lines, "side.order", s_ptr + "/side", signal_id,
                                 "At identical timestamp, only 'left' followed by 'right' is valid (got '" +
                                     std::string(to_string(prev.side)) + "' followed by '" +
                                     std::string(to_string(cur.side)) + "')");
                        ok = false;
                    }
                }
            }
        }
    }

    // Verify every Left has an immediate Right at the same timestamp, and every Right has an immediate Left.
    for (std::size_t j = 0; j < n; ++j) {
        const std::string side_ptr = samples_ptr + "/" + std::to_string(j) + "/side";
        if (samples[j].side == SampleSide::Left) {
            const bool paired = (j + 1 < n) && (samples[j + 1].time == samples[j].time) &&
                                (samples[j + 1].side == SampleSide::Right);
            if (!paired) {
                add_diag(diagnostics, lines, "side.unpaired", side_ptr, signal_id,
                         "Left-limit sample (t-) must be immediately paired with a right-limit sample (t+) at the same timestamp");
                ok = false;
            }
        } else if (samples[j].side == SampleSide::Right) {
            const bool paired = (j > 0) && (samples[j - 1].time == samples[j].time) &&
                                (samples[j - 1].side == SampleSide::Left);
            if (!paired) {
                add_diag(diagnostics, lines, "side.unpaired", side_ptr, signal_id,
                         "Right-limit sample (t+) must be immediately preceded by a left-limit sample (t-) at the same timestamp");
                ok = false;
            }
        }
    }

    return ok;
}

} // namespace

bool parse_waveform_fixture(std::string_view json_text,
                            WaveformDataset& out,
                            std::vector<Diagnostic>& diagnostics,
                            std::string_view /*source_label*/) {
    out = WaveformDataset{};

    ByteTracker tracker;
    tracker.init(json_text);
    SaxDomLineParser sax(tracker);

    try {
        TrackingIterator begin{json_text.data(), &tracker};
        TrackingIterator end{json_text.data() + json_text.size(), &tracker};
        const bool parsed = nlohmann::json::sax_parse(begin, end, &sax, nlohmann::json::input_format_t::json, true);
        if (!sax.errors.empty()) {
            diagnostics.insert(diagnostics.end(), sax.errors.begin(), sax.errors.end());
            return false;
        }
        if (!parsed) {
            diagnostics.push_back({"input.json", "", "", tracker.current_line(), "Failed to parse JSON input"});
            return false;
        }
    } catch (const std::exception& e) {
        diagnostics.push_back({"input.json", "", "", tracker.current_line(), e.what()});
        return false;
    }

    const LineResolver lines(&sax.pointer_lines);
    const auto& doc = sax.root;
    if (!doc.is_object()) {
        add_diag(diagnostics, lines, "field.object", "", "", "Expected top-level JSON object");
        return false;
    }

    const std::size_t before_count = diagnostics.size();

    // schemaVersion
    if (!doc.contains("schemaVersion")) {
        add_diag(diagnostics, lines, "field.required", "/schemaVersion", "",
                 "Missing required field 'schemaVersion' (expected \"1.0\")");
    } else if (!is_nonblank_string(doc.at("schemaVersion"))) {
        add_diag(diagnostics, lines, "field.required", "/schemaVersion", "",
                 "Expected non-empty string for 'schemaVersion'");
    } else {
        const auto& sv = doc.at("schemaVersion").get_ref<const std::string&>();
        if (!is_valid_version_format(sv)) {
            add_diag(diagnostics, lines, "version.invalid", "/schemaVersion", "",
                     "Expected major.minor schemaVersion (got '" + sv + "')");
        } else if (sv != "1.0") {
            add_diag(diagnostics, lines, "version.unsupported", "/schemaVersion", "",
                     "Unsupported schemaVersion '" + sv + "' (expected \"1.0\")");
        } else {
            out.schema_version = sv;
        }
    }

    // fixtureId
    if (!doc.contains("fixtureId")) {
        add_diag(diagnostics, lines, "field.required", "/fixtureId", "",
                 "Missing required field 'fixtureId'");
    } else if (!is_nonblank_string(doc.at("fixtureId"))) {
        add_diag(diagnostics, lines, "field.required", "/fixtureId", "",
                 "Expected non-empty string for 'fixtureId'");
    } else {
        out.fixture_id = doc.at("fixtureId").get<std::string>();
    }

    // timescale
    bool timescale_ok = false;
    if (!doc.contains("timescale")) {
        add_diag(diagnostics, lines, "field.required", "/timescale", "",
                 "Missing required field 'timescale'");
    } else if (!doc.at("timescale").is_object()) {
        add_diag(diagnostics, lines, "field.object", "/timescale", "",
                 "Expected JSON object for 'timescale'");
    } else {
        const auto& ts = doc.at("timescale");
        timescale_ok = true;
        if (!ts.contains("timeUnit")) {
            add_diag(diagnostics, lines, "field.required", "/timescale/timeUnit", "",
                     "Missing required field 'timescale.timeUnit' (expected \"s\")");
            timescale_ok = false;
        } else if (!is_nonblank_string(ts.at("timeUnit"))) {
            add_diag(diagnostics, lines, "field.required", "/timescale/timeUnit", "",
                     "Expected non-empty string for 'timescale.timeUnit'");
            timescale_ok = false;
        } else {
            const auto& tu = ts.at("timeUnit").get_ref<const std::string&>();
            if (tu != "s") {
                add_diag(diagnostics, lines, "unit.invalid", "/timescale/timeUnit", "",
                         "Unsupported timescale timeUnit '" + tu + "' (expected \"s\")");
                timescale_ok = false;
            } else {
                out.timescale.time_unit = tu;
            }
        }

        if (!ts.contains("tickSeconds")) {
            add_diag(diagnostics, lines, "field.required", "/timescale/tickSeconds", "",
                     "Missing required field 'timescale.tickSeconds'");
            timescale_ok = false;
        } else if (!ts.at("tickSeconds").is_number()) {
            add_diag(diagnostics, lines, "timescale.tick_seconds", "/timescale/tickSeconds", "",
                     "Expected positive finite number for 'timescale.tickSeconds'");
            timescale_ok = false;
        } else {
            const double tick_s = ts.at("tickSeconds").get<double>();
            if (!std::isfinite(tick_s) || tick_s <= 0.0) {
                add_diag(diagnostics, lines, "timescale.tick_seconds", "/timescale/tickSeconds", "",
                         "Expected positive finite number for 'timescale.tickSeconds'");
                timescale_ok = false;
            } else {
                out.timescale.tick_seconds = tick_s;
            }
        }

        if (ts.contains("epochSeconds")) {
            if (!ts.at("epochSeconds").is_number()) {
                add_diag(diagnostics, lines, "timescale.epoch_seconds", "/timescale/epochSeconds", "",
                         "Expected finite number for 'timescale.epochSeconds'");
                timescale_ok = false;
            } else {
                const double ep = ts.at("epochSeconds").get<double>();
                if (!std::isfinite(ep)) {
                    add_diag(diagnostics, lines, "timescale.epoch_seconds", "/timescale/epochSeconds", "",
                             "Expected finite number for 'timescale.epochSeconds'");
                    timescale_ok = false;
                } else {
                    out.timescale.epoch_seconds = ep;
                }
            }
        }
    }

    // signals
    if (!doc.contains("signals")) {
        add_diag(diagnostics, lines, "field.required", "/signals", "",
                 "Missing required array 'signals'");
    } else if (!doc.at("signals").is_array()) {
        add_diag(diagnostics, lines, "field.array", "/signals", "",
                 "Expected JSON array for 'signals'");
    } else {
        const auto& signals = doc.at("signals");
        std::unordered_set<std::string> seen_ids;
        for (std::size_t i = 0; i < signals.size(); ++i) {
            const std::string sig_ptr = "/signals/" + std::to_string(i);
            const auto& sig = signals[i];
            if (!sig.is_object()) {
                add_diag(diagnostics, lines, "field.object", sig_ptr, "",
                         "Expected JSON object for signal entry");
                continue;
            }

            SignalSeries series;
            std::string sig_id;
            if (!sig.contains("id")) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/id", "",
                         "Missing required field 'id' on signal");
            } else if (!is_nonblank_string(sig.at("id"))) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/id", "",
                         "Expected non-empty string for signal 'id'");
            } else {
                sig_id = sig.at("id").get<std::string>();
                series.descriptor.id = sig_id;
                if (!seen_ids.insert(sig_id).second) {
                    add_diag(diagnostics, lines, "signal.duplicate", sig_ptr + "/id", sig_id,
                             "Duplicate signal id '" + sig_id + "'");
                }
            }

            if (!sig.contains("name")) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/name", sig_id,
                         "Missing required field 'name' on signal");
            } else if (!is_nonblank_string(sig.at("name"))) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/name", sig_id,
                         "Expected non-empty string for signal 'name'");
            } else {
                series.descriptor.name = sig.at("name").get<std::string>();
            }

            bool quantity_valid = false;
            if (!sig.contains("quantity")) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/quantity", sig_id,
                         "Missing required field 'quantity' on signal");
            } else if (!is_nonblank_string(sig.at("quantity"))) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/quantity", sig_id,
                         "Expected non-empty string for signal 'quantity'");
            } else {
                const auto& q_str = sig.at("quantity").get_ref<const std::string&>();
                if (!parse_signal_quantity(q_str, series.descriptor.quantity)) {
                    add_diag(diagnostics, lines, "quantity.invalid", sig_ptr + "/quantity", sig_id,
                             "Unsupported signal quantity '" + q_str + "'");
                } else {
                    quantity_valid = true;
                }
            }

            if (!sig.contains("unit")) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/unit", sig_id,
                         "Missing required field 'unit' on signal");
            } else if (!is_nonblank_string(sig.at("unit"))) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/unit", sig_id,
                         "Expected non-empty string for signal 'unit'");
            } else {
                const auto& raw_unit = sig.at("unit").get_ref<const std::string&>();
                const std::string canonical = normalize_si_unit(raw_unit);
                // Check SI whitelist BEFORE quantity-unit compatibility.
                if (!is_canonical_si_unit(canonical)) {
                    add_diag(diagnostics, lines, "unit.invalid", sig_ptr + "/unit", sig_id,
                             "Unsupported non-SI or prefixed unit '" + raw_unit +
                                 "'; expected canonical SI unit (e.g. V, A, s, W, J, Hz, ohm, 1)");
                } else {
                    series.descriptor.unit = canonical;
                    if (quantity_valid && !is_quantity_unit_compatible(series.descriptor.quantity, canonical)) {
                        add_diag(diagnostics, lines, "unit.mismatch", sig_ptr + "/unit", sig_id,
                                 "Unit '" + canonical + "' is incompatible with signal quantity '" +
                                     std::string(to_string(series.descriptor.quantity)) + "'");
                    }
                }
            }

            if (sig.contains("kind")) {
                if (!is_nonblank_string(sig.at("kind"))) {
                    add_diag(diagnostics, lines, "kind.invalid", sig_ptr + "/kind", sig_id,
                             "Expected 'analog', 'discrete', or 'register' for signal 'kind'");
                } else {
                    const auto& k = sig.at("kind").get_ref<const std::string&>();
                    if (!is_valid_signal_kind(k)) {
                        add_diag(diagnostics, lines, "kind.invalid", sig_ptr + "/kind", sig_id,
                                 "Unsupported signal kind '" + k + "' (expected analog, discrete, or register)");
                    } else {
                        series.descriptor.kind = k;
                    }
                }
            }

            if (!sig.contains("samples")) {
                add_diag(diagnostics, lines, "field.required", sig_ptr + "/samples", sig_id,
                         "Missing required array 'samples' on signal");
            } else if (!sig.at("samples").is_array()) {
                add_diag(diagnostics, lines, "field.array", sig_ptr + "/samples", sig_id,
                         "Expected JSON array for signal 'samples'");
            } else {
                const auto& samples = sig.at("samples");
                const std::string samples_ptr = sig_ptr + "/samples";
                bool all_fields_present = true;
                series.samples.reserve(samples.size());
                for (std::size_t j = 0; j < samples.size(); ++j) {
                    const std::string s_ptr = samples_ptr + "/" + std::to_string(j);
                    const auto& s_obj = samples[j];
                    if (!s_obj.is_object()) {
                        add_diag(diagnostics, lines, "field.object", s_ptr, sig_id,
                                 "Expected JSON object for waveform sample");
                        all_fields_present = false;
                        continue;
                    }
                    WaveformSample sample;
                    bool sample_ok = true;

                    if (!s_obj.contains("time")) {
                        add_diag(diagnostics, lines, "field.required", s_ptr + "/time", sig_id,
                                 "Missing required field 'time' on sample");
                        sample_ok = false;
                    } else if (!s_obj.at("time").is_number()) {
                        add_diag(diagnostics, lines, "sample.time", s_ptr + "/time", sig_id,
                                 "Expected finite non-negative number for sample 'time'");
                        sample_ok = false;
                    } else {
                        sample.time = s_obj.at("time").get<double>();
                    }

                    if (!s_obj.contains("side")) {
                        add_diag(diagnostics, lines, "field.required", s_ptr + "/side", sig_id,
                                 "Missing required field 'side' on sample");
                        sample_ok = false;
                    } else if (!s_obj.at("side").is_string()) {
                        add_diag(diagnostics, lines, "side.invalid", s_ptr + "/side", sig_id,
                                 "Expected string 'continuous', 'left', or 'right' for sample 'side'");
                        sample_ok = false;
                    } else {
                        const auto& side_str = s_obj.at("side").get_ref<const std::string&>();
                        if (!parse_sample_side(side_str, sample.side)) {
                            add_diag(diagnostics, lines, "side.invalid", s_ptr + "/side", sig_id,
                                     "Invalid sample side '" + side_str + "' (expected continuous, left, or right)");
                            sample_ok = false;
                        }
                    }

                    if (!s_obj.contains("value")) {
                        add_diag(diagnostics, lines, "field.required", s_ptr + "/value", sig_id,
                                 "Missing required field 'value' on sample");
                        sample_ok = false;
                    } else if (!s_obj.at("value").is_number()) {
                        add_diag(diagnostics, lines, "sample.value", s_ptr + "/value", sig_id,
                                 "Expected finite number for sample 'value'");
                        sample_ok = false;
                    } else {
                        sample.value = s_obj.at("value").get<double>();
                    }

                    if (sample_ok) {
                        series.samples.push_back(sample);
                    } else {
                        all_fields_present = false;
                    }
                }
                if (all_fields_present) {
                    validate_signal_samples(sig_id, samples_ptr, series.samples, lines, diagnostics);
                }
            }
            out.signals.push_back(std::move(series));
        }
    }

    // events
    if (!doc.contains("events")) {
        add_diag(diagnostics, lines, "field.required", "/events", "",
                 "Missing required array 'events'");
    } else if (!doc.at("events").is_array()) {
        add_diag(diagnostics, lines, "field.array", "/events", "",
                 "Expected JSON array for 'events'");
    } else {
        const auto& events = doc.at("events");
        out.events.reserve(events.size());
        for (std::size_t i = 0; i < events.size(); ++i) {
            const std::string ev_ptr = "/events/" + std::to_string(i);
            const auto& ev = events[i];
            if (!ev.is_object()) {
                add_diag(diagnostics, lines, "field.object", ev_ptr, "",
                         "Expected JSON object for event record");
                continue;
            }

            DiscreteEventRecord rec;
            const bool has_time = ev.contains("time");
            const bool has_tick = ev.contains("tick");
            if (!has_time && !has_tick) {
                add_diag(diagnostics, lines, "field.required", ev_ptr + "/time", "",
                         "Event requires at least one of 'time' or 'tick'");
            } else {
                bool time_valid = false;
                bool tick_valid = false;
                double time_s = 0.0;
                std::uint64_t tick = 0;

                if (has_time) {
                    if (!ev.at("time").is_number()) {
                        add_diag(diagnostics, lines, "field.invalid", ev_ptr + "/time", "",
                                 "Expected non-negative finite number for event 'time'");
                    } else {
                        time_s = ev.at("time").get<double>();
                        if (!std::isfinite(time_s) || time_s < 0.0) {
                            add_diag(diagnostics, lines, "field.invalid", ev_ptr + "/time", "",
                                     "Expected non-negative finite number for event 'time'");
                        } else {
                            time_valid = true;
                        }
                    }
                }
                if (has_tick) {
                    const auto& tv = ev.at("tick");
                    if (tv.is_number_unsigned()) {
                        tick = tv.get<std::uint64_t>();
                        tick_valid = true;
                    } else if (tv.is_number_integer() && tv.get<std::int64_t>() >= 0) {
                        tick = static_cast<std::uint64_t>(tv.get<std::int64_t>());
                        tick_valid = true;
                    } else {
                        add_diag(diagnostics, lines, "field.invalid", ev_ptr + "/tick", "",
                                 "Expected non-negative integer for event 'tick'");
                    }
                }

                if (has_time && has_tick && time_valid && tick_valid && timescale_ok) {
                    const double expected_t = static_cast<double>(tick) * out.timescale.tick_seconds;
                    const double tol = 1e-12 * std::max(1.0, std::abs(time_s));
                    if (std::abs(time_s - expected_t) > tol) {
                        add_diag(diagnostics, lines, "event.timescale_mismatch", ev_ptr + "/time", "",
                                 "Event time does not match tick * tickSeconds");
                    }
                    rec.key.time_s = time_s;
                    rec.key.tick = tick;
                } else if (has_tick && tick_valid) {
                    rec.key.tick = tick;
                    rec.key.time_s = timescale_ok ? static_cast<double>(tick) * out.timescale.tick_seconds : 0.0;
                } else if (has_time && time_valid) {
                    rec.key.time_s = time_s;
                    rec.key.tick = timescale_ok
                                       ? static_cast<std::uint64_t>(std::llround(time_s / out.timescale.tick_seconds))
                                       : 0;
                }
            }

            const auto read_u32 = [&](const char* key, std::uint32_t& dst) {
                if (!ev.contains(key)) {
                    add_diag(diagnostics, lines, "field.required", ev_ptr + "/" + key, "",
                             std::string("Missing required field '") + key + "' on event");
                    return;
                }
                const auto& v = ev.at(key);
                if (v.is_number_unsigned() && v.get<std::uint64_t>() <= UINT32_MAX) {
                    dst = static_cast<std::uint32_t>(v.get<std::uint64_t>());
                } else if (v.is_number_integer() && v.get<std::int64_t>() >= 0 &&
                           v.get<std::int64_t>() <= UINT32_MAX) {
                    dst = static_cast<std::uint32_t>(v.get<std::int64_t>());
                } else {
                    add_diag(diagnostics, lines, "field.invalid", ev_ptr + "/" + key, "",
                             std::string("Expected non-negative 32-bit integer for event '") + key + "'");
                }
            };

            read_u32("microstep", rec.key.microstep);
            read_u32("priority", rec.key.priority);

            if (!ev.contains("stableId")) {
                add_diag(diagnostics, lines, "field.required", ev_ptr + "/stableId", "",
                         "Missing required field 'stableId' on event");
            } else if (!is_nonblank_string(ev.at("stableId"))) {
                add_diag(diagnostics, lines, "field.required", ev_ptr + "/stableId", "",
                         "Expected non-empty string for event 'stableId'");
            } else {
                rec.key.stable_id = ev.at("stableId").get<std::string>();
            }

            if (!ev.contains("sequence")) {
                add_diag(diagnostics, lines, "field.required", ev_ptr + "/sequence", "",
                         "Missing required field 'sequence' on event");
            } else {
                const auto& v = ev.at("sequence");
                if (v.is_number_unsigned()) {
                    rec.key.sequence = v.get<std::uint64_t>();
                } else if (v.is_number_integer() && v.get<std::int64_t>() >= 0) {
                    rec.key.sequence = static_cast<std::uint64_t>(v.get<std::int64_t>());
                } else {
                    add_diag(diagnostics, lines, "field.invalid", ev_ptr + "/sequence", "",
                             "Expected non-negative integer for event 'sequence'");
                }
            }

            if (ev.contains("source")) {
                if (!is_nonblank_string(ev.at("source"))) {
                    add_diag(diagnostics, lines, "field.invalid", ev_ptr + "/source", "",
                             "Expected non-empty string for event 'source'");
                } else {
                    rec.source = ev.at("source").get<std::string>();
                }
            }

            if (ev.contains("registers")) {
                if (!ev.at("registers").is_object()) {
                    add_diag(diagnostics, lines, "field.object", ev_ptr + "/registers", "",
                             "Expected JSON object for event 'registers'");
                } else {
                    for (const auto& [k, val] : ev.at("registers").items()) {
                        rec.registers.emplace(k, val);
                    }
                }
            }

            if (ev.contains("stateChanges")) {
                if (!ev.at("stateChanges").is_object()) {
                    add_diag(diagnostics, lines, "field.object", ev_ptr + "/stateChanges", "",
                             "Expected JSON object for event 'stateChanges'");
                } else {
                    for (const auto& [k, val] : ev.at("stateChanges").items()) {
                        rec.state_changes.emplace(k, val);
                    }
                }
            }

            out.events.push_back(std::move(rec));
        }
    }

    // analyticalReference (optional)
    if (doc.contains("analyticalReference")) {
        const auto& ar = doc.at("analyticalReference");
        if (!ar.is_object()) {
            add_diag(diagnostics, lines, "field.object", "/analyticalReference", "",
                     "Expected JSON object for 'analyticalReference'");
        } else {
            AnalyticalReference ref;
            if (!ar.contains("curveType") || !is_nonblank_string(ar.at("curveType"))) {
                add_diag(diagnostics, lines, "field.required", "/analyticalReference/curveType", "",
                         "Missing or invalid 'analyticalReference.curveType'");
            } else {
                ref.curve_type = ar.at("curveType").get<std::string>();
            }

            if (!ar.contains("windowStart") || !ar.at("windowStart").is_number() ||
                !std::isfinite(ar.at("windowStart").get<double>())) {
                add_diag(diagnostics, lines, "field.required", "/analyticalReference/windowStart", "",
                         "Expected finite number for 'analyticalReference.windowStart'");
            } else {
                ref.window_start = ar.at("windowStart").get<double>();
            }

            if (!ar.contains("windowEnd") || !ar.at("windowEnd").is_number() ||
                !std::isfinite(ar.at("windowEnd").get<double>())) {
                add_diag(diagnostics, lines, "field.required", "/analyticalReference/windowEnd", "",
                         "Expected finite number for 'analyticalReference.windowEnd'");
            } else {
                ref.window_end = ar.at("windowEnd").get<double>();
                if (ref.window_end <= ref.window_start) {
                    add_diag(diagnostics, lines, "window.invalid", "/analyticalReference/windowEnd", "",
                             "analyticalReference.windowEnd must be greater than windowStart");
                }
            }

            const auto read_num_map = [&](const char* field_name, std::map<std::string, double>& dst) {
                if (!ar.contains(field_name)) return;
                const auto& m = ar.at(field_name);
                const std::string ptr = std::string("/analyticalReference/") + field_name;
                if (!m.is_object()) {
                    add_diag(diagnostics, lines, "field.object", ptr, "",
                             std::string("Expected JSON object for 'analyticalReference.") + field_name + "'");
                    return;
                }
                for (const auto& [k, v] : m.items()) {
                    if (!v.is_number() || !std::isfinite(v.get<double>())) {
                        add_diag(diagnostics, lines, "field.invalid", ptr + "/" + escape_pointer(k), "",
                                 "Expected finite number");
                    } else {
                        dst.emplace(k, v.get<double>());
                    }
                }
            };
            read_num_map("expectedMean", ref.expected_mean);
            read_num_map("expectedRms", ref.expected_rms);
            read_num_map("params", ref.params);

            out.analytical_reference = std::move(ref);
        }
    }

    return diagnostics.size() == before_count;
}

bool load_waveform_fixture(const fs::path& path,
                           WaveformDataset& out,
                           std::vector<Diagnostic>& diagnostics) {
    std::error_code ec;
    if (!fs::is_regular_file(path, ec)) {
        diagnostics.push_back({"input.file", "", "", 0,
                               "Expected a readable regular file: " + path.string()});
        return false;
    }
    std::ifstream input(path, std::ios::binary);
    if (!input) {
        diagnostics.push_back({"input.open", "", "", 0,
                               "Cannot open fixture file: " + path.string()});
        return false;
    }
    std::ostringstream buffer;
    buffer << input.rdbuf();
    if (input.bad()) {
        diagnostics.push_back({"input.read", "", "", 0,
                               "Failed reading fixture file: " + path.string()});
        return false;
    }
    return parse_waveform_fixture(buffer.str(), out, diagnostics, path.string());
}

bool validate_waveform_dataset(const WaveformDataset& dataset,
                               std::vector<Diagnostic>& diagnostics) {
    const std::size_t before = diagnostics.size();
    const LineResolver no_lines;

    if (dataset.schema_version != "1.0") {
        add_diag(diagnostics, no_lines, "version.unsupported", "/schemaVersion", "",
                 "Unsupported schemaVersion '" + dataset.schema_version + "'");
    }
    if (dataset.fixture_id.empty()) {
        add_diag(diagnostics, no_lines, "field.required", "/fixtureId", "",
                 "fixtureId must be non-empty");
    }
    if (dataset.timescale.time_unit != "s") {
        add_diag(diagnostics, no_lines, "unit.invalid", "/timescale/timeUnit", "",
                 "timescale.timeUnit must be \"s\"");
    }
    if (!std::isfinite(dataset.timescale.tick_seconds) || dataset.timescale.tick_seconds <= 0.0) {
        add_diag(diagnostics, no_lines, "timescale.tick_seconds", "/timescale/tickSeconds", "",
                 "timescale.tickSeconds must be finite and > 0");
    }
    if (!std::isfinite(dataset.timescale.epoch_seconds)) {
        add_diag(diagnostics, no_lines, "timescale.epoch_seconds", "/timescale/epochSeconds", "",
                 "timescale.epochSeconds must be finite");
    }

    std::unordered_set<std::string> seen_ids;
    for (std::size_t i = 0; i < dataset.signals.size(); ++i) {
        const auto& s = dataset.signals[i];
        const std::string sig_ptr = "/signals/" + std::to_string(i);
        const std::string& sig_id = s.descriptor.id;
        if (sig_id.empty()) {
            add_diag(diagnostics, no_lines, "field.required", sig_ptr + "/id", "",
                     "Signal id must be non-empty");
        } else if (!seen_ids.insert(sig_id).second) {
            add_diag(diagnostics, no_lines, "signal.duplicate", sig_ptr + "/id", sig_id,
                     "Duplicate signal id '" + sig_id + "'");
        }
        if (s.descriptor.name.empty()) {
            add_diag(diagnostics, no_lines, "field.required", sig_ptr + "/name", sig_id,
                     "Signal name must be non-empty");
        }
        const std::string canonical = normalize_si_unit(s.descriptor.unit);
        if (!is_canonical_si_unit(canonical)) {
            add_diag(diagnostics, no_lines, "unit.invalid", sig_ptr + "/unit", sig_id,
                     "Unsupported non-SI unit '" + s.descriptor.unit + "'");
        } else if (!is_quantity_unit_compatible(s.descriptor.quantity, canonical)) {
            add_diag(diagnostics, no_lines, "unit.mismatch", sig_ptr + "/unit", sig_id,
                     "Unit '" + canonical + "' is incompatible with quantity '" +
                         std::string(to_string(s.descriptor.quantity)) + "'");
        }
        if (!is_valid_signal_kind(s.descriptor.kind)) {
            add_diag(diagnostics, no_lines, "kind.invalid", sig_ptr + "/kind", sig_id,
                     "Unsupported signal kind '" + s.descriptor.kind + "'");
        }
        validate_signal_samples(sig_id, sig_ptr + "/samples", s.samples, no_lines, diagnostics);
    }

    return diagnostics.size() == before;
}

bool load_project_summary(const fs::path& path,
                          ProjectSummary& out,
                          std::vector<Diagnostic>& diagnostics) {
    out = ProjectSummary{};
    ddea::platform::Diagnostics p_diags;
    const auto project = ddea::platform::read_project(path, p_diags);
    if (p_diags.empty()) {
        ddea::platform::validate_project(project, p_diags);
    }
    if (!p_diags.empty()) {
        for (const auto& d : p_diags) {
            diagnostics.push_back(Diagnostic{d.code, d.pointer, "", 0, d.message});
        }
        return false;
    }

    const auto& doc = project.document;
    out.source_path = path;
    out.project_id = doc.value("projectId", "");
    out.kind = doc.value("kind", "");
    out.schema_version = doc.value("schemaVersion", "");
    out.interface_version = doc.value("interfaceVersion", "");

    if (doc.contains("clocks") && doc.at("clocks").is_array()) {
        for (const auto& c : doc.at("clocks")) {
            out.clocks.push_back(ProjectClockSummary{
                c.value("clockId", ""),
                c.value("period", 0.0),
            });
        }
    }
    if (doc.contains("ports") && doc.at("ports").is_array()) {
        for (const auto& p : doc.at("ports")) {
            out.ports.push_back(ProjectPortSummary{
                p.value("portId", ""),
                p.value("name", ""),
                p.value("direction", ""),
                p.value("kind", ""),
                p.value("dtype", ""),
                p.value("width", std::uint64_t{0}),
                normalize_si_unit(p.value("unit", "")),
                p.value("clockId", ""),
            });
        }
    }
    if (doc.contains("experiment")) {
        out.experiment = doc.at("experiment");
    } else {
        out.experiment = nlohmann::json::object();
    }

    return true;
}

nlohmann::json to_json(const Diagnostic& diag) {
    nlohmann::json obj{
        {"code", diag.code},
        {"pointer", diag.pointer},
        {"message", diag.message},
    };
    if (!diag.signal_id.empty()) {
        obj["signalId"] = diag.signal_id;
    }
    if (diag.line > 0) {
        obj["line"] = diag.line;
    }
    return obj;
}

nlohmann::json to_json(const ProjectSummary& summary) {
    nlohmann::json clocks = nlohmann::json::array();
    for (const auto& c : summary.clocks) {
        clocks.push_back({{"clockId", c.clock_id}, {"period", c.period}});
    }
    nlohmann::json ports = nlohmann::json::array();
    for (const auto& p : summary.ports) {
        ports.push_back({
            {"portId", p.port_id},
            {"name", p.name},
            {"direction", p.direction},
            {"kind", p.kind},
            {"dtype", p.dtype},
            {"width", p.width},
            {"unit", p.unit},
            {"clockId", p.clock_id},
        });
    }
    const auto u8 = summary.source_path.generic_u8string();
    return {
        {"projectId", summary.project_id},
        {"kind", summary.kind},
        {"schemaVersion", summary.schema_version},
        {"interfaceVersion", summary.interface_version},
        {"sourcePath", std::string(u8.begin(), u8.end())},
        {"clocks", std::move(clocks)},
        {"ports", std::move(ports)},
        {"experiment", summary.experiment},
    };
}

} // namespace ddea::app
