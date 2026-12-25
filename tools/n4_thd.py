#!/usr/bin/env python3
"""Recalculate V10 line-current THD from a steady-snapshot CSV (stdlib only).

The exporter establishes steady state. Supply only its 10-cycle measurement
window, including both endpoints, not the cold start or a display preview.
"""

import argparse
import csv
import json
import math
from pathlib import Path
import sys

if __package__:
    from .recalc_a2 import compute_thd
else:
    from recalc_a2 import compute_thd


FUNDAMENTAL_HZ = 50.0
CYCLES = 10
MAX_HARMONIC = 40
COLUMNS = {"time_s", "line_v", "current_a", "bus_v", "polarity", "transfer"}


def analyze(path: Path) -> dict:
    """Return the same fields as Rust ThdResult, in seconds and amperes."""
    samples = []
    max_step = 0.0
    with path.open(encoding="utf-8-sig", newline="") as stream:
        rows = csv.reader(stream, strict=True)
        header = next(rows, [])
        if len(header) != len(COLUMNS) or set(header) != COLUMNS:
            raise ValueError("expected N4 CSV columns: " + ", ".join(sorted(COLUMNS)))
        ti, ii = header.index("time_s"), header.index("current_a")
        for row in rows:
            if len(row) != len(header):
                raise ValueError(f"row {rows.line_num}: invalid column count")
            try:
                t, current = float(row[ti]), float(row[ii])
            except ValueError as exc:
                raise ValueError(f"row {rows.line_num}: invalid time_s or current_a") from exc
            if not math.isfinite(t) or not math.isfinite(current):
                raise ValueError(f"row {rows.line_num}: non-finite time_s or current_a")
            if samples:
                dt = t - samples[-1][0]
                if dt <= 0:
                    raise ValueError(f"row {rows.line_num}: time_s must be strictly increasing")
                max_step = max(max_step, dt)
            samples.append((t, "continuous", current))

    if len(samples) < 2:
        raise ValueError("missing steady window endpoints")
    start, end = samples[0][0], samples[-1][0]
    # Match the Rust THD boundary slack for absolute timestamps. Do not
    # silently choose a 200 ms subwindow out of a longer recording.
    if abs(end - (start + CYCLES / FUNDAMENTAL_HZ)) > 1e-13 * max(1.0, abs(end)):
        raise ValueError("expected exactly 10 steady 50 Hz cycles (0.2 s)")
    # An intact 50 kHz switching trace has much finer steps than this.
    # Do not interpolate a missing section across half a 2 kHz period.
    if max_step >= 0.5 / (FUNDAMENTAL_HZ * MAX_HARMONIC):
        raise ValueError("sample gap too large for the 40th harmonic")

    # A2 integrates the piecewise-linear current over each cell before the
    # DFT. Its automatic rate gives 400 cells per cycle for this V10 band.
    result = compute_thd("current_a", "analog", samples, {
        "fundamentalHz": FUNDAMENTAL_HZ,
        "steadyStartTime": start,
        "cycleCount": CYCLES,
        "minHarmonic": 2,
        "maxHarmonic": MAX_HARMONIC,
        "antialiasStrategy": "cell_average_boxcar",
        "resampleRateHz": 0.0,
    })
    if not math.isfinite(result["thdPercent"]):
        raise ValueError("non-finite THD")
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", type=Path, help="N4 steady-snapshot waveform")
    args = parser.parse_args()
    try:
        print(json.dumps(analyze(args.csv), indent=2, allow_nan=False))
    except (OSError, ValueError, ArithmeticError, csv.Error) as exc:
        print(json.dumps({"error": str(exc)}), file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
