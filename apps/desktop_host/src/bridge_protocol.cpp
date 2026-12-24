#include "bridge_protocol.hpp"

#include <algorithm>
#include <cctype>
#include <cmath>
#include <system_error>

namespace ddea::host {
namespace {

namespace fs = std::filesystem;

std::string to_lower_ascii(std::string_view s) {
    std::string out(s);
    for (char& ch : out) {
        ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
    }
    return out;
}

ddea::app::SampleSide decode_sample_side_u8(std::uint8_t side) noexcept {
    switch (side) {
    case 1: return ddea::app::SampleSide::Left;
    case 2: return ddea::app::SampleSide::Right;
    default: return ddea::app::SampleSide::Continuous;
    }
}

nlohmann::json diagnostics_to_json(const std::vector<ddea::app::Diagnostic>& diags) {
    nlohmann::json arr = nlohmann::json::array();
    for (const auto& d : diags) {
        arr.push_back(ddea::app::to_json(d));
    }
    return arr;
}

nlohmann::json run_diagnostics_to_json(const std::vector<ddea::app::RunDiagnosticEntry>& diags) {
    nlohmann::json arr = nlohmann::json::array();
    for (const auto& d : diags) {
        arr.push_back(ddea::app::to_json(d));
    }
    return arr;
}

nlohmann::json dataset_to_loaded_payload(const ddea::app::WaveformDataset& dataset,
                                         const fs::path& source_path) {
    nlohmann::json signals_json = nlohmann::json::array();
    for (const auto& sig : dataset.signals) {
        nlohmann::json samples_json = nlohmann::json::array();
        for (const auto& pt : sig.samples) {
            samples_json.push_back(ddea::app::to_json(pt));
        }
        signals_json.push_back({
            {"descriptor", ddea::app::to_json(sig.descriptor)},
            {"samples", std::move(samples_json)},
        });
    }

    nlohmann::json events_json = nlohmann::json::array();
    for (const auto& ev : dataset.events) {
        events_json.push_back(ddea::app::to_json(ev));
    }

    nlohmann::json payload{
        {"fixtureId", dataset.fixture_id},
        {"sourcePath", path_to_utf8(source_path)},
        {"timescale", ddea::app::to_json(dataset.timescale)},
        {"signals", std::move(signals_json)},
        {"events", std::move(events_json)},
    };

    if (dataset.analytical_reference.has_value()) {
        payload["analyticalReference"] = ddea::app::to_json(*dataset.analytical_reference);
    }

    if (const auto win = ddea::app::default_statistical_window(dataset); win.has_value()) {
        std::map<std::string, ddea::app::SignalMetrics> metrics;
        std::vector<ddea::app::Diagnostic> ignored;
        if (ddea::app::compute_dataset_metrics(dataset, *win, metrics, ignored)) {
            nlohmann::json metrics_obj = nlohmann::json::object();
            for (const auto& [id, m] : metrics) {
                metrics_obj[id] = ddea::app::to_json(m);
            }
            payload["onlineMetrics"] = std::move(metrics_obj);
        }
    }

    return payload;
}

std::optional<std::string_view> builtin_relative_filename(std::string_view fixture_id) {
    if (fixture_id == "b0_buck") return "b0_buck_reference.json";
    if (fixture_id == "v01_rc") return "v01_rc_analytical.json";
    if (fixture_id == "v01_rl") return "v01_rl_analytical.json";
    return std::nullopt;
}

} // namespace

std::string path_to_utf8(const fs::path& p) {
    const auto u8 = p.generic_u8string();
    return {reinterpret_cast<const char*>(u8.data()), u8.size()};
}

fs::path path_from_utf8(std::string_view utf8) {
    const auto* ptr = reinterpret_cast<const char8_t*>(utf8.data());
    return fs::path(std::u8string_view(ptr, utf8.size()));
}

void BridgeTransport::set_json_sender(JsonSenderFn sender) {
    json_sender_ = std::move(sender);
}

void BridgeTransport::set_shared_buffer_sender(SharedBufferSenderFn sender) {
    shared_buffer_sender_ = std::move(sender);
}

bool BridgeTransport::post_message(std::string_view type, const nlohmann::json& payload) {
    if (!json_sender_) {
        return false;
    }
    nlohmann::json envelope{
        {"protocolVersion", kProtocolVersion},
        {"id", "host-" + std::to_string(next_seq_++)},
        {"type", std::string(type)},
        {"payload", payload},
    };
    const std::string serialized =
        envelope.dump(-1, ' ', false, nlohmann::json::error_handler_t::replace);
    return json_sender_(serialized);
}

bool BridgeTransport::postSharedBuffer(std::string_view name,
                                       std::span<const std::uint8_t> data,
                                       const nlohmann::json& metadata) {
    if (!shared_buffer_sender_) {
        return false;
    }
    return shared_buffer_sender_(name, data, metadata);
}

bool BridgeTransport::postSharedBuffer(std::string_view name, std::span<const std::uint8_t> data) {
    return postSharedBuffer(name, data, nlohmann::json::object());
}

BridgeProtocolHandler::BridgeProtocolHandler(BridgeTransport& transport,
                                             bool smoke_mode,
                                             std::vector<fs::path> search_roots,
                                             HostRuntimeCallbacks callbacks)
    : transport_(transport)
    , smoke_mode_(smoke_mode)
    , search_roots_(std::move(search_roots))
    , callbacks_(std::move(callbacks)) {}

void BridgeProtocolHandler::handle_web_message_json(std::string_view utf8_json) {
    nlohmann::json envelope;
    try {
        envelope = nlohmann::json::parse(utf8_json);
    } catch (const nlohmann::json::parse_error& ex) {
        send_fixture_error("ipc", {ddea::app::Diagnostic{
            "ipc.parse_error", "", "", 0,
            std::string("Invalid JSON message from UI: ") + ex.what(),
        }});
        return;
    }

    if (!envelope.is_object()) {
        send_fixture_error("ipc", {ddea::app::Diagnostic{
            "ipc.invalid_envelope", "", "", 0,
            "IPC message must be a JSON object",
        }});
        return;
    }

    if (envelope.contains("protocolVersion") && envelope["protocolVersion"].is_string()) {
        const std::string ver = envelope["protocolVersion"].get<std::string>();
        if (ver != kProtocolVersion) {
            send_fixture_error("ipc", {ddea::app::Diagnostic{
                "ipc.version_mismatch", "/protocolVersion", "", 0,
                "Unsupported protocolVersion '" + ver + "' (expected '1.0')",
            }});
            return;
        }
    }

    const std::string type = envelope.value("type", "");
    const nlohmann::json payload =
        envelope.contains("payload") && envelope["payload"].is_object()
            ? envelope["payload"]
            : nlohmann::json::object();

    if (type == "ui.ready") {
        handle_ui_ready(payload);
    } else if (type == "fixture.loadBuiltin") {
        handle_load_builtin(payload);
    } else if (type == "fixture.openDialog") {
        handle_open_dialog();
    } else if (type == "run.openDir") {
        handle_open_run_dir();
    } else if (type == "run.loadPath") {
        handle_load_run_path(payload);
    } else if (type == "shm.attach") {
        handle_shm_attach(payload);
    } else if (type == "shm.detach") {
        handle_shm_detach();
    } else if (type == "scope.requestEnvelope") {
        handle_request_envelope(payload);
    } else if (type == "export.raw") {
        handle_export_raw(payload);
    } else if (type == "scope.rendered") {
        handle_scope_rendered(payload);
    }
}

std::optional<fs::path> BridgeProtocolHandler::resolve_builtin_fixture_path(
    std::string_view fixture_id) const {
    const auto filename = builtin_relative_filename(fixture_id);
    if (!filename.has_value()) {
        return std::nullopt;
    }

    std::error_code ec;
    for (const auto& root : search_roots_) {
        if (root.empty()) continue;
        fs::path cur = fs::weakly_canonical(root, ec);
        if (ec) {
            cur = root;
            ec.clear();
        }
        if (fs::is_regular_file(cur, ec)) {
            cur = cur.parent_path();
        }
        for (int depth = 0; depth < 8 && !cur.empty(); ++depth) {
            const fs::path candidate1 = cur / "tests" / "app" / "fixtures" / *filename;
            if (fs::is_regular_file(candidate1, ec)) {
                return candidate1;
            }
            const fs::path candidate2 = cur / "fixtures" / *filename;
            if (fs::is_regular_file(candidate2, ec)) {
                return candidate2;
            }
            const fs::path parent = cur.parent_path();
            if (parent == cur) break;
            cur = parent;
        }
    }
    return std::nullopt;
}

bool BridgeProtocolHandler::load_builtin_fixture(std::string_view fixture_id) {
    const auto resolved = resolve_builtin_fixture_path(fixture_id);
    if (!resolved.has_value()) {
        const std::vector<ddea::app::Diagnostic> diags{{
            "fixture.not_found",
            "",
            "",
            0,
            "Built-in fixture '" + std::string(fixture_id) +
                "' not found under tests/app/fixtures/ or fixtures/",
        }};
        send_fixture_error(fixture_id, diags);
        return false;
    }
    return load_fixture_file(*resolved);
}

bool BridgeProtocolHandler::load_fixture_file(const fs::path& path) {
    std::error_code ec;
    if (fs::is_directory(path, ec)) {
        return load_run_directory(path);
    }

    detach_shm(false);
    current_run_.reset();
    envelope_cache_.clear();
    last_envelope_view_.reset();
    current_run_id_.clear();
    current_status_ = "completed";
    current_is_complete_ = true;
    current_verified_prefix_d_ = 0;
    current_last_commit_s_.reset();
    current_has_gap_ = false;
    current_has_partial_tail_ = false;
    current_preview_skipped_frames_ = 0;

    const std::string ext = to_lower_ascii(path.extension().string());
    if (ext == ".ddec" || ext == ".ddea") {
        ddea::app::ProjectSummary summary;
        std::vector<ddea::app::Diagnostic> diags;
        if (!ddea::app::load_project_summary(path, summary, diags)) {
            send_fixture_error(path_to_utf8(path), diags);
            return false;
        }

        ddea::app::WaveformDataset dataset;
        dataset.schema_version = "1.0";
        dataset.fixture_id = summary.project_id;
        dataset.timescale.time_unit = "s";
        dataset.timescale.tick_seconds =
            !summary.clocks.empty() && summary.clocks.front().period > 0.0
                ? summary.clocks.front().period
                : 1e-8;
        dataset.timescale.epoch_seconds = 0.0;

        current_dataset_ = dataset;
        current_source_path_ = path;
        send_fixture_loaded(dataset, path);
        return true;
    }

    ddea::app::WaveformDataset dataset;
    std::vector<ddea::app::Diagnostic> diags;
    if (!ddea::app::load_waveform_fixture(path, dataset, diags)) {
        send_fixture_error(path_to_utf8(path), diags);
        return false;
    }

    current_dataset_ = dataset;
    current_source_path_ = path;
    send_fixture_loaded(dataset, path);
    return true;
}

bool BridgeProtocolHandler::load_run_directory(const fs::path& run_dir) {
    detach_shm(false);
    last_envelope_view_.reset();

    ddea::app::RunDirectoryResult result;
    if (!ddea::app::load_run_directory(run_dir, result)) {
        send_run_error(path_to_utf8(run_dir), result.diagnostics);
        return false;
    }

    current_run_ = result;
    current_dataset_ = result.dataset;
    current_source_path_ = run_dir;

    current_run_id_ = result.manifest.run_id;
    current_status_ = result.manifest.status;
    current_is_complete_ = result.is_complete;
    current_verified_prefix_d_ = result.verified_prefix_d;
    current_last_commit_s_ = result.last_commit_s;
    current_has_gap_ = result.wave_gap_detected;
    current_has_partial_tail_ = result.has_partial_tail;
    current_preview_skipped_frames_ = 0;

    envelope_cache_.ingest_dataset(result.dataset);
    envelope_cache_.set_run_status(
        current_verified_prefix_d_,
        current_last_commit_s_.value_or(0),
        current_is_complete_,
        current_has_gap_,
        current_has_partial_tail_);

    send_run_loaded(result);
    return true;
}

bool BridgeProtocolHandler::attach_shm(std::string_view mapping_name, std::uint32_t poll_interval_ms) {
    detach_shm(false);
    current_run_.reset();
    last_envelope_view_.reset();

    std::vector<ddea::app::RunDiagnosticEntry> diags;
    if (!shm_consumer_.attach_named(mapping_name, diags)) {
        ddea::app::ShmStatusSnapshot fail_snap;
        fail_snap.connected = false;
        fail_snap.mapping_name = std::string(mapping_name);
        fail_snap.producer_status = ddea::app::ShmProducerStatus::Failed;
        transport_.post_message("shm.status", build_shm_status_payload(fail_snap, diags));
        send_run_error(mapping_name, diags);
        return false;
    }

    shm_attached_ = true;
    envelope_cache_.configure(shm_consumer_.timescale(), shm_consumer_.signals());

    ddea::app::WaveformDataset ds;
    ds.schema_version = "1.0";
    ds.fixture_id = std::string(mapping_name);
    ds.timescale = shm_consumer_.timescale();
    ds.signals.reserve(shm_consumer_.signals().size());
    for (const auto& desc : shm_consumer_.signals()) {
        ddea::app::SignalSeries series;
        series.descriptor = desc;
        ds.signals.push_back(std::move(series));
    }
    current_dataset_ = std::move(ds);
    current_source_path_ = path_from_utf8(mapping_name);

    // Perform an initial non-blocking poll to gather any already-committed blocks.
    auto initial_poll = shm_consumer_.poll();
    if (!initial_poll.blocks.empty()) {
        envelope_cache_.ingest_shm_blocks(initial_poll.blocks);
        for (const auto& blk : initial_poll.blocks) {
            for (const auto& s : blk.samples) {
                if (s.signal_index < current_dataset_->signals.size()) {
                    current_dataset_->signals[s.signal_index].samples.push_back(
                        ddea::app::WaveformSample{s.time_s, decode_sample_side_u8(s.side), s.value});
                }
            }
        }
    }

    current_run_id_ = std::string(mapping_name);
    current_status_ = std::string(ddea::app::to_string(initial_poll.status.producer_status));
    current_is_complete_ = initial_poll.status.is_complete;
    current_verified_prefix_d_ = initial_poll.status.verified_prefix_seq;
    current_last_commit_s_ = initial_poll.status.committed_seq;
    current_has_gap_ = initial_poll.status.has_gap;
    current_has_partial_tail_ = initial_poll.status.has_partial_tail;
    current_preview_skipped_frames_ = initial_poll.status.preview_skipped_frames;

    envelope_cache_.set_run_status(
        current_verified_prefix_d_,
        current_last_commit_s_.value_or(0),
        current_is_complete_,
        current_has_gap_,
        current_has_partial_tail_);

    // Notify UI with run.loaded schema so it mounts/configures signals and requests envelope.
    ddea::app::RunDirectoryResult synth_run;
    synth_run.ok = true;
    synth_run.run_dir = current_source_path_;
    synth_run.manifest.format = "ddea.shm/1";
    synth_run.manifest.run_id = current_run_id_;
    synth_run.manifest.simulated = true;
    synth_run.manifest.status = current_status_;
    synth_run.manifest.last_commit_seq = current_last_commit_s_;
    synth_run.simulated = true;
    synth_run.has_waveforms = !shm_consumer_.signals().empty();
    synth_run.snapshot_valid = true;
    synth_run.is_complete = current_is_complete_;
    synth_run.s_known = current_last_commit_s_.has_value();
    synth_run.last_commit_s = current_last_commit_s_;
    synth_run.verified_prefix_d = current_verified_prefix_d_;
    synth_run.wave_gap_detected = current_has_gap_;
    synth_run.first_gap_block_seq = initial_poll.status.first_gap_block_seq;
    synth_run.has_partial_tail = current_has_partial_tail_;
    synth_run.diagnostics = initial_poll.diagnostics;
    synth_run.dataset = *current_dataset_;

    send_run_loaded(synth_run);
    transport_.post_message("shm.status", build_shm_status_payload(initial_poll.status, initial_poll.diagnostics));

    if (callbacks_.on_shm_status) {
        callbacks_.on_shm_status(initial_poll.status);
    }
    if (callbacks_.on_shm_attached) {
        callbacks_.on_shm_attached(true, poll_interval_ms == 0 ? 50 : poll_interval_ms);
    }
    return true;
}

void BridgeProtocolHandler::detach_shm(bool notify_ui) {
    if (!shm_attached_ && !shm_consumer_.is_attached()) {
        return;
    }
    shm_consumer_.detach();
    shm_attached_ = false;
    if (callbacks_.on_shm_attached) {
        callbacks_.on_shm_attached(false, 0);
    }
    if (notify_ui) {
        ddea::app::ShmStatusSnapshot snap;
        snap.connected = false;
        transport_.post_message("shm.status", build_shm_status_payload(snap));
    }
}

void BridgeProtocolHandler::poll_shm() {
    if (!shm_attached_ || !shm_consumer_.is_attached()) {
        return;
    }

    auto poll_res = shm_consumer_.poll();
    const bool got_blocks = !poll_res.blocks.empty();
    if (got_blocks) {
        envelope_cache_.ingest_shm_blocks(poll_res.blocks);
        if (current_dataset_.has_value()) {
            for (const auto& blk : poll_res.blocks) {
                for (const auto& s : blk.samples) {
                    if (s.signal_index < current_dataset_->signals.size()) {
                        current_dataset_->signals[s.signal_index].samples.push_back(
                            ddea::app::WaveformSample{s.time_s, decode_sample_side_u8(s.side), s.value});
                    }
                }
            }
        }
    }

    const std::string next_status(ddea::app::to_string(poll_res.status.producer_status));
    const bool state_changed =
        got_blocks ||
        next_status != current_status_ ||
        poll_res.status.is_complete != current_is_complete_ ||
        poll_res.status.verified_prefix_seq != current_verified_prefix_d_ ||
        !current_last_commit_s_.has_value() ||
        poll_res.status.committed_seq != *current_last_commit_s_ ||
        poll_res.status.has_gap != current_has_gap_ ||
        poll_res.status.has_partial_tail != current_has_partial_tail_ ||
        poll_res.status.preview_skipped_frames != current_preview_skipped_frames_ ||
        !poll_res.diagnostics.empty();

    current_status_ = next_status;
    current_is_complete_ = poll_res.status.is_complete;
    current_verified_prefix_d_ = poll_res.status.verified_prefix_seq;
    current_last_commit_s_ = poll_res.status.committed_seq;
    current_has_gap_ = poll_res.status.has_gap;
    current_has_partial_tail_ = poll_res.status.has_partial_tail;
    current_preview_skipped_frames_ = poll_res.status.preview_skipped_frames;

    envelope_cache_.set_run_status(
        current_verified_prefix_d_,
        current_last_commit_s_.value_or(0),
        current_is_complete_,
        current_has_gap_,
        current_has_partial_tail_);

    if (state_changed) {
        transport_.post_message(
            "shm.status", build_shm_status_payload(poll_res.status, poll_res.diagnostics));
        if (callbacks_.on_shm_status) {
            callbacks_.on_shm_status(poll_res.status);
        }
        if (got_blocks && transport_.has_shared_buffer_sender()) {
            double v_start = 0.0;
            double v_end = 1e-3;
            if (last_envelope_view_.has_value()) {
                v_start = last_envelope_view_->first;
                v_end = last_envelope_view_->second;
            } else if (const auto tb = envelope_cache_.time_bounds(); tb.has_value()) {
                v_start = tb->first;
                v_end = tb->second > tb->first ? tb->second : tb->first + 1e-3;
            }
            post_envelope_for_view(v_start, v_end, last_envelope_pixel_width_);
        }
    }
}

void BridgeProtocolHandler::handle_ui_ready(const nlohmann::json& payload) {
    const std::string mode = payload.value("mode", "circuit");
    if (callbacks_.on_ui_ready) {
        callbacks_.on_ui_ready(mode);
    }
}

void BridgeProtocolHandler::handle_load_builtin(const nlohmann::json& payload) {
    const std::string fixture_id = payload.value("fixtureId", "");
    if (fixture_id.empty()) {
        send_fixture_error("fixture.loadBuiltin", {ddea::app::Diagnostic{
            "field.required", "/fixtureId", "", 0,
            "Missing required string field 'fixtureId'",
        }});
        return;
    }
    load_builtin_fixture(fixture_id);
}

void BridgeProtocolHandler::handle_open_dialog() {
    if (smoke_mode_) {
        send_fixture_error("fixture.openDialog", {ddea::app::Diagnostic{
            "dialog.suppressed", "", "", 0,
            "Modal file open dialog is suppressed in --smoke mode",
        }});
        return;
    }
    if (!callbacks_.pick_open_file) {
        send_fixture_error("fixture.openDialog", {ddea::app::Diagnostic{
            "dialog.unavailable", "", "", 0,
            "File open dialog handler is not available",
        }});
        return;
    }
    const auto selected = callbacks_.pick_open_file();
    if (!selected.has_value()) {
        return;
    }
    load_fixture_file(*selected);
}

void BridgeProtocolHandler::handle_open_run_dir() {
    if (smoke_mode_) {
        send_run_error("run.openDir", {ddea::app::RunDiagnosticEntry{
            "warning", "dialog.suppressed", "", "", "", std::nullopt, std::nullopt, nullptr, "",
            "Modal directory picker is suppressed in --smoke mode",
        }});
        return;
    }
    if (!callbacks_.pick_open_dir) {
        send_run_error("run.openDir", {ddea::app::RunDiagnosticEntry{
            "error", "dialog.unavailable", "", "", "", std::nullopt, std::nullopt, nullptr, "",
            "Directory picker handler is not available",
        }});
        return;
    }
    const auto selected = callbacks_.pick_open_dir();
    if (!selected.has_value()) {
        return;
    }
    load_run_directory(*selected);
}

void BridgeProtocolHandler::handle_load_run_path(const nlohmann::json& payload) {
    const std::string raw_path = payload.value("path", "");
    if (raw_path.empty()) {
        send_run_error("run.loadPath", {ddea::app::RunDiagnosticEntry{
            "error", "field.required", "", "/path", "", std::nullopt, std::nullopt, nullptr, "",
            "Missing required string field 'path'",
        }});
        return;
    }
    load_run_directory(path_from_utf8(raw_path));
}

void BridgeProtocolHandler::handle_shm_attach(const nlohmann::json& payload) {
    const std::string mapping_name = payload.value("mappingName", "");
    if (mapping_name.empty()) {
        send_run_error("shm.attach", {ddea::app::RunDiagnosticEntry{
            "error", "field.required", "", "/mappingName", "", std::nullopt, std::nullopt, nullptr, "",
            "Missing required string field 'mappingName'",
        }});
        return;
    }
    const std::uint32_t poll_ms = payload.value("pollIntervalMs", static_cast<std::uint32_t>(50));
    attach_shm(mapping_name, poll_ms);
}

void BridgeProtocolHandler::handle_shm_detach() {
    detach_shm(true);
}

void BridgeProtocolHandler::handle_request_envelope(const nlohmann::json& payload) {
    double view_start = 0.0;
    double view_end = 1e-3;
    if (const auto tb = envelope_cache_.time_bounds(); tb.has_value()) {
        view_start = tb->first;
        view_end = tb->second > tb->first ? tb->second : tb->first + 1e-3;
    }

    if (payload.contains("viewStart") && payload["viewStart"].is_number()) {
        const double v = payload["viewStart"].get<double>();
        if (std::isfinite(v)) view_start = v;
    }
    if (payload.contains("viewEnd") && payload["viewEnd"].is_number()) {
        const double v = payload["viewEnd"].get<double>();
        if (std::isfinite(v)) view_end = v;
    }
    if (view_end <= view_start) {
        view_end = view_start + 1e-3;
    }

    std::size_t pixel_width = 960;
    if (payload.contains("pixelWidth") && payload["pixelWidth"].is_number_unsigned()) {
        pixel_width = payload["pixelWidth"].get<std::size_t>();
    } else if (payload.contains("pixelWidth") && payload["pixelWidth"].is_number_integer()) {
        const auto pw = payload["pixelWidth"].get<std::int64_t>();
        if (pw > 0) pixel_width = static_cast<std::size_t>(pw);
    }
    pixel_width = std::clamp<std::size_t>(pixel_width, 1, 16384);

    last_envelope_view_ = std::make_pair(view_start, view_end);
    last_envelope_pixel_width_ = pixel_width;

    post_envelope_for_view(view_start, view_end, pixel_width);
}

bool BridgeProtocolHandler::post_envelope_for_view(double view_start,
                                                   double view_end,
                                                   std::size_t pixel_width) {
    if (!transport_.has_shared_buffer_sender()) {
        return false;
    }

    const auto frame = envelope_cache_.build_screen_envelope(view_start, view_end, pixel_width);
    const auto bytes = ddea::app::serialize_envelope_buffer(frame);

    nlohmann::json metadata{
        {"protocolVersion", kProtocolVersion},
        {"type", "scope.envelopeBuffer"},
        {"bufferName", "envelope"},
        {"generation", shared_buffer_generation_++},
        {"byteLength", bytes.size()},
        {"runId", current_run_id_},
        {"status", current_status_},
        {"isComplete", current_is_complete_},
        {"verifiedPrefixD", current_verified_prefix_d_},
        {"lastCommitS", current_last_commit_s_.has_value() ? nlohmann::json(*current_last_commit_s_) : nlohmann::json(nullptr)},
        {"hasGap", current_has_gap_},
        {"previewSkippedFrames", current_preview_skipped_frames_},
    };

    const bool ok = transport_.postSharedBuffer("envelope", bytes, metadata);
    if (ok && callbacks_.on_shared_buffer_posted) {
        callbacks_.on_shared_buffer_posted(bytes.size(), metadata);
    }
    return ok;
}

void BridgeProtocolHandler::handle_export_raw(const nlohmann::json& payload) {
    if (!current_dataset_.has_value()) {
        transport_.post_message("export.error", {
            {"code", "export.no_dataset"},
            {"message", "No dataset is currently loaded in desktop_host."},
        });
        return;
    }

    const std::string format_str = payload.value("format", "json");
    ddea::app::RawExportOptions options;
    if (format_str == "json") {
        options.format = ddea::app::RawExportFormat::Json;
    } else if (format_str == "csv") {
        options.format = ddea::app::RawExportFormat::Csv;
    } else {
        transport_.post_message("export.error", {
            {"code", "export.invalid_format"},
            {"message", "Unsupported export format '" + format_str + "' (expected 'json' or 'csv')."},
        });
        return;
    }

    if (payload.contains("window") && payload["window"].is_object()) {
        const auto& w = payload["window"];
        if (w.contains("startTime") && w.contains("endTime") &&
            w["startTime"].is_number() && w["endTime"].is_number()) {
            ddea::app::StatisticalWindow sw;
            sw.start_time = w["startTime"].get<double>();
            sw.end_time = w["endTime"].get<double>();
            sw.integration_method = "variable_timestep_trapezoidal";
            options.statistical_window = sw;
        }
    }

    fs::path output_path;
    if (payload.contains("outputPath") && payload["outputPath"].is_string()) {
        const std::string raw_path = payload["outputPath"].get<std::string>();
        if (!raw_path.empty()) {
            output_path = path_from_utf8(raw_path);
        }
    }

    if (output_path.empty()) {
        if (smoke_mode_) {
            transport_.post_message("export.error", {
                {"code", "export.modal_suppressed"},
                {"message", "Export outputPath is required in --smoke mode (modal save dialog is suppressed)."},
            });
            return;
        }
        if (!callbacks_.pick_save_file) {
            transport_.post_message("export.error", {
                {"code", "export.dialog_unavailable"},
                {"message", "Save file dialog is not available."},
            });
            return;
        }
        const auto picked = callbacks_.pick_save_file(options.format);
        if (!picked.has_value()) {
            transport_.post_message("export.error", {
                {"code", "export.cancelled"},
                {"message", "Export cancelled by user."},
            });
            return;
        }
        output_path = *picked;
    }

    ddea::app::RawExportResult result;
    std::vector<ddea::app::Diagnostic> diags;
    if (!ddea::app::export_raw_waveform(*current_dataset_, output_path, options, result, diags)) {
        const std::string first_msg =
            diags.empty() ? "Raw export failed" : diags.front().message;
        const std::string first_code =
            diags.empty() ? "export.failed" : diags.front().code;
        transport_.post_message("export.error", {
            {"code", first_code},
            {"message", first_msg},
            {"diagnostics", diagnostics_to_json(diags)},
        });
        return;
    }

    const std::string primary_utf8 = path_to_utf8(result.primary_path);
    transport_.post_message("export.completed", {
        {"format", format_str},
        {"outputPath", primary_utf8},
        {"sampleCount", result.total_raw_samples},
        {"verifiedPrefixD", current_verified_prefix_d_},
        {"isComplete", current_is_complete_},
        {"message", "Exported raw uncompressed waveform to " + primary_utf8 +
                        " (" + std::to_string(result.total_raw_samples) + " raw samples)"},
    });
}

void BridgeProtocolHandler::handle_scope_rendered(const nlohmann::json& payload) {
    ScopeRenderedInfo info;
    info.fixture_id = payload.value("fixtureId", "");
    info.signal_count = payload.value("signalCount", static_cast<std::size_t>(0));
    info.rendered_vertex_count = payload.value("renderedVertexCount", static_cast<std::size_t>(0));
    info.raw_sample_count = payload.value("rawSampleCount", static_cast<std::size_t>(0));
    info.shared_buffer_received = payload.value("sharedBufferReceived", false);
    info.envelope_signal_count = payload.value("envelopeSignalCount", static_cast<std::size_t>(0));
    info.envelope_bucket_count = payload.value("envelopeBucketCount", static_cast<std::size_t>(0));
    info.incomplete_banner_rendered = payload.value("incompleteBannerRendered", false);
    info.incomplete_banner_text = payload.value("incompleteBannerText", "");

    if (payload.contains("verifiedPrefixD") && payload["verifiedPrefixD"].is_number_unsigned()) {
        info.verified_prefix_d = payload["verifiedPrefixD"].get<std::uint64_t>();
    } else if (payload.contains("verifiedPrefixD") && payload["verifiedPrefixD"].is_number_integer()) {
        const auto v = payload["verifiedPrefixD"].get<std::int64_t>();
        if (v >= 0) info.verified_prefix_d = static_cast<std::uint64_t>(v);
    }
    if (payload.contains("isComplete") && payload["isComplete"].is_boolean()) {
        info.is_complete = payload["isComplete"].get<bool>();
    }
    if (payload.contains("diagnosticCount") && payload["diagnosticCount"].is_number_unsigned()) {
        info.diagnostic_count = payload["diagnosticCount"].get<std::size_t>();
    } else if (payload.contains("diagnosticCount") && payload["diagnosticCount"].is_number_integer()) {
        const auto v = payload["diagnosticCount"].get<std::int64_t>();
        if (v >= 0) info.diagnostic_count = static_cast<std::size_t>(v);
    }

    if (callbacks_.on_scope_rendered) {
        callbacks_.on_scope_rendered(info);
    }
}

void BridgeProtocolHandler::send_fixture_loaded(const ddea::app::WaveformDataset& dataset,
                                                const fs::path& source_path) {
    transport_.post_message("fixture.loaded", dataset_to_loaded_payload(dataset, source_path));
    if (callbacks_.on_fixture_loaded) {
        callbacks_.on_fixture_loaded(dataset.fixture_id, source_path);
    }
}

void BridgeProtocolHandler::send_fixture_error(std::string_view source,
                                               const std::vector<ddea::app::Diagnostic>& diags) {
    const std::string first_msg = diags.empty() ? "Fixture load error" : diags.front().message;
    transport_.post_message("fixture.error", {
        {"source", std::string(source)},
        {"message", first_msg},
        {"diagnostics", diagnostics_to_json(diags)},
    });
    if (callbacks_.on_fixture_error) {
        callbacks_.on_fixture_error(std::string(source), diags);
    }
}

void BridgeProtocolHandler::send_run_loaded(const ddea::app::RunDirectoryResult& result) {
    const bool use_shared_buffer = transport_.has_shared_buffer_sender();

    nlohmann::json signals_json = nlohmann::json::array();
    if (use_shared_buffer) {
        for (const auto& sig : result.dataset.signals) {
            nlohmann::json desc = ddea::app::to_json(sig.descriptor);
            desc["rawSampleCount"] = sig.samples.size();
            signals_json.push_back(std::move(desc));
        }
    } else {
        for (const auto& sig : result.dataset.signals) {
            nlohmann::json samples_json = nlohmann::json::array();
            for (const auto& pt : sig.samples) {
                samples_json.push_back(ddea::app::to_json(pt));
            }
            signals_json.push_back({
                {"descriptor", ddea::app::to_json(sig.descriptor)},
                {"samples", std::move(samples_json)},
            });
        }
    }

    nlohmann::json events_json = nlohmann::json::array();
    for (const auto& ev : result.dataset.events) {
        events_json.push_back(ddea::app::to_json(ev));
    }

    nlohmann::json payload{
        {"runId", result.manifest.run_id},
        {"format", result.manifest.format},
        {"sourcePath", path_to_utf8(result.run_dir)},
        {"status", result.manifest.status},
        {"isComplete", result.is_complete},
        {"inferredCrash", result.inferred_crash},
        {"simulated", result.simulated},
        {"hasWaveforms", result.has_waveforms},
        {"verifiedPrefixD", result.verified_prefix_d},
        {"hasGap", result.wave_gap_detected},
        {"hasPartialTail", result.has_partial_tail},
        {"diagnostics", run_diagnostics_to_json(result.diagnostics)},
        {"timescale", ddea::app::to_json(result.dataset.timescale)},
        {"signals", std::move(signals_json)},
        {"events", std::move(events_json)},
        {"envelopeMode", use_shared_buffer ? "shared_buffer" : "inline"},
    };

    if (!result.manifest.termination_reason.empty()) {
        payload["terminationReason"] = result.manifest.termination_reason;
    }
    if (result.last_commit_s.has_value()) {
        payload["lastCommitS"] = *result.last_commit_s;
    } else {
        payload["lastCommitS"] = nullptr;
    }
    if (result.first_gap_block_seq.has_value()) {
        payload["firstGapBlockSeq"] = *result.first_gap_block_seq;
    }
    if (result.diagnostics_path.has_value()) {
        payload["diagnosticsPath"] = path_to_utf8(*result.diagnostics_path);
    }
    if (result.recorded_metrics.has_value()) {
        payload["metrics"] = ddea::app::to_json(*result.recorded_metrics);
    }
    if (const auto tb = envelope_cache_.time_bounds(); tb.has_value()) {
        payload["timeBounds"] = {
            {"minTime", tb->first},
            {"maxTime", tb->second > tb->first ? tb->second : tb->first + 1e-3},
        };
    }

    transport_.post_message("run.loaded", payload);
    if (callbacks_.on_run_loaded) {
        callbacks_.on_run_loaded(result);
    }
}

void BridgeProtocolHandler::send_run_error(std::string_view source,
                                           const std::vector<ddea::app::RunDiagnosticEntry>& diags) {
    const std::string first_msg = diags.empty() ? "Run load error" : diags.front().message;
    transport_.post_message("run.error", {
        {"source", std::string(source)},
        {"message", first_msg},
        {"diagnostics", run_diagnostics_to_json(diags)},
    });
    if (callbacks_.on_run_error) {
        callbacks_.on_run_error(std::string(source), diags);
    }
}

nlohmann::json BridgeProtocolHandler::build_shm_status_payload(
    const ddea::app::ShmStatusSnapshot& status,
    const std::vector<ddea::app::RunDiagnosticEntry>& diags) const {
    nlohmann::json obj{
        {"connected", status.connected},
        {"mappingName", status.mapping_name},
        {"status", std::string(ddea::app::to_string(status.producer_status))},
        {"isComplete", status.is_complete},
        {"verifiedPrefixD", status.verified_prefix_seq},
        {"lastCommitS", status.committed_seq},
        {"hasGap", status.has_gap},
        {"hasPartialTail", status.has_partial_tail},
        {"previewSkippedFrames", status.preview_skipped_frames},
        {"backpressureActive", status.backpressure_active},
        {"tailFlushed", status.tail_flushed},
    };
    if (status.first_gap_block_seq.has_value()) {
        obj["firstGapBlockSeq"] = *status.first_gap_block_seq;
    }
    if (!diags.empty()) {
        obj["diagnostics"] = run_diagnostics_to_json(diags);
    }
    if (const auto tb = envelope_cache_.time_bounds(); tb.has_value()) {
        obj["timeBounds"] = {
            {"minTime", tb->first},
            {"maxTime", tb->second > tb->first ? tb->second : tb->first + 1e-3},
        };
    }
    return obj;
}

} // namespace ddea::host
