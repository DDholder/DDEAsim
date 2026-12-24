#!/usr/bin/env python3
"""Independent Stage A2 variable-timestep waveform, THD, and energy recalculation tool (stdlib only)."""

from __future__ import annotations

import argparse
import bisect
import json
import math
from pathlib import Path
import re
import struct
import sys
from typing import Any
import zlib


EXIT_PASS = 0
EXIT_SCHEMA_ERROR = 2
EXIT_METRIC_ERROR = 3

WAVE_BLOCK_MAGIC = b"DDEAWAV1"
WAVE_BLOCK_VERSION = 1
WAVE_HEADER_STRUCT = struct.Struct("<8sIIQQQIIIIII")  # 64 bytes
WAVE_SAMPLE_STRUCT = struct.Struct("<IB3xdd")        # 24 bytes

CANONICAL_SI_UNITS = {
    "1", "m", "kg", "s", "A", "K", "mol", "cd", "rad", "sr", "Hz", "N", "Pa",
    "J", "W", "C", "V", "F", "ohm", "S", "Wb", "T", "H", "°C", "lm", "lx",
    "Bq", "Gy", "Sv", "kat", "rad/s", "m/s", "N*m",
}

VALID_QUANTITIES = {
    "voltage", "current", "dimensionless", "power", "energy",
    "frequency", "time", "logic", "register", "other",
}

VALID_KINDS = {"analog", "discrete", "register"}
VALID_SIDES = {"continuous", "left", "right"}
SIDE_FROM_CODE = {0: "continuous", 1: "left", 2: "right"}
BLOCK_FILE_RE = re.compile(r"^block_(\d+)\.bin$")


class SchemaViolation(ValueError):
    def __init__(self, code: str, message: str, pointer: str = "") -> None:
        super().__init__(message)
        self.code = code
        self.message = message
        self.pointer = pointer


def normalize_si_unit(unit: str) -> str:
    if unit in ("\u03a9", "Ohm"):
        return "ohm"
    return unit


def is_quantity_unit_compatible(quantity: str, canonical_unit: str) -> bool:
    if quantity == "voltage":
        return canonical_unit == "V"
    if quantity == "current":
        return canonical_unit == "A"
    if quantity == "power":
        return canonical_unit == "W"
    if quantity == "energy":
        return canonical_unit == "J"
    if quantity == "time":
        return canonical_unit == "s"
    if quantity == "frequency":
        return canonical_unit in ("Hz", "rad/s")
    if quantity in ("dimensionless", "logic", "register"):
        return canonical_unit == "1"
    if quantity == "other":
        return canonical_unit in CANONICAL_SI_UNITS
    return False


def is_finite_number(val: Any) -> bool:
    return isinstance(val, (int, float)) and not isinstance(val, bool) and math.isfinite(float(val))


def is_nonneg_int(val: Any) -> bool:
    return isinstance(val, int) and not isinstance(val, bool) and val >= 0


def interpolate_segment(
    s0: tuple[float, str, float],
    s1: tuple[float, str, float],
    t: float,
    is_analog: bool,
) -> float:
    if not is_analog:
        return s0[2]
    dt = s1[0] - s0[0]
    if dt <= 0.0:
        return s1[2]
    alpha = (t - s0[0]) / dt
    return s0[2] + alpha * (s1[2] - s0[2])


def validate_series_and_window(
    sig_id: str,
    kind: str,
    samples: list[tuple[float, str, float]],
    t_start: float,
    t_end: float,
    allow_boundary_ulp_slack: bool = False,
    pointer: str = "/statisticalWindow",
) -> tuple[bool, float, float]:
    if not samples:
        raise SchemaViolation("samples.empty", f"Signal '{sig_id}' has no samples", pointer)
    if not (math.isfinite(t_start) and math.isfinite(t_end) and t_end > t_start):
        raise SchemaViolation("window.invalid", "Window requires finite startTime < endTime", pointer)

    domain_start = samples[0][0]
    domain_end = samples[-1][0]
    start_slack = 1e-13 * max(1.0, abs(domain_start)) if allow_boundary_ulp_slack else 0.0
    end_slack = 1e-13 * max(1.0, abs(domain_end)) if allow_boundary_ulp_slack else 0.0

    if t_start + start_slack < domain_start or t_end - end_slack > domain_end:
        raise SchemaViolation(
            "window.out_of_range",
            f"Window [{t_start}, {t_end}] falls outside signal '{sig_id}' domain "
            f"[{domain_start}, {domain_end}]",
            pointer,
        )

    clamped_start = max(t_start, domain_start)
    clamped_end = min(t_end, domain_end)
    if clamped_end <= clamped_start:
        raise SchemaViolation("window.invalid", "Window has zero effective duration", pointer)

    if kind not in VALID_KINDS:
        raise SchemaViolation("kind.invalid", f"Unsupported signal kind '{kind}'", pointer)
    return (kind == "analog"), clamped_start, clamped_end


def slice_signal_window(
    samples: list[tuple[float, str, float]],
    t_start: float,
    t_end: float,
    is_analog: bool,
) -> list[tuple[float, str, float]]:
    times = [pt[0] for pt in samples]
    n = len(samples)
    k = bisect.bisect_left(times, t_start)

    sliced: list[tuple[float, str, float]] = []
    if k < n and samples[k][0] == t_start:
        if samples[k][1] == "left":
            k += 1
    else:
        y_start = interpolate_segment(samples[k - 1], samples[k], t_start, is_analog)
        sliced.append((t_start, "continuous", y_start))

    while k < n and samples[k][0] < t_end:
        sliced.append(samples[k])
        k += 1

    if k < n and samples[k][0] == t_end:
        sliced.append(samples[k])
    else:
        y_end = interpolate_segment(samples[k - 1], samples[k], t_end, is_analog)
        sliced.append((t_end, "continuous", y_end))

    return sliced


def compute_signal_metrics(
    sig_id: str,
    kind: str,
    samples: list[tuple[float, str, float]],
    t_start: float,
    t_end: float,
) -> dict[str, Any]:
    is_analog, ws, we = validate_series_and_window(sig_id, kind, samples, t_start, t_end)
    sliced = slice_signal_window(samples, ws, we, is_analog)
    values = [pt[2] for pt in sliced]
    min_v = min(values)
    max_v = max(values)

    terms_y: list[float] = []
    terms_y2: list[float] = []
    for i in range(len(sliced) - 1):
        dt = sliced[i + 1][0] - sliced[i][0]
        if dt <= 0.0:
            continue
        y0 = sliced[i][2]
        y1 = sliced[i + 1][2]
        if is_analog:
            terms_y.append(0.5 * (y0 + y1) * dt)
            terms_y2.append(0.5 * (y0 * y0 + y1 * y1) * dt)
        else:
            terms_y.append(y0 * dt)
            terms_y2.append((y0 * y0) * dt)

    span = we - ws
    mean = math.fsum(terms_y) / span
    rms = math.sqrt(max(0.0, math.fsum(terms_y2) / span))
    return {
        "sampleCount": len(sliced),
        "mean": mean,
        "rms": rms,
        "min": min_v,
        "max": max_v,
    }


def compute_thd(
    sig_id: str,
    kind: str,
    samples: list[tuple[float, str, float]],
    cfg: dict[str, Any],
) -> dict[str, Any]:
    f0 = float(cfg["fundamentalHz"])
    steady_start = float(cfg.get("steadyStartTime", 0.0))
    cycle_count = int(cfg["cycleCount"])
    min_h = int(cfg["minHarmonic"])
    max_h = int(cfg["maxHarmonic"])
    resample_rate_hz = float(cfg.get("resampleRateHz", 0.0))
    strategy = str(cfg.get("antialiasStrategy", "cell_average_boxcar"))

    if not math.isfinite(f0) or f0 <= 0.0:
        raise SchemaViolation("thd.invalid_config", "fundamentalHz must be > 0", "/thd")
    if not math.isfinite(steady_start):
        raise SchemaViolation("thd.invalid_config", "steadyStartTime must be finite", "/thd")
    if cycle_count < 1:
        raise SchemaViolation("thd.invalid_config", "cycleCount must be >= 1", "/thd")
    if min_h < 2 or min_h > max_h:
        raise SchemaViolation("thd.invalid_config", "Requires 2 <= minHarmonic <= maxHarmonic", "/thd")
    if strategy != "cell_average_boxcar":
        raise SchemaViolation("thd.invalid_strategy", f"Unsupported antialiasStrategy '{strategy}'", "/thd")
    if not math.isfinite(resample_rate_hz) or resample_rate_hz < 0.0:
        raise SchemaViolation("thd.invalid_config", "resampleRateHz must be >= 0", "/thd")

    if resample_rate_hz == 0.0:
        min_for_20k = int(math.ceil(20000.0 / f0))
        samples_per_fund = max(256, 10 * max_h, min_for_20k)
    else:
        nyquist_limit = 2.0 * float(max_h) * f0
        if resample_rate_hz <= nyquist_limit:
            raise SchemaViolation(
                "thd.aliasing_risk",
                f"resampleRateHz {resample_rate_hz} violates Nyquist (> {nyquist_limit})",
                "/thd",
            )
        samples_per_fund = max(2 * max_h + 1, max(1, int(math.floor(resample_rate_hz / f0 + 0.5))))

    req_end = steady_start + float(cycle_count) / f0
    is_analog, ws, we = validate_series_and_window(
        sig_id, kind, samples, steady_start, req_end, allow_boundary_ulp_slack=True, pointer="/thd"
    )

    duration = we - ws
    n_total = cycle_count * samples_per_fund
    sliced = slice_signal_window(samples, ws, we, is_analog)

    cells: list[float] = [0.0] * n_total
    seg = 0
    for k in range(n_total):
        bin_start = ws + (float(k) * duration) / float(n_total)
        bin_end = we if (k + 1 == n_total) else ws + (float(k + 1) * duration) / float(n_total)
        bin_dt = bin_end - bin_start
        terms: list[float] = []
        cur_t = bin_start
        while seg + 1 < len(sliced) and cur_t < bin_end:
            seg_t0 = sliced[seg][0]
            seg_t1 = sliced[seg + 1][0]
            if seg_t1 <= cur_t or seg_t1 - seg_t0 <= 0.0:
                seg += 1
                continue
            sub_end = min(bin_end, seg_t1)
            sub_dt = sub_end - cur_t
            if sub_dt > 0.0:
                if is_analog:
                    y_a = interpolate_segment(sliced[seg], sliced[seg + 1], cur_t, True)
                    y_b = interpolate_segment(sliced[seg], sliced[seg + 1], sub_end, True)
                    terms.append(0.5 * (y_a + y_b) * sub_dt)
                else:
                    terms.append(sliced[seg][2] * sub_dt)
                cur_t = sub_end
            if seg_t1 <= bin_end:
                seg += 1
        cells[k] = (math.fsum(terms) / bin_dt) if bin_dt > 0.0 else 0.0

    dc_offset = math.fsum(cells) / float(n_total)
    ac_cells = [c - dc_offset for c in cells]

    def bin_rms_and_amp(bin_k: int) -> tuple[float, float]:
        delta = (2.0 * math.pi * float(bin_k)) / float(n_total)
        re_terms = [ac_cells[n] * math.cos(delta * n) for n in range(n_total)]
        im_terms = [-ac_cells[n] * math.sin(delta * n) for n in range(n_total)]
        mag = math.hypot(math.fsum(re_terms), math.fsum(im_terms))
        amp = (2.0 * mag) / float(n_total)
        return amp, amp / math.sqrt(2.0)

    fund_amp, fund_rms = bin_rms_and_amp(cycle_count)
    max_abs = max((abs(c) for c in cells), default=0.0)
    zero_tol = max(1e-15, 1e-13 * max(abs(dc_offset), max_abs))
    if fund_rms <= zero_tol:
        raise SchemaViolation(
            "thd.zero_fundamental",
            f"thd.zero_fundamental: Fundamental RMS is zero for '{sig_id}'",
            "/thd",
        )

    harmonic_rms: dict[str, float] = {}
    harm_sq_terms: list[float] = []
    for h in range(min_h, max_h + 1):
        bin_k = h * cycle_count
        if bin_k * 2 >= n_total:
            raise SchemaViolation(
                "thd.aliasing_risk", f"Harmonic {h} exceeds Nyquist bin", "/thd"
            )
        _, h_rms = bin_rms_and_amp(bin_k)
        harmonic_rms[str(h)] = h_rms
        harm_sq_terms.append(h_rms * h_rms)

    thd_ratio = math.sqrt(max(0.0, math.fsum(harm_sq_terms))) / fund_rms
    return {
        "fundamentalHz": f0,
        "steadyStartTime": ws,
        "windowStart": ws,
        "windowEnd": we,
        "cycleCount": cycle_count,
        "minHarmonic": min_h,
        "maxHarmonic": max_h,
        "resampleRateHz": float(n_total) / duration,
        "resampleCount": n_total,
        "antialiasStrategy": strategy,
        "dcOffset": dc_offset,
        "fundamentalRms": fund_rms,
        "fundamentalAmplitude": fund_amp,
        "thdRatio": thd_ratio,
        "thdPercent": thd_ratio * 100.0,
        "harmonicRms": harmonic_rms,
    }


def integrate_power_channel(
    dict_by_id: dict[str, dict[str, Any]],
    signals_by_id: dict[str, list[tuple[float, str, float]]],
    ch: dict[str, Any],
    w_start: float,
    w_end: float,
) -> float:
    p_id = ch.get("powerSignalId", "") or ""
    if p_id:
        if p_id not in signals_by_id:
            raise SchemaViolation("energy.missing_signal", f"Missing power signal '{p_id}'", "/energy")
        m = compute_signal_metrics(p_id, dict_by_id[p_id]["kind"], signals_by_id[p_id], w_start, w_end)
        return m["mean"] * (w_end - w_start)

    v_id = ch.get("voltageSignalId", "") or ""
    i_id = ch.get("currentSignalId", "") or ""
    if not v_id or not i_id:
        raise SchemaViolation("energy.invalid_channel", "Power channel requires v and i or p", "/energy")
    if v_id not in signals_by_id:
        raise SchemaViolation("energy.missing_signal", f"Missing voltage signal '{v_id}'", "/energy")
    if i_id not in signals_by_id:
        raise SchemaViolation("energy.missing_signal", f"Missing current signal '{i_id}'", "/energy")

    v_analog, vs, ve = validate_series_and_window(
        v_id, dict_by_id[v_id]["kind"], signals_by_id[v_id], w_start, w_end, pointer="/energy"
    )
    i_analog, is_, ie = validate_series_and_window(
        i_id, dict_by_id[i_id]["kind"], signals_by_id[i_id], w_start, w_end, pointer="/energy"
    )
    sliced_v = slice_signal_window(signals_by_id[v_id], vs, ve, v_analog)
    sliced_i = slice_signal_window(signals_by_id[i_id], is_, ie, i_analog)

    merged_times = sorted({pt[0] for pt in sliced_v} | {pt[0] for pt in sliced_i})
    terms: list[float] = []
    iv = 0
    ii = 0
    for k in range(len(merged_times) - 1):
        t0 = merged_times[k]
        t1 = merged_times[k + 1]
        dt = t1 - t0
        if dt <= 0.0:
            continue
        while iv + 1 < len(sliced_v) and sliced_v[iv + 1][0] <= t0:
            iv += 1
        while ii + 1 < len(sliced_i) and sliced_i[ii + 1][0] <= t0:
            ii += 1
        if iv + 1 >= len(sliced_v) or ii + 1 >= len(sliced_i):
            continue
        v0 = interpolate_segment(sliced_v[iv], sliced_v[iv + 1], t0, v_analog)
        v1 = interpolate_segment(sliced_v[iv], sliced_v[iv + 1], t1, v_analog)
        i0 = interpolate_segment(sliced_i[ii], sliced_i[ii + 1], t0, i_analog)
        i1 = interpolate_segment(sliced_i[ii], sliced_i[ii + 1], t1, i_analog)
        dv = v1 - v0
        di = i1 - i0
        terms.append(dt * (v0 * i0 + 0.5 * (v0 * di + i0 * dv) + (1.0 / 3.0) * dv * di))

    return math.fsum(terms)


def compute_energy_breakdown(
    dict_by_id: dict[str, dict[str, Any]],
    signals_by_id: dict[str, list[tuple[float, str, float]]],
    cfg: dict[str, Any],
) -> dict[str, Any]:
    win = cfg.get("window")
    if not isinstance(win, dict) or not is_finite_number(win.get("startTime")) or not is_finite_number(win.get("endTime")):
        raise SchemaViolation("window.invalid", "Invalid energy.config.window", "/energy/config/window")
    w_start = float(win["startTime"])
    w_end = float(win["endTime"])
    if w_end <= w_start:
        raise SchemaViolation("window.invalid", "energy.config.window requires endTime > startTime", "/energy/config/window")

    e_in = math.fsum(
        integrate_power_channel(dict_by_id, signals_by_id, ch, w_start, w_end)
        for ch in cfg.get("inputs", [])
    )
    e_out = math.fsum(
        integrate_power_channel(dict_by_id, signals_by_id, ch, w_start, w_end)
        for ch in cfg.get("outputs", [])
    )
    e_loss = math.fsum(
        integrate_power_channel(dict_by_id, signals_by_id, ch, w_start, w_end)
        for ch in cfg.get("losses", [])
    )

    stored_start_terms: list[float] = []
    stored_end_terms: list[float] = []
    for st in cfg.get("storage", []):
        kind = st.get("kind")
        sig_id = st.get("signalId")
        val = st.get("value")
        if kind not in ("capacitor", "inductor"):
            raise SchemaViolation("energy.invalid_storage_kind", f"Invalid storage kind {kind!r}", "/energy/config/storage")
        if not is_finite_number(val) or float(val) < 0.0:
            raise SchemaViolation("energy.invalid_storage_value", "Invalid storage value", "/energy/config/storage")
        if not isinstance(sig_id, str) or sig_id not in signals_by_id:
            raise SchemaViolation("energy.missing_signal", f"Missing storage signal {sig_id!r}", "/energy/config/storage")
        is_analog, ws, we = validate_series_and_window(
            sig_id, dict_by_id[sig_id]["kind"], signals_by_id[sig_id], w_start, w_end, pointer="/energy/config/storage"
        )
        sliced = slice_signal_window(signals_by_id[sig_id], ws, we, is_analog)
        x_start = sliced[0][2]
        x_end = sliced[-1][2]
        c_val = float(val)
        stored_start_terms.append(0.5 * c_val * x_start * x_start)
        stored_end_terms.append(0.5 * c_val * x_end * x_end)

    e_stored_start = math.fsum(stored_start_terms)
    e_stored_end = math.fsum(stored_end_terms)
    delta_stored = e_stored_end - e_stored_start
    residual = e_in - e_out - e_loss - delta_stored
    eff = (e_out / e_in) if e_in > 0.0 else 0.0
    return {
        "windowStart": w_start,
        "windowEnd": w_end,
        "inputEnergyJ": e_in,
        "outputEnergyJ": e_out,
        "explicitLossEnergyJ": e_loss,
        "storedEnergyStartJ": e_stored_start,
        "storedEnergyEndJ": e_stored_end,
        "deltaStoredEnergyJ": delta_stored,
        "balanceResidualJ": residual,
        "efficiency": eff,
    }


def load_json_file(path: Path, code: str) -> Any:
    try:
        text = path.read_text(encoding="utf-8")
        return json.loads(text)
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise SchemaViolation(code, f"Failed reading/parsing {path}: {exc}") from exc


def validate_signal_descriptors(sig_list: Any, ptr_base: str) -> tuple[list[str], dict[str, dict[str, Any]]]:
    if not isinstance(sig_list, list) or not sig_list:
        raise SchemaViolation("field.required", f"{ptr_base} must be a non-empty array", ptr_base)
    ordered_ids: list[str] = []
    dict_by_id: dict[str, dict[str, Any]] = {}
    for idx, entry in enumerate(sig_list):
        ptr = f"{ptr_base}/{idx}"
        if not isinstance(entry, dict):
            raise SchemaViolation("field.object", "Signal descriptor must be an object", ptr)
        sig_id = entry.get("id")
        if not isinstance(sig_id, str) or not sig_id:
            raise SchemaViolation("field.required", "Missing signal id", f"{ptr}/id")
        if sig_id in dict_by_id:
            raise SchemaViolation("signal.duplicate", f"Duplicate signal id '{sig_id}'", f"{ptr}/id")
        quantity = entry.get("quantity")
        if not isinstance(quantity, str) or quantity not in VALID_QUANTITIES:
            raise SchemaViolation("quantity.invalid", f"Invalid quantity {quantity!r}", f"{ptr}/quantity")
        raw_unit = entry.get("unit")
        if not isinstance(raw_unit, str) or not raw_unit:
            raise SchemaViolation("unit.invalid", f"Missing unit for '{sig_id}'", f"{ptr}/unit")
        unit = normalize_si_unit(raw_unit)
        if unit not in CANONICAL_SI_UNITS or not is_quantity_unit_compatible(quantity, unit):
            raise SchemaViolation("unit.mismatch", f"Invalid/incompatible unit '{raw_unit}'", f"{ptr}/unit")
        kind = entry.get("kind", "analog")
        if not isinstance(kind, str) or kind not in VALID_KINDS:
            raise SchemaViolation("kind.invalid", f"Invalid kind {kind!r}", f"{ptr}/kind")
        ordered_ids.append(sig_id)
        dict_by_id[sig_id] = {
            "id": sig_id,
            "quantity": quantity,
            "unit": unit,
            "kind": kind,
            "rawSampleCount": entry.get("rawSampleCount"),
        }
    return ordered_ids, dict_by_id


def load_run_directory_dataset(run_dir: Path, metrics_override: Path | None) -> tuple[dict[str, dict[str, Any]], dict[str, list[tuple[float, str, float]]], dict[str, Any]]:
    manifest_path = run_dir / "manifest.json"
    if not manifest_path.is_file():
        raise SchemaViolation("run.manifest_missing", f"Missing manifest.json in {run_dir}")
    manifest = load_json_file(manifest_path, "run.manifest_invalid")
    if not isinstance(manifest, dict):
        raise SchemaViolation("run.manifest_invalid", "manifest.json must be an object")

    fmt = manifest.get("format")
    if fmt == "ddea.p1.test/1" or manifest.get("simulated") is False:
        raise SchemaViolation("run.no_waveforms", f"Run directory has no waveforms (format={fmt!r})")
    if fmt != "ddea.run/1":
        raise SchemaViolation("run.format_unsupported", f"Unsupported format {fmt!r}")
    if manifest.get("status") != "completed":
        raise SchemaViolation(
            "run.incomplete",
            f"Run status is {manifest.get('status')!r} (expected 'completed')",
        )
    if not is_nonneg_int(manifest.get("lastCommitSeq")):
        raise SchemaViolation("run.incomplete", "Missing or invalid lastCommitSeq in manifest.json")
    last_commit_s = int(manifest["lastCommitSeq"])

    snapshot_path = run_dir / "snapshot" / "input.json"
    if not snapshot_path.is_file():
        raise SchemaViolation("run.snapshot_invalid", f"Missing snapshot/input.json in {run_dir}")
    snap = load_json_file(snapshot_path, "run.snapshot_invalid")
    if not isinstance(snap, dict) or str(snap.get("digest", "")).lower() != str(manifest.get("digest", "")).lower():
        raise SchemaViolation("run.snapshot_digest_mismatch", "Snapshot digest does not match manifest digest")

    waves_dir = run_dir / "waves"
    dict_path = waves_dir / "dictionary.json"
    if not dict_path.is_file():
        raise SchemaViolation("run.dictionary_invalid", f"Missing waves/dictionary.json in {run_dir}")
    dict_doc = load_json_file(dict_path, "run.dictionary_invalid")
    if not isinstance(dict_doc, dict) or dict_doc.get("schemaVersion") != "1.0":
        raise SchemaViolation("run.dictionary_invalid", "dictionary.json requires schemaVersion == '1.0'")
    ts = dict_doc.get("timescale")
    if not isinstance(ts, dict) or ts.get("timeUnit") != "s" or not is_finite_number(ts.get("tickSeconds")) or float(ts["tickSeconds"]) <= 0.0:
        raise SchemaViolation("run.dictionary_invalid", "Invalid timescale in waves/dictionary.json")

    ordered_ids, dict_by_id = validate_signal_descriptors(dict_doc.get("signals"), "/signals")
    signal_count = len(ordered_ids)

    has_index = False
    index_published_seq = 0
    index_blocks: dict[int, dict[str, Any]] = {}
    index_path = waves_dir / "index.json"
    if index_path.is_file():
        idx_doc = load_json_file(index_path, "run.index_invalid")
        if not isinstance(idx_doc, dict) or idx_doc.get("schemaVersion") != "1.0" or not is_nonneg_int(idx_doc.get("publishedSeq")):
            raise SchemaViolation("run.index_invalid", "Invalid waves/index.json")
        has_index = True
        index_published_seq = int(idx_doc["publishedSeq"])
        if "blocks" in idx_doc:
            if not isinstance(idx_doc["blocks"], list):
                raise SchemaViolation("run.index_invalid", "index.json blocks must be array")
            for b in idx_doc["blocks"]:
                if not isinstance(b, dict) or not is_nonneg_int(b.get("blockSeq")) or int(b["blockSeq"]) == 0:
                    raise SchemaViolation("run.index_invalid", "Invalid block entry in waves/index.json")
                b_seq = int(b["blockSeq"])
                index_blocks[b_seq] = b

    block_files: dict[int, Path] = {}
    for p in waves_dir.iterdir():
        if not p.is_file():
            continue
        m = BLOCK_FILE_RE.match(p.name)
        if m:
            seq = int(m.group(1))
            if seq >= 1:
                block_files[seq] = p

    signals_by_id: dict[str, list[tuple[float, str, float]]] = {sid: [] for sid in ordered_ids}
    stream_state: list[dict[str, Any]] = [
        {"has_prev": False, "prev_time": 0.0, "prev_side": "continuous", "pending_left": False}
        for _ in range(signal_count)
    ]

    expected_block_seq = 1
    expected_commit_start = 1
    verified_wave_seq = 0
    max_present_block = max(block_files.keys()) if block_files else 0

    while True:
        if expected_block_seq not in block_files:
            if (max_present_block >= expected_block_seq) or (has_index and index_published_seq > verified_wave_seq) or (last_commit_s > verified_wave_seq):
                raise SchemaViolation(
                    "run.wave_gap",
                    f"Missing wave block {expected_block_seq} after commitSeq {verified_wave_seq}",
                )
            break

        b_path = block_files[expected_block_seq]
        try:
            raw = b_path.read_bytes()
        except OSError as exc:
            raise SchemaViolation("run.wave_block_corrupt", f"Cannot read {b_path}: {exc}") from exc

        if len(raw) < WAVE_HEADER_STRUCT.size:
            raise SchemaViolation("run.wave_block_corrupt", f"Truncated header in {b_path.name}")

        (
            magic, version, flags, block_seq, c_start, c_end,
            b_sig_count, sample_count, payload_crc32, _r0, _r1, hdr_crc32,
        ) = WAVE_HEADER_STRUCT.unpack_from(raw, 0)

        if magic != WAVE_BLOCK_MAGIC:
            raise SchemaViolation("run.wave_block_corrupt", f"Bad magic in {b_path.name}")
        if version != WAVE_BLOCK_VERSION:
            raise SchemaViolation("run.wave_block_corrupt", f"Unsupported version in {b_path.name}")
        if (zlib.crc32(raw[:60]) & 0xFFFFFFFF) != hdr_crc32:
            raise SchemaViolation("run.wave_block_corrupt", f"Header CRC-32 mismatch in {b_path.name}")
        if block_seq != expected_block_seq:
            raise SchemaViolation("run.wave_block_corrupt", f"Unexpected block_seq {block_seq} in {b_path.name}")
        if c_start != expected_commit_start or c_end < c_start:
            raise SchemaViolation("run.wave_block_corrupt", f"Non-contiguous commit range in {b_path.name}")
        if b_sig_count != signal_count:
            raise SchemaViolation("run.wave_block_corrupt", f"Signal count mismatch in {b_path.name}")

        expected_size = WAVE_HEADER_STRUCT.size + sample_count * WAVE_SAMPLE_STRUCT.size
        if len(raw) != expected_size:
            raise SchemaViolation("run.wave_block_corrupt", f"Byte size mismatch in {b_path.name}")
        payload = raw[WAVE_HEADER_STRUCT.size:]
        if (zlib.crc32(payload) & 0xFFFFFFFF) != payload_crc32:
            raise SchemaViolation("run.wave_block_corrupt", f"Payload CRC-32 mismatch in {b_path.name}")

        if has_index and expected_block_seq in index_blocks:
            ib = index_blocks[expected_block_seq]
            if int(ib.get("commitSeqStart", 0)) <= index_published_seq:
                if (
                    ib.get("file") != b_path.name
                    or int(ib.get("commitSeqStart", -1)) != c_start
                    or int(ib.get("commitSeqEnd", -1)) != c_end
                    or ("sampleCount" in ib and int(ib["sampleCount"]) != sample_count)
                    or ("crc32" in ib and int(ib["crc32"]) != payload_crc32)
                ):
                    raise SchemaViolation("run.wave_block_corrupt", f"Index mismatch for {b_path.name}")

        for idx in range(sample_count):
            sig_idx, side_raw, time_s, val = WAVE_SAMPLE_STRUCT.unpack_from(
                payload, idx * WAVE_SAMPLE_STRUCT.size
            )
            if sig_idx >= signal_count:
                raise SchemaViolation("run.wave_block_corrupt", f"Out-of-bounds signal_index in {b_path.name}")
            if side_raw not in SIDE_FROM_CODE:
                raise SchemaViolation("run.wave_block_corrupt", f"Invalid side in {b_path.name}")
            side = SIDE_FROM_CODE[side_raw]
            if not (math.isfinite(time_s) and time_s >= 0.0 and math.isfinite(val)):
                raise SchemaViolation("run.wave_block_corrupt", f"Non-finite or negative sample in {b_path.name}")

            st = stream_state[sig_idx]
            if st["pending_left"]:
                if not (time_s == st["prev_time"] and side == "right"):
                    raise SchemaViolation("run.wave_block_corrupt", f"Unpaired Left sample in {b_path.name}")
                st["pending_left"] = False
            elif side == "right":
                raise SchemaViolation("run.wave_block_corrupt", f"Unpaired Right sample in {b_path.name}")

            if st["has_prev"]:
                if time_s < st["prev_time"]:
                    raise SchemaViolation("run.wave_block_corrupt", f"Non-monotonic time in {b_path.name}")
                if time_s == st["prev_time"] and not (st["prev_side"] == "left" and side == "right"):
                    raise SchemaViolation("run.wave_block_corrupt", f"Duplicate time side error in {b_path.name}")

            if side == "left":
                st["pending_left"] = True
            st["has_prev"] = True
            st["prev_time"] = time_s
            st["prev_side"] = side
            signals_by_id[ordered_ids[sig_idx]].append((time_s, side, val))

        verified_wave_seq = c_end
        expected_block_seq += 1
        expected_commit_start = c_end + 1

    for sig_idx, st in enumerate(stream_state):
        if st["pending_left"]:
            raise SchemaViolation(
                "run.wave_block_corrupt",
                f"Signal '{ordered_ids[sig_idx]}' ends with unpaired Left sample",
            )

    verified_event_seq = 0
    saw_commit_marker = False
    events_path = run_dir / "events.jsonl"
    if events_path.is_file():
        try:
            ev_lines = events_path.read_text(encoding="utf-8").splitlines()
        except (OSError, UnicodeDecodeError) as exc:
            raise SchemaViolation("run.events_corrupt", f"Cannot read events.jsonl: {exc}") from exc
        for raw_line in ev_lines:
            stripped = raw_line.strip()
            if not stripped:
                continue
            try:
                ev_obj = json.loads(stripped)
            except json.JSONDecodeError as exc:
                raise SchemaViolation("run.events_truncated_tail", f"Invalid line in events.jsonl: {exc}") from exc
            if not isinstance(ev_obj, dict):
                raise SchemaViolation("run.events_corrupt", "Event line must be JSON object")
            rtype = ev_obj.get("recordType", "event")
            if rtype == "coverage":
                if not is_nonneg_int(ev_obj.get("coveredCommitSeq")):
                    raise SchemaViolation("run.events_corrupt", "Invalid coverage marker in events.jsonl")
                verified_event_seq = max(verified_event_seq, int(ev_obj["coveredCommitSeq"]))
                saw_commit_marker = True
            elif rtype == "event":
                if "commitSeq" in ev_obj:
                    if not is_nonneg_int(ev_obj["commitSeq"]):
                        raise SchemaViolation("run.events_corrupt", "Invalid commitSeq in events.jsonl")
                    verified_event_seq = max(verified_event_seq, int(ev_obj["commitSeq"]))
                    saw_commit_marker = True
            else:
                raise SchemaViolation("run.events_corrupt", f"Unknown recordType {rtype!r}")

    if not saw_commit_marker:
        verified_event_seq = verified_wave_seq

    indexed_seq = index_published_seq if has_index else verified_wave_seq
    verified_prefix_d = min(verified_wave_seq, verified_event_seq, indexed_seq)
    if verified_prefix_d != last_commit_s or verified_wave_seq != last_commit_s:
        raise SchemaViolation(
            "run.incomplete",
            f"Run incomplete: verifiedPrefixD={verified_prefix_d}, verifiedWaveSeq={verified_wave_seq}, lastCommitSeq={last_commit_s}",
        )

    m_path = metrics_override if metrics_override is not None else (run_dir / "metrics.json")
    if not m_path.is_file():
        raise SchemaViolation("run.metrics_missing", f"Missing metrics.json at {m_path}")
    metrics_doc = load_json_file(m_path, "run.metrics_invalid")
    if not isinstance(metrics_doc, dict) or metrics_doc.get("schemaVersion") != "1.0":
        raise SchemaViolation("run.metrics_invalid", "metrics.json requires schemaVersion == '1.0'")

    return dict_by_id, signals_by_id, metrics_doc


def load_raw_json_dataset(raw_path: Path, metrics_override: Path | None) -> tuple[dict[str, dict[str, Any]], dict[str, list[tuple[float, str, float]]], dict[str, Any]]:
    doc = load_json_file(raw_path, "io.parse_error")
    if not isinstance(doc, dict):
        raise SchemaViolation("schema.root", "Exported payload must be a JSON object")
    if doc.get("schemaVersion") != "1.0":
        raise SchemaViolation("schema.version", f"Unsupported schemaVersion {doc.get('schemaVersion')!r}")
    if doc.get("exportType") != "raw_uncompressed":
        raise SchemaViolation("export.not_raw", f"Expected exportType 'raw_uncompressed', got {doc.get('exportType')!r}")

    ts = doc.get("timescale")
    if not isinstance(ts, dict) or ts.get("timeUnit") != "s" or not is_finite_number(ts.get("tickSeconds")) or float(ts["tickSeconds"]) <= 0.0:
        raise SchemaViolation("timescale.invalid", "Invalid timescale in raw JSON")

    _, dict_by_id = validate_signal_descriptors(doc.get("signalDictionary"), "/signalDictionary")
    raw_signals = doc.get("signals")
    if not isinstance(raw_signals, list) or not raw_signals:
        raise SchemaViolation("field.required", "signals must be a non-empty array", "/signals")

    signals_by_id: dict[str, list[tuple[float, str, float]]] = {}
    for idx, s_entry in enumerate(raw_signals):
        ptr = f"/signals/{idx}"
        if not isinstance(s_entry, dict):
            raise SchemaViolation("field.object", "Signal entry must be object", ptr)
        sig_id = s_entry.get("id")
        if not isinstance(sig_id, str) or sig_id not in dict_by_id:
            raise SchemaViolation("signal.dictionary_mismatch", f"Unknown signal id {sig_id!r}", f"{ptr}/id")
        if sig_id in signals_by_id:
            raise SchemaViolation("signal.duplicate", f"Duplicate signal '{sig_id}'", f"{ptr}/id")
        raw_samples = s_entry.get("samples")
        if not isinstance(raw_samples, list):
            raise SchemaViolation("field.array", "samples must be an array", f"{ptr}/samples")
        exp_cnt = dict_by_id[sig_id]["rawSampleCount"]
        if not isinstance(exp_cnt, int) or isinstance(exp_cnt, bool) or len(raw_samples) != exp_cnt:
            raise SchemaViolation("raw_count.mismatch", f"Sample count mismatch for '{sig_id}'", f"{ptr}/samples")

        parsed: list[tuple[float, str, float]] = []
        for p_idx, pt in enumerate(raw_samples):
            if not isinstance(pt, dict):
                raise SchemaViolation("field.object", "Sample must be object", f"{ptr}/samples/{p_idx}")
            t_v = pt.get("time")
            side = pt.get("side")
            val = pt.get("value")
            if not is_finite_number(t_v) or float(t_v) < 0.0:
                raise SchemaViolation("sample.time", "Invalid sample time", f"{ptr}/samples/{p_idx}/time")
            if not isinstance(side, str) or side not in VALID_SIDES:
                raise SchemaViolation("side.invalid", f"Invalid side {side!r}", f"{ptr}/samples/{p_idx}/side")
            if not is_finite_number(val):
                raise SchemaViolation("sample.value", "Invalid sample value", f"{ptr}/samples/{p_idx}/value")
            t_num = float(t_v)
            v_num = float(val)
            if parsed:
                pt_prev, ps_prev, _ = parsed[-1]
                if t_num < pt_prev:
                    raise SchemaViolation("time.non_monotonic", f"Non-monotonic time in '{sig_id}'")
                if t_num == pt_prev:
                    if not (ps_prev == "left" and side == "right"):
                        raise SchemaViolation("side.order", f"Invalid side order at t={t_num} in '{sig_id}'")
                else:
                    if ps_prev == "left" or side == "right":
                        raise SchemaViolation("side.unpaired", f"Unpaired side at t={t_num} in '{sig_id}'")
            elif side == "right":
                raise SchemaViolation("side.unpaired", f"Initial sample cannot be right in '{sig_id}'")
            parsed.append((t_num, side, v_num))
        if parsed and parsed[-1][1] == "left":
            raise SchemaViolation("side.unpaired", f"Trailing unpaired left sample in '{sig_id}'")
        signals_by_id[sig_id] = parsed

    if set(signals_by_id.keys()) != set(dict_by_id.keys()):
        raise SchemaViolation("signal.missing", "Signals missing from signals array")

    if metrics_override is not None:
        metrics_doc = load_json_file(metrics_override, "run.metrics_invalid")
        if not isinstance(metrics_doc, dict) or metrics_doc.get("schemaVersion") != "1.0":
            raise SchemaViolation("run.metrics_invalid", "metrics.json requires schemaVersion == '1.0'")
    else:
        win = doc.get("statisticalWindow")
        online = doc.get("onlineMetrics")
        if not isinstance(win, dict) or not isinstance(online, dict):
            raise SchemaViolation("field.required", "Missing statisticalWindow or onlineMetrics")
        metrics_doc = {
            "schemaVersion": "1.0",
            "statisticalWindow": win,
            "signals": online,
        }
    return dict_by_id, signals_by_id, metrics_doc


def rel_err(online_val: float, recalc_val: float) -> float:
    diff = abs(recalc_val - online_val)
    if abs(online_val) > 1e-15:
        return diff / abs(online_val)
    return 0.0 if diff <= 1e-15 else (diff / 1e-30)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Independent Stage A2 recalculation for run directories or raw exports."
    )
    parser.add_argument("target", help="Path to formal <run_dir> or *.raw.json")
    parser.add_argument("--metrics", default=None, help="Optional path to metrics.json override")
    parser.add_argument("--rms-rtol", type=float, default=1e-4, help="RMS relative tolerance (default: 1e-4)")
    parser.add_argument("--thd-rtol", type=float, default=1e-4, help="THD relative tolerance (default: 1e-4)")
    parser.add_argument("--energy-rtol", type=float, default=1e-4, help="Energy relative tolerance (default: 1e-4)")
    parser.add_argument("--energy-atol", type=float, default=1e-6, help="Energy absolute tolerance (default: 1e-6)")
    parser.add_argument("--json", action="store_true", help="Emit JSON report")
    args = parser.parse_args(argv)

    target_path = Path(args.target)
    metrics_override = Path(args.metrics) if args.metrics else None

    report: dict[str, Any] = {
        "ok": False,
        "target": str(target_path),
        "signals": {},
        "thd": {},
        "energy": None,
        "errors": [],
    }

    def emit(code: int) -> int:
        report["exitCode"] = code
        if args.json:
            print(json.dumps(report, indent=2))
        else:
            if code == EXIT_PASS:
                print(
                    f"[recalc_a2] PASS: {target_path} "
                    f"({len(report['signals'])} signals, {len(report['thd'])} thd)"
                )
            else:
                print(f"[recalc_a2] FAIL (exit={code}): {target_path}", file=sys.stderr)
                for err in report["errors"]:
                    print(f"  [{err['code']}] {err['message']}", file=sys.stderr)
        return code

    try:
        if target_path.is_dir():
            dict_by_id, signals_by_id, metrics_doc = load_run_directory_dataset(target_path, metrics_override)
        elif target_path.is_file():
            dict_by_id, signals_by_id, metrics_doc = load_raw_json_dataset(target_path, metrics_override)
        else:
            raise SchemaViolation("io.not_found", f"Target does not exist: {target_path}")
    except SchemaViolation as exc:
        report["errors"].append({"code": exc.code, "pointer": exc.pointer, "message": exc.message})
        return emit(EXIT_SCHEMA_ERROR)

    metric_failed = False

    # 1. Variable-timestep signal metrics
    sig_metrics_online = metrics_doc.get("signals", {})
    if not isinstance(sig_metrics_online, dict):
        report["errors"].append({"code": "run.metrics_invalid", "message": "metrics.signals must be an object"})
        return emit(EXIT_SCHEMA_ERROR)

    if sig_metrics_online:
        win = metrics_doc.get("statisticalWindow")
        if not isinstance(win, dict) or not is_finite_number(win.get("startTime")) or not is_finite_number(win.get("endTime")):
            report["errors"].append({"code": "window.invalid", "message": "Missing or invalid statisticalWindow in metrics"})
            return emit(EXIT_SCHEMA_ERROR)
        w_start = float(win["startTime"])
        w_end = float(win["endTime"])

        for sig_id, online_entry in sig_metrics_online.items():
            if sig_id not in dict_by_id or not isinstance(online_entry, dict):
                report["errors"].append({"code": "run.metrics_invalid", "message": f"Invalid/unknown signal '{sig_id}' in metrics"})
                return emit(EXIT_SCHEMA_ERROR)
            try:
                recalc = compute_signal_metrics(sig_id, dict_by_id[sig_id]["kind"], signals_by_id[sig_id], w_start, w_end)
            except SchemaViolation as exc:
                report["errors"].append({"code": exc.code, "pointer": exc.pointer, "message": exc.message})
                return emit(EXIT_SCHEMA_ERROR)

            for req_field in ("mean", "rms", "min", "max"):
                if not is_finite_number(online_entry.get(req_field)):
                    report["errors"].append({"code": "run.metrics_invalid", "message": f"Invalid online {req_field} for '{sig_id}'"})
                    return emit(EXIT_SCHEMA_ERROR)

            online_rms = float(online_entry["rms"])
            rms_rel = rel_err(online_rms, recalc["rms"])
            if rms_rel > args.rms_rtol:
                metric_failed = True
                report["errors"].append({
                    "code": "metric.rms_exceeded",
                    "message": (
                        f"Signal '{sig_id}' RMS relDiff={rms_rel:.3e} > rtol={args.rms_rtol:.3e} "
                        f"(online={online_rms:.12g}, recalc={recalc['rms']:.12g})"
                    ),
                })

            for field in ("mean", "min", "max"):
                ov = float(online_entry[field])
                rv = float(recalc[field])
                tol = 1e-9 + args.rms_rtol * abs(ov)
                if abs(rv - ov) > tol:
                    metric_failed = True
                    report["errors"].append({
                        "code": f"metric.{field}_exceeded",
                        "message": (
                            f"Signal '{sig_id}' {field} diff={abs(rv - ov):.3e} > tol={tol:.3e} "
                            f"(online={ov:.12g}, recalc={rv:.12g})"
                        ),
                    })

            report["signals"][sig_id] = {
                "unit": dict_by_id[sig_id]["unit"],
                "online": online_entry,
                "recalculated": recalc,
                "rmsRelDiff": rms_rel,
            }

    # 2. THD verification
    thd_online_map = metrics_doc.get("thd", {})
    if thd_online_map is not None:
        if not isinstance(thd_online_map, dict):
            report["errors"].append({"code": "run.metrics_invalid", "message": "metrics.thd must be an object"})
            return emit(EXIT_SCHEMA_ERROR)
        for sig_id, thd_online in thd_online_map.items():
            if sig_id not in dict_by_id or not isinstance(thd_online, dict):
                report["errors"].append({"code": "run.metrics_invalid", "message": f"Invalid/unknown THD signal '{sig_id}'"})
                return emit(EXIT_SCHEMA_ERROR)
            for req in ("fundamentalHz", "cycleCount", "minHarmonic", "maxHarmonic", "fundamentalRms", "thdRatio"):
                if req not in thd_online or not is_finite_number(thd_online[req]):
                    report["errors"].append({"code": "run.metrics_invalid", "message": f"Missing/invalid THD field '{req}' for '{sig_id}'"})
                    return emit(EXIT_SCHEMA_ERROR)
            try:
                recalc_thd = compute_thd(sig_id, dict_by_id[sig_id]["kind"], signals_by_id[sig_id], thd_online)
            except SchemaViolation as exc:
                report["errors"].append({"code": exc.code, "pointer": exc.pointer, "message": exc.message})
                return emit(EXIT_SCHEMA_ERROR)

            on_thd = float(thd_online["thdRatio"])
            rc_thd = float(recalc_thd["thdRatio"])
            thd_tol = 1e-12 + args.thd_rtol * abs(on_thd)
            if abs(rc_thd - on_thd) > thd_tol:
                metric_failed = True
                report["errors"].append({
                    "code": "metric.thd_exceeded",
                    "message": (
                        f"Signal '{sig_id}' thdRatio diff={abs(rc_thd - on_thd):.3e} > tol={thd_tol:.3e} "
                        f"(online={on_thd:.12g}, recalc={rc_thd:.12g})"
                    ),
                })

            on_fund = float(thd_online["fundamentalRms"])
            rc_fund = float(recalc_thd["fundamentalRms"])
            fund_rel = rel_err(on_fund, rc_fund)
            if fund_rel > args.rms_rtol:
                metric_failed = True
                report["errors"].append({
                    "code": "metric.thd_fundamental_exceeded",
                    "message": f"Signal '{sig_id}' fundamentalRms relDiff={fund_rel:.3e} > rtol={args.rms_rtol:.3e}",
                })

            report["thd"][sig_id] = {
                "online": thd_online,
                "recalculated": recalc_thd,
                "thdAbsDiff": abs(rc_thd - on_thd),
                "fundamentalRmsRelDiff": fund_rel,
            }

    # 3. Energy breakdown verification
    energy_online = metrics_doc.get("energy")
    if energy_online is not None:
        if not isinstance(energy_online, dict):
            report["errors"].append({"code": "run.metrics_invalid", "message": "metrics.energy must be an object"})
            return emit(EXIT_SCHEMA_ERROR)
        cfg = energy_online.get("config")
        if not isinstance(cfg, dict):
            report["errors"].append({"code": "run.metrics_invalid", "message": "metrics.energy.config is required for recalculation"})
            return emit(EXIT_SCHEMA_ERROR)
        try:
            recalc_energy = compute_energy_breakdown(dict_by_id, signals_by_id, cfg)
        except SchemaViolation as exc:
            report["errors"].append({"code": exc.code, "pointer": exc.pointer, "message": exc.message})
            return emit(EXIT_SCHEMA_ERROR)

        for field in (
            "inputEnergyJ", "outputEnergyJ", "explicitLossEnergyJ",
            "storedEnergyStartJ", "storedEnergyEndJ", "deltaStoredEnergyJ",
            "balanceResidualJ", "efficiency",
        ):
            ov = energy_online.get(field)
            if not is_finite_number(ov):
                report["errors"].append({"code": "run.metrics_invalid", "message": f"Missing/invalid energy.{field}"})
                return emit(EXIT_SCHEMA_ERROR)
            ov_f = float(ov)
            rv_f = float(recalc_energy[field])
            tol = args.energy_atol + args.energy_rtol * abs(ov_f)
            if abs(rv_f - ov_f) > tol:
                metric_failed = True
                report["errors"].append({
                    "code": "metric.energy_exceeded",
                    "message": (
                        f"Energy {field} diff={abs(rv_f - ov_f):.3e} > tol={tol:.3e} "
                        f"(online={ov_f:.12g}, recalc={rv_f:.12g})"
                    ),
                })

        report["energy"] = {
            "online": energy_online,
            "recalculated": recalc_energy,
        }

    if metric_failed:
        return emit(EXIT_METRIC_ERROR)

    report["ok"] = True
    return emit(EXIT_PASS)


if __name__ == "__main__":
    sys.exit(main())
