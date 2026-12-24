"""Read-only V05 check: python verify.py RUN_DIR  (or --self-test).

Replay just the recorded gate, never the recorded storage state or controller.
The constants below deliberately pin acceptance/buck.ddec and its model.json.
All times are seconds; the state is (output volts, inductor amps).
"""

import json
import math
import sys
from functools import lru_cache
from pathlib import Path


DT, END, STEP, WINDOW = 1e-7, 200_000, 50_000, 10_000
VIN, L, C = 24.0, 100e-6, 220e-6
RON, GOFF, VF, RD = 0.01, 1e-9, 0.7, 0.01
INITIAL = (12.0, 1.0)
TRAJECTORY_LIMIT, RMS_LIMIT = 0.005, 0.0001

# With Q1 off, iL = Goff*(Vin-vsw) + (-Vf-vsw)/Rd until iD = 0.
RELEASE = GOFF * (VIN + VF)
FREE_R = 1 / (GOFF + 1 / RD)
FREE_E = FREE_R * (GOFF * VIN - VF / RD)


@lru_cache(maxsize=32)
def transition(load, high, dt):
    """Exact affine flow with vsw = E - r*i. Return equilibrium and exp(A*dt)."""
    e, r = (VIN, RON) if high else (FREE_E, FREE_R)
    i0 = e / (load + r)
    a, b, c, d = -1 / (load * C), 1 / C, -1 / L, -r / L
    alpha = (a + d) / 2
    omega = math.sqrt(a * d - b * c - alpha * alpha)
    decay = math.exp(alpha * dt)
    p = decay * math.cos(omega * dt)
    q = decay * math.sin(omega * dt) / omega
    return load * i0, i0, p + (a - alpha) * q, b * q, c * q, p + (d - alpha) * q


def conducting(state, load, high, dt):
    v0, i0, a, b, c, d = transition(load, high, dt)
    v, i = state[0] - v0, state[1] - i0
    return v0 + a * v + b * i, i0 + c * v + d * i


def discontinuous(state, load, dt):
    """Both devices off: retain Q1 leakage instead of clamping iL to zero."""
    r = 1 / GOFF
    i0 = VIN / (load + r)
    a, d = -1 / (load * C), -r / L
    det = a * d + 1 / (L * C)
    fast = (a + d) / 2 - math.sqrt(((a + d) / 2) ** 2 - det)
    slow = det / fast  # Avoid cancellation: time constants are ~1e-13 and ~1e-3 s.
    # Scale the slow eigenvector to (1,h) and the fast one to (k,1).
    h, k = -1 / (L * (slow - d)), 1 / (C * (fast - a))
    v, i = state[0] - load * i0, state[1] - i0
    x = (v - k * i) / (1 - k * h) * math.exp(slow * dt)
    y = (i - h * v) / (1 - k * h) * math.exp(fast * dt)
    return load * i0 + x + k * y, i0 + h * x + y


def advance(state, load, high, dt=DT):
    """Return the next storage state and time spent with both devices off."""
    if not high and state[1] <= RELEASE:
        # For 0 < vout < Vin, [0, RELEASE] is invariant while the gate is low.
        return discontinuous(state, load, dt), dt
    end = conducting(state, load, high, dt)
    if high or end[1] >= RELEASE:
        return end, 0.0
    # Positive output makes freewheel current strictly decreasing to release.
    lo, hi = 0.0, dt
    for _ in range(45):
        mid = (lo + hi) / 2
        if conducting(state, load, False, mid)[1] > RELEASE:
            lo = mid
        else:
            hi = mid
    voltage, _ = conducting(state, load, False, hi)
    return discontinuous((voltage, RELEASE), load, dt - hi), dt - hi


def read_json(path):
    with path.open(encoding="utf-8-sig") as stream:
        obj = json.load(stream)
    if not isinstance(obj, dict):
        raise ValueError(f"expected JSON object: {path}")
    return obj


def rows(root):
    manifest = read_json(root / "manifest.json")
    if manifest["status"] != "completed" or manifest["recordComplete"] is not True:
        raise ValueError("incomplete run")
    # The recorder also emits N.index.json alongside each N.json block.
    blocks = (p for p in (root / "waves").glob("*.json") if p.stem.isdecimal())
    paths = sorted(blocks, key=lambda p: int(p.stem))
    count = 0
    for number, path in enumerate(paths, 1):
        if path.name != f"{number}.json":
            raise ValueError(f"expected waves/{number}.json")
        frames = read_json(path)["frames"]
        if not isinstance(frames, list) or not frames:
            raise ValueError(f"invalid frames in {path.name}")
        for frame in frames:
            count += 1
            if not isinstance(frame, dict) or frame.get("s", count) != count:
                raise ValueError(f"invalid frame sequence at {count}")
            trace = frame["trace"]
            if not isinstance(trace, list) or not trace:
                raise ValueError(f"invalid trace at frame {count}")
            yield from trace
    if any(manifest.get(key, count) != count for key in ("S", "D", "lastSeen")):
        raise ValueError("manifest frame count mismatch")


def finite(x):
    return type(x) in (int, float) and math.isfinite(x)


class Stats:
    def __init__(self):
        self.vmin = self.imin = math.inf
        self.vmax = self.imax = -math.inf
        self.vsum = self.isum = self.square = 0.0
        self.prev = None

    def sample(self, tick, v, i):
        self.vmin, self.vmax = min(self.vmin, v), max(self.vmax, v)
        self.imin, self.imax = min(self.imin, i), max(self.imax, i)
        if self.prev is not None:
            u, j = self.prev
            # Simpson integrates the square of each linear trace segment exactly.
            self.square += (u * u + 4 * ((u + v) / 2) ** 2 + v * v) / 6
            if tick > END - WINDOW:
                self.vsum += (u + v) / 2
                self.isum += (j + i) / 2
        self.prev = v, i

    def result(self):
        return {"voutPeak": self.vmax, "voutMin": self.vmin, "voutMeanLast1ms": self.vsum / WINDOW,
                "iLPeak": self.imax, "iLMin": self.imin, "iLMeanLast1ms": self.isum / WINDOW,
                "voutRms": math.sqrt(self.square / END)}


def replay(samples):
    reference, measured = Stats(), Stats()
    state, dcm, count = INITIAL, 0.0, 0
    for tick, row in enumerate(samples):
        if tick > END or not isinstance(row, list) or len(row) != 4 or not all(map(finite, row)):
            raise ValueError(f"invalid sample at tick {tick}")
        t, v, i, high = row
        if abs(t - tick * DT) > 1e-14 or high not in (0, 1):
            raise ValueError(f"invalid time or gate at tick {tick}")
        if tick == 0 and (v, i) != INITIAL:
            raise ValueError("wrong initial storage state")
        if not (0 < state[0] < VIN and 0 <= state[1] < (VIN + VF) / RON):
            raise ValueError(f"outside Buck operating range at tick {tick}")
        reference.sample(tick, *state)
        measured.sample(tick, v, i)
        count += 1
        if tick < END:
            state, off_time = advance(state, 12 if tick < STEP else 6, high)
            dcm += off_time
    if count != END + 1:
        raise ValueError(f"expected {END + 1} rows, got {count}")
    return {"rows": count, "dcmSeconds": dcm, "reference": reference.result(), "measured": measured.result()}


def compare(report, online):
    if not finite(online) or online <= 0:
        raise ValueError("invalid onlineVoutRms")
    ref, actual = report["reference"], report["measured"]
    # iLMin can be leakage-scale in DCM, so report it without a relative gate.
    errors = {k: abs(actual[k] / ref[k] - 1) for k in
              ("voutPeak", "voutMin", "voutMeanLast1ms", "iLPeak", "iLMeanLast1ms")}
    failed = [k for k, error in errors.items() if error > TRAJECTORY_LIMIT]
    errors["voutRms"] = abs(actual["voutRms"] / online - 1)
    if errors["voutRms"] > RMS_LIMIT:
        failed.append("voutRms")
    return dict(report, ok=not failed, failed=failed, relativeError=errors, onlineVoutRms=online,
                limits={"trajectory": TRAJECTORY_LIMIT, "rms": RMS_LIMIT})


def self_test():
    """An independent RK4 open-loop record, plus release and rejection probes."""
    square = 0.0

    def synthetic():
        nonlocal square
        v, i = INITIAL
        for tick in range(END + 1):
            gate = int(tick % 100 < 50)
            yield [tick * DT, v, i, gate]
            if tick == END:
                break
            load = 12 if tick < STEP else 6

            def slope(u, j):
                sw = VIN - RON * j if gate else (RD * (GOFF * VIN - j) - VF) / (1 + GOFF * RD)
                return (j - u / load) / C, (sw - u) / L

            a, b = slope(v, i)
            c, d = slope(v + DT * a / 2, i + DT * b / 2)
            e, f = slope(v + DT * c / 2, i + DT * d / 2)
            g, h = slope(v + DT * e, i + DT * f)
            u = v
            v += DT * (a + 2 * c + 2 * e + g) / 6
            i += DT * (b + 2 * d + 2 * f + h) / 6
            square += (u * u + u * v + v * v) / 3

    report = replay(synthetic())
    online = math.sqrt(square / END)
    result = compare(report, online)
    if max(result["relativeError"].values()) > 1e-9 or report["reference"]["iLMin"] <= RELEASE:
        raise ValueError("open-loop RK4 mismatch")
    if compare(report, online * 1.001)["failed"] != ["voutRms"]:
        raise ValueError("RMS rejection failed")
    (v, i), off = advance((12, 0.006), 6, False)
    if not (0 < off < DT and 0 < i < RELEASE and abs(i - GOFF * (VIN - v)) < 1e-15):
        raise ValueError("diode release failed")
    return dict(result, selfTest=True, releaseOffSeconds=off)


def main(args):
    if args == ["--self-test"]:
        return self_test()
    if len(args) != 1:
        raise ValueError("usage: python verify.py RUN_DIR | --self-test")
    root = Path(args[0])
    online = read_json(root / "metrics.json")["onlineVoutRms"]
    return compare(replay(rows(root)), online)


if __name__ == "__main__":
    try:
        summary = main(sys.argv[1:])
        print(json.dumps(summary, allow_nan=False))
    except (OSError, ValueError, TypeError, KeyError, ArithmeticError) as exc:
        print(json.dumps({"ok": False, "error": str(exc)}))
        sys.exit(1)
    sys.exit(0 if summary["ok"] else 1)
