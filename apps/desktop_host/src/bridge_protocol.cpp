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

nlohmann::json diagnostics_to_json(const std::vector<ddea::app::Diagnostic>& diags) {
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

bool BridgeTransport::postSharedBuffer(std::string_view name, std::span<const std::uint8_t> data) {
    if (!shared_buffer_sender_) {
        return false;
    }
    return shared_buffer_sender_(name, data);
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
        return; // User cancelled
    }
    load_fixture_file(*selected);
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

} // namespace ddea::host
