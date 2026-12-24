#!/usr/bin/env python3
"""Independent V01 raw waveform recalculation and validation script (Python stdlib only)."""

from __future__ import annotations

import argparse
import bisect
import json
import math
from pathlib import Path
import sys
from typing import Any


EXIT_PASS = 0
EXIT_SCHEMA_ERROR = 2
EXIT_METRIC_ERROR = 3

CANONICAL_SI_UNITS = {
    "1",
    "m",
    "kg",
    "s",
    "A",
    "K",
    "mol",
    "cd",
    "rad",
    "sr",
    "Hz",
    "N",
    "Pa",
    "J",
    "W",
    "C",
    "V",
    "F",
    "ohm",
    "S",
    "Wb",
    "T",
    "H",
    "°C",
    "lm",
    "lx",
    "Bq",
    "Gy",
    "Sv",
    "kat",
    "rad/s",
    "m/s",
    "N*m",
}

VALID_QUANTITIES = {
    "voltage",
    "current",
    "dimensionless",
    "power",
    "energy",
    "frequency",
    "time",
    "logic",
    "register",
    "other",
}

VALID_KINDS = {"analog", "discrete", "register"}
VALID_SIDES = {"continuous", "left", "right"}


class SchemaViolation(Exception):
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


def compute_signal_metrics(
    sig_id: str,
    kind: str,
    samples: list[tuple[float, str, float]],
    t_start: float,
    t_end: float,
) -> dict[str, Any]:
    if not samples:
        raise SchemaViolation("samples.empty", f"Signal '{sig_id}' has no samples")
    if not (math.isfinite(t_start) and math.isfinite(t_end) and t_end > t_start):
        raise SchemaViolation(
            "window.invalid",
            "statisticalWindow requires finite startTime < endTime",
            "/statisticalWindow",
        )
    if t_start < samples[0][0] or t_end > samples[-1][0]:
        raise SchemaViolation(
            "window.out_of_range",
            f"statisticalWindow [{t_start}, {t_end}] falls outside signal '{sig_id}' domain "
            f"[{samples[0][0]}, {samples[-1][0]}]",
            "/statisticalWindow",
        )

    is_analog = kind == "analog"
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

    span = t_end - t_start
    mean = math.fsum(terms_y) / span
    rms = math.sqrt(max(0.0, math.fsum(terms_y2) / span))
    return {
        "sampleCount": len(sliced),
        "mean": mean,
        "rms": rms,
        "min": min_v,
        "max": max_v,
    }


def compute_analytical_rc(
    t0: float, t1: float, params: dict[str, Any]
) -> tuple[float, float]:
    v0 = float(params.get("v0", 1.0))
    if "tau" in params:
        tau = float(params["tau"])
    elif "r" in params and "c" in params:
        tau = float(params["r"]) * float(params["c"])
    else:
        tau = 0.001
    span = t1 - t0
    if tau <= 0.0 or span <= 0.0:
        raise SchemaViolation("analytical.invalid_params", "Invalid RC analytical parameters")
    e0 = math.exp(-t0 / tau)
    e1 = math.exp(-t1 / tau)
    mean = (v0 * tau / span) * (e0 - e1)
    rms = math.sqrt(max(0.0, (v0 * v0 * tau / (2.0 * span)) * (e0 * e0 - e1 * e1)))
    return mean, rms


def compute_analytical_rl(
    t0: float, t1: float, params: dict[str, Any]
) -> tuple[float, float]:
    vs = float(params.get("vs", 10.0))
    r = float(params.get("r", 10.0))
    i0 = float(params.get("i0", 0.0))
    if "tau" in params:
        tau = float(params["tau"])
    elif "l" in params:
        tau = float(params["l"]) / r
    else:
        tau = 0.001
    span = t1 - t0
    if r <= 0.0 or tau <= 0.0 or span <= 0.0:
        raise SchemaViolation("analytical.invalid_params", "Invalid RL analytical parameters")
    i_inf = vs / r
    a = i_inf
    b = i0 - i_inf
    e0 = math.exp(-t0 / tau)
    e1 = math.exp(-t1 / tau)
    int_i = a * span - b * tau * (e1 - e0)
    int_i2 = (
        a * a * span
        - 2.0 * a * b * tau * (e1 - e0)
        - 0.5 * b * b * tau * (e1 * e1 - e0 * e0)
    )
    mean = int_i / span
    rms = math.sqrt(max(0.0, int_i2 / span))
    return mean, rms


def validate_and_parse(doc: Any) -> dict[str, Any]:
    if not isinstance(doc, dict):
        raise SchemaViolation("schema.root", "Exported payload must be a JSON object")

    if doc.get("schemaVersion") != "1.0":
        raise SchemaViolation(
            "schema.version",
            f"Unsupported or missing schemaVersion {doc.get('schemaVersion')!r} (expected '1.0')",
            "/schemaVersion",
        )

    if doc.get("exportType") != "raw_uncompressed":
        raise SchemaViolation(
            "export.not_raw",
            f"Expected exportType 'raw_uncompressed', got {doc.get('exportType')!r}",
            "/exportType",
        )

    ts = doc.get("timescale")
    if not isinstance(ts, dict):
        raise SchemaViolation("field.required", "Missing object 'timescale'", "/timescale")
    if ts.get("timeUnit") != "s":
        raise SchemaViolation(
            "timescale.unit",
            f"Expected timescale.timeUnit == 's', got {ts.get('timeUnit')!r}",
            "/timescale/timeUnit",
        )
    if not is_finite_number(ts.get("tickSeconds")) or float(ts["tickSeconds"]) <= 0.0:
        raise SchemaViolation(
            "timescale.tick",
            "timescale.tickSeconds must be finite and > 0",
            "/timescale/tickSeconds",
        )

    win = doc.get("statisticalWindow")
    if not isinstance(win, dict):
        raise SchemaViolation(
            "field.required", "Missing object 'statisticalWindow'", "/statisticalWindow"
        )
    if not is_finite_number(win.get("startTime")) or not is_finite_number(win.get("endTime")):
        raise SchemaViolation(
            "window.invalid",
            "statisticalWindow startTime and endTime must be finite numbers",
            "/statisticalWindow",
        )
    win_start = float(win["startTime"])
    win_end = float(win["endTime"])
    if win_end <= win_start:
        raise SchemaViolation(
            "window.invalid",
            f"statisticalWindow endTime ({win_end}) must be > startTime ({win_start})",
            "/statisticalWindow",
        )

    sig_dict = doc.get("signalDictionary")
    if not isinstance(sig_dict, list) or not sig_dict:
        raise SchemaViolation(
            "field.required",
            "signalDictionary must be a non-empty array",
            "/signalDictionary",
        )

    raw_signals = doc.get("signals")
    if not isinstance(raw_signals, list) or not raw_signals:
        raise SchemaViolation("field.required", "signals must be a non-empty array", "/signals")

    dict_by_id: dict[str, dict[str, Any]] = {}
    for idx, entry in enumerate(sig_dict):
        ptr = f"/signalDictionary/{idx}"
        if not isinstance(entry, dict):
            raise SchemaViolation("field.object", "signalDictionary entry must be object", ptr)
        sig_id = entry.get("id")
        if not isinstance(sig_id, str) or not sig_id:
            raise SchemaViolation("field.required", "Missing signalDictionary.id", f"{ptr}/id")
        if sig_id in dict_by_id:
            raise SchemaViolation("signal.duplicate", f"Duplicate signal id '{sig_id}'", f"{ptr}/id")

        quantity = entry.get("quantity")
        if not isinstance(quantity, str) or quantity not in VALID_QUANTITIES:
            raise SchemaViolation(
                "quantity.invalid",
                f"Invalid signal quantity {quantity!r} for '{sig_id}'",
                f"{ptr}/quantity",
            )

        raw_unit = entry.get("unit")
        if not isinstance(raw_unit, str) or not raw_unit:
            raise SchemaViolation("unit.invalid", f"Missing unit for '{sig_id}'", f"{ptr}/unit")
        unit = normalize_si_unit(raw_unit)
        if unit not in CANONICAL_SI_UNITS:
            raise SchemaViolation(
                "unit.invalid",
                f"Non-SI or unknown unit {raw_unit!r} for '{sig_id}'",
                f"{ptr}/unit",
            )
        if not is_quantity_unit_compatible(quantity, unit):
            raise SchemaViolation(
                "unit.mismatch",
                f"Unit '{unit}' is incompatible with quantity '{quantity}' for '{sig_id}'",
                f"{ptr}/unit",
            )

        kind = entry.get("kind")
        if not isinstance(kind, str) or kind not in VALID_KINDS:
            raise SchemaViolation(
                "kind.invalid",
                f"Invalid signal kind {kind!r} for '{sig_id}'",
                f"{ptr}/kind",
            )

        raw_count = entry.get("rawSampleCount")
        if not isinstance(raw_count, int) or isinstance(raw_count, bool) or raw_count <= 0:
            raise SchemaViolation(
                "raw_count.invalid",
                f"rawSampleCount must be positive int for '{sig_id}'",
                f"{ptr}/rawSampleCount",
            )

        dict_by_id[sig_id] = {
            "id": sig_id,
            "quantity": quantity,
            "unit": unit,
            "kind": kind,
            "rawSampleCount": raw_count,
        }

    signals_by_id: dict[str, list[tuple[float, str, float]]] = {}
    for s_idx, s_entry in enumerate(raw_signals):
        ptr = f"/signals/{s_idx}"
        if not isinstance(s_entry, dict):
            raise SchemaViolation("field.object", "Signal entry must be object", ptr)
        sig_id = s_entry.get("id")
        if not isinstance(sig_id, str) or sig_id not in dict_by_id:
            raise SchemaViolation(
                "signal.dictionary_mismatch",
                f"Signal id {sig_id!r} missing from signalDictionary",
                f"{ptr}/id",
            )
        if sig_id in signals_by_id:
            raise SchemaViolation(
                "signal.duplicate", f"Duplicate signal entry '{sig_id}' in signals", f"{ptr}/id"
            )

        raw_samples = s_entry.get("samples")
        if not isinstance(raw_samples, list):
            raise SchemaViolation(
                "field.array", f"samples for '{sig_id}' must be an array", f"{ptr}/samples"
            )

        expected_count = dict_by_id[sig_id]["rawSampleCount"]
        if len(raw_samples) != expected_count:
            raise SchemaViolation(
                "raw_count.mismatch",
                f"Signal '{sig_id}' len(samples)={len(raw_samples)} != rawSampleCount={expected_count}",
                f"{ptr}/samples",
            )

        parsed_samples: list[tuple[float, str, float]] = []
        for p_idx, pt in enumerate(raw_samples):
            p_ptr = f"{ptr}/samples/{p_idx}"
            if not isinstance(pt, dict):
                raise SchemaViolation("field.object", "Sample must be an object", p_ptr)
            t_val = pt.get("time")
            side = pt.get("side")
            val = pt.get("value")
            if not is_finite_number(t_val):
                raise SchemaViolation("sample.time", "Sample time must be finite number", f"{p_ptr}/time")
            t_num = float(t_val)
            if t_num < 0.0:
                raise SchemaViolation("sample.time", "Sample time must be >= 0", f"{p_ptr}/time")
            if not isinstance(side, str) or side not in VALID_SIDES:
                raise SchemaViolation(
                    "side.invalid",
                    f"Invalid sample side {side!r} (expected continuous|left|right)",
                    f"{p_ptr}/side",
                )
            if not is_finite_number(val):
                raise SchemaViolation(
                    "sample.value", "Sample value must be finite number", f"{p_ptr}/value"
                )
            v_num = float(val)

            if p_idx > 0:
                prev_t, prev_side, _ = parsed_samples[-1]
                if t_num < prev_t:
                    raise SchemaViolation(
                        "time.non_monotonic",
                        f"Signal '{sig_id}' timestamp decreased ({t_num} < {prev_t})",
                        f"{p_ptr}/time",
                    )
                if t_num == prev_t:
                    if prev_side == side:
                        raise SchemaViolation(
                            "side.duplicate",
                            f"Duplicate side '{side}' at t={t_num} in signal '{sig_id}'",
                            f"{p_ptr}/side",
                        )
                    if not (prev_side == "left" and side == "right"):
                        raise SchemaViolation(
                            "side.order",
                            f"Invalid side order '{prev_side}' -> '{side}' at t={t_num} in '{sig_id}'",
                            f"{p_ptr}/side",
                        )
                else:
                    if prev_side == "left":
                        raise SchemaViolation(
                            "side.unpaired",
                            f"Unpaired 'left' sample at t={prev_t} in signal '{sig_id}'",
                            f"{ptr}/samples/{p_idx - 1}/side",
                        )
                    if side == "right":
                        raise SchemaViolation(
                            "side.unpaired",
                            f"Unpaired 'right' sample at t={t_num} in signal '{sig_id}'",
                            f"{p_ptr}/side",
                        )
            else:
                if side == "right":
                    raise SchemaViolation(
                        "side.unpaired",
                        f"Initial sample cannot have side 'right' in signal '{sig_id}'",
                        f"{p_ptr}/side",
                    )

            parsed_samples.append((t_num, side, v_num))

        if parsed_samples and parsed_samples[-1][1] == "left":
            raise SchemaViolation(
                "side.unpaired",
                f"Trailing unpaired 'left' sample in signal '{sig_id}'",
                f"{ptr}/samples/{len(parsed_samples) - 1}/side",
            )

        signals_by_id[sig_id] = parsed_samples

    if set(signals_by_id.keys()) != set(dict_by_id.keys()):
        missing = sorted(set(dict_by_id.keys()) - set(signals_by_id.keys()))
        raise SchemaViolation(
            "signal.missing",
            f"Signals listed in signalDictionary missing from signals array: {missing}",
            "/signals",
        )

    online_metrics = doc.get("onlineMetrics")
    if not isinstance(online_metrics, dict):
        raise SchemaViolation(
            "field.required", "Missing object 'onlineMetrics'", "/onlineMetrics"
        )

    return {
        "fixtureId": doc.get("fixtureId", ""),
        "windowStart": win_start,
        "windowEnd": win_end,
        "dictById": dict_by_id,
        "signalsById": signals_by_id,
        "onlineMetrics": online_metrics,
        "analyticalReference": doc.get("analyticalReference"),
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Independent V01 variable-timestep recalculation for raw_uncompressed exports."
    )
    parser.add_argument("exported_raw", help="Path to exported *.raw.json file")
    parser.add_argument("--rtol", type=float, default=1e-5, help="Relative tolerance (default: 1e-5)")
    parser.add_argument("--v-atol", type=float, default=1e-6, help="Voltage absolute tolerance (default: 1e-6 V)")
    parser.add_argument("--i-atol", type=float, default=1e-6, help="Current absolute tolerance (default: 1e-6 A)")
    parser.add_argument(
        "--analytical",
        choices=("rc", "rl"),
        default=None,
        help="Optional explicit V01 analytical benchmark check (rc or rl)",
    )
    parser.add_argument("--json", action="store_true", help="Emit JSON report")

    args = parser.parse_args(argv)
    input_path = Path(args.exported_raw)

    report: dict[str, Any] = {
        "ok": False,
        "file": str(input_path),
        "signals": {},
        "analyticalChecks": [],
        "errors": [],
    }

    def emit(exit_code: int) -> int:
        report["exitCode"] = exit_code
        if args.json:
            print(json.dumps(report, indent=2))
        else:
            if exit_code == EXIT_PASS:
                print(
                    f"[recalc_v01] PASS: {input_path} "
                    f"({len(report['signals'])} signals, "
                    f"{len(report['analyticalChecks'])} analytical checks)"
                )
                for sid, info in report["signals"].items():
                    r = info["recalculated"]
                    print(
                        f"  {sid} [{info['unit']}]: count={r['sampleCount']}, "
                        f"mean={r['mean']:.12g}, rms={r['rms']:.12g}, "
                        f"min={r['min']:.12g}, max={r['max']:.12g}"
                    )
            else:
                print(f"[recalc_v01] FAIL (exit={exit_code}): {input_path}", file=sys.stderr)
                for err in report["errors"]:
                    print(f"  [{err['code']}] {err['message']}", file=sys.stderr)
        return exit_code

    try:
        raw_text = input_path.read_text(encoding="utf-8")
        doc = json.loads(raw_text)
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        report["errors"].append({"code": "io.parse_error", "message": str(exc)})
        return emit(EXIT_SCHEMA_ERROR)

    try:
        parsed = validate_and_parse(doc)
    except SchemaViolation as exc:
        report["errors"].append(
            {"code": exc.code, "pointer": exc.pointer, "message": exc.message}
        )
        return emit(EXIT_SCHEMA_ERROR)

    win_start: float = parsed["windowStart"]
    win_end: float = parsed["windowEnd"]
    dict_by_id: dict[str, dict[str, Any]] = parsed["dictById"]
    signals_by_id: dict[str, list[tuple[float, str, float]]] = parsed["signalsById"]
    online_metrics: dict[str, Any] = parsed["onlineMetrics"]

    recalculated_by_id: dict[str, dict[str, Any]] = {}
    metric_failed = False

    for sig_id, meta in dict_by_id.items():
        try:
            recalc = compute_signal_metrics(
                sig_id, meta["kind"], signals_by_id[sig_id], win_start, win_end
            )
        except SchemaViolation as exc:
            report["errors"].append(
                {"code": exc.code, "pointer": exc.pointer, "message": exc.message}
            )
            return emit(EXIT_SCHEMA_ERROR)

        recalculated_by_id[sig_id] = recalc
        online = online_metrics.get(sig_id)
        if not isinstance(online, dict):
            report["errors"].append(
                {
                    "code": "online_metrics.missing",
                    "message": f"Missing onlineMetrics entry for signal '{sig_id}'",
                }
            )
            return emit(EXIT_SCHEMA_ERROR)

        diffs: dict[str, float] = {}
        if online.get("sampleCount") != recalc["sampleCount"]:
            metric_failed = True
            report["errors"].append(
                {
                    "code": "metric.sample_count_mismatch",
                    "message": (
                        f"Signal '{sig_id}' sampleCount mismatch: "
                        f"recalc={recalc['sampleCount']} vs online={online.get('sampleCount')}"
                    ),
                }
            )

        for field in ("mean", "rms", "min", "max"):
            ov = online.get(field)
            if not is_finite_number(ov):
                report["errors"].append(
                    {
                        "code": "online_metrics.invalid",
                        "message": f"Invalid onlineMetrics.{field} for '{sig_id}'",
                    }
                )
                return emit(EXIT_SCHEMA_ERROR)
            ov_f = float(ov)
            rv_f = float(recalc[field])
            err = abs(rv_f - ov_f)
            tol = 1e-12 + 1e-12 * abs(ov_f)
            diffs[field] = err
            if err > tol:
                metric_failed = True
                report["errors"].append(
                    {
                        "code": "metric.online_mismatch",
                        "message": (
                            f"Signal '{sig_id}' {field} mismatch: recalc={rv_f:.15g} "
                            f"vs online={ov_f:.15g} (err={err:.3e} > tol={tol:.3e})"
                        ),
                    }
                )

        report["signals"][sig_id] = {
            "unit": meta["unit"],
            "kind": meta["kind"],
            "rawSampleCount": meta["rawSampleCount"],
            "recalculated": recalc,
            "onlineDiff": diffs,
        }

    # Analytical V01 checks
    ar = parsed["analyticalReference"]
    curve_type: str | None = None
    ar_params: dict[str, Any] = {}
    ar_start = win_start
    ar_end = win_end
    expected_mean_map: dict[str, float] = {}
    expected_rms_map: dict[str, float] = {}

    if args.analytical == "rc":
        curve_type = "rc_discharge"
    elif args.analytical == "rl":
        curve_type = "rl_step"

    if isinstance(ar, dict):
        if curve_type is None and isinstance(ar.get("curveType"), str):
            curve_type = ar["curveType"]
        if isinstance(ar.get("params"), dict):
            ar_params = ar["params"]
        if is_finite_number(ar.get("windowStart")):
            ar_start = float(ar["windowStart"])
        if is_finite_number(ar.get("windowEnd")):
            ar_end = float(ar["windowEnd"])
        if isinstance(ar.get("expectedMean"), dict):
            expected_mean_map = {
                k: float(v) for k, v in ar["expectedMean"].items() if is_finite_number(v)
            }
        if isinstance(ar.get("expectedRms"), dict):
            expected_rms_map = {
                k: float(v) for k, v in ar["expectedRms"].items() if is_finite_number(v)
            }

    def unit_atol(unit: str) -> float:
        if unit == "V":
            return args.v_atol
        if unit == "A":
            return args.i_atol
        return 1e-9

    if curve_type in ("rc_discharge", "rl_step"):
        target_ids = sorted(set(expected_mean_map.keys()) | set(expected_rms_map.keys()))
        if not target_ids:
            default_id = "v_c" if curve_type == "rc_discharge" else "i_l"
            target_ids = [default_id]

        for sig_id in target_ids:
            if sig_id not in signals_by_id:
                metric_failed = True
                report["errors"].append(
                    {
                        "code": "analytical.signal_missing",
                        "message": f"Analytical reference signal '{sig_id}' not found in dataset",
                    }
                )
                continue

            try:
                if curve_type == "rc_discharge":
                    ana_mean, ana_rms = compute_analytical_rc(ar_start, ar_end, ar_params)
                else:
                    ana_mean, ana_rms = compute_analytical_rl(ar_start, ar_end, ar_params)
            except SchemaViolation as exc:
                report["errors"].append({"code": exc.code, "message": exc.message})
                return emit(EXIT_SCHEMA_ERROR)

            # Evaluate metrics on [ar_start, ar_end] if different from statisticalWindow
            if ar_start != win_start or ar_end != win_end:
                eval_metrics = compute_signal_metrics(
                    sig_id, dict_by_id[sig_id]["kind"], signals_by_id[sig_id], ar_start, ar_end
                )
            else:
                eval_metrics = recalculated_by_id[sig_id]

            unit = dict_by_id[sig_id]["unit"]
            atol = unit_atol(unit)
            mean_tol = atol + args.rtol * abs(ana_mean)
            rms_tol = atol + args.rtol * abs(ana_rms)
            mean_err = abs(eval_metrics["mean"] - ana_mean)
            rms_err = abs(eval_metrics["rms"] - ana_rms)

            check_entry: dict[str, Any] = {
                "signalId": sig_id,
                "curveType": curve_type,
                "unit": unit,
                "analyticalMean": ana_mean,
                "recalculatedMean": eval_metrics["mean"],
                "meanError": mean_err,
                "meanTolerance": mean_tol,
                "analyticalRms": ana_rms,
                "recalculatedRms": eval_metrics["rms"],
                "rmsError": rms_err,
                "rmsTolerance": rms_tol,
            }

            if mean_err > mean_tol:
                metric_failed = True
                report["errors"].append(
                    {
                        "code": "v01.mean_exceeded",
                        "message": (
                            f"Signal '{sig_id}' V01 mean error {mean_err:.3e} > tol {mean_tol:.3e} "
                            f"(recalc={eval_metrics['mean']:.12g}, analytical={ana_mean:.12g})"
                        ),
                    }
                )
            if rms_err > rms_tol:
                metric_failed = True
                report["errors"].append(
                    {
                        "code": "v01.rms_exceeded",
                        "message": (
                            f"Signal '{sig_id}' V01 rms error {rms_err:.3e} > tol {rms_tol:.3e} "
                            f"(recalc={eval_metrics['rms']:.12g}, analytical={ana_rms:.12g})"
                        ),
                    }
                )

            if sig_id in expected_mean_map:
                exp_m = expected_mean_map[sig_id]
                exp_m_err = abs(eval_metrics["mean"] - exp_m)
                exp_m_tol = atol + args.rtol * abs(exp_m)
                if exp_m_err > exp_m_tol:
                    metric_failed = True
                    report["errors"].append(
                        {
                            "code": "v01.expected_mean_exceeded",
                            "message": (
                                f"Signal '{sig_id}' expectedMean error {exp_m_err:.3e} > tol {exp_m_tol:.3e}"
                            ),
                        }
                    )
            if sig_id in expected_rms_map:
                exp_r = expected_rms_map[sig_id]
                exp_r_err = abs(eval_metrics["rms"] - exp_r)
                exp_r_tol = atol + args.rtol * abs(exp_r)
                if exp_r_err > exp_r_tol:
                    metric_failed = True
                    report["errors"].append(
                        {
                            "code": "v01.expected_rms_exceeded",
                            "message": (
                                f"Signal '{sig_id}' expectedRms error {exp_r_err:.3e} > tol {exp_r_tol:.3e}"
                            ),
                        }
                    )

            report["analyticalChecks"].append(check_entry)

    if metric_failed:
        return emit(EXIT_METRIC_ERROR)

    report["ok"] = True
    return emit(EXIT_PASS)


if __name__ == "__main__":
    sys.exit(main())
