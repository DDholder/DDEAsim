#include <ddea/kernel/events.hpp>
#include <ddea/kernel/initial.hpp>
#include "constraints.hpp"

#include <Eigen/LU>
#include <algorithm>
#include <array>
#include <cmath>
#include <limits>
#include <map>
#include <numeric>
#include <set>
#include <stdexcept>
#include <utility>

namespace ddea::kernel {

State Stepper::interpolate(const State& left, const State& right, double time) const {
    const double h = right.time - left.time;
    if (!std::isfinite(h) || !(h > 0 && left.time <= time && time <= right.time) ||
        left.x.size() != plan_.E().rows() || right.x.size() != left.x.size() ||
        !left.x.allFinite() || !right.x.allFinite())
        throw std::invalid_argument("events: invalid interpolation interval or state");
    if (time == left.time) return left;
    if (time == right.time) return right;

    // E may be singular: individual algebraic derivatives need not be unique.
    // Only the capacitor differences and inductor currents enter the cubic.
    const auto lu = plan_.E().fullPivLu();
    const auto slope = [&](const State& point) -> Eigen::VectorXd {
        const Eigen::VectorXd rhs = plan_.rhs(point.time) - plan_.G() * point.x;
        return storage_ * lu.solve(rhs);
    };
    const double u = (time - left.time) / h, v = 1 - u;
    const Eigen::VectorXd y = v * v * (1 + 2 * u) * (storage_ * left.x) +
                              u * u * (1 + 2 * v) * (storage_ * right.x) +
                              h * u * v * (v * slope(left) - u * slope(right));
    if (!y.allFinite()) throw std::runtime_error("events: non-finite interpolated storage");
    const detail::Constraints c(plan_);
    std::map<std::string, double> storage;
    for (Eigen::Index i = 0; i < y.size(); ++i) storage.emplace(c.ids[i], y[i]);
    return from_storage(plan_, storage, time);
}

namespace {

void validate(const RootOptions& options) {
    if (!(options.time_tolerance > 0) || !std::isfinite(options.time_tolerance) ||
        !options.subdivisions || !options.max_iterations)
        throw std::invalid_argument("events: invalid root search options");
}

double secant(const Bracket& b, double left, double right) {
    const double scale = std::max(std::abs(left), std::abs(right));
    const double l = std::abs(left) / scale, r = std::abs(right) / scale;
    return std::lerp(b.lo, b.hi, l / (l + r));
}

double checked(double value) {
    if (!std::isfinite(value)) throw std::runtime_error("events: non-finite indicator");
    return value;
}

} // namespace

double refine_root(const ScalarProbe& probe, Bracket b, RootOptions options) {
    validate(options);
    if (!probe || !std::isfinite(b.lo) || !std::isfinite(b.hi) || !(b.lo < b.hi) ||
        !std::isfinite(b.flo) || !std::isfinite(b.fhi))
        throw std::invalid_argument("events: invalid root bracket");
    if (b.flo == 0) return b.lo;
    if (b.fhi == 0) return b.hi;
    if ((b.flo < 0) == (b.fhi < 0)) throw std::invalid_argument("events: root not bracketed");

    // Keep actual endpoint values separate from the Illinois weights. Even
    // inside the time budget, a midpoint can leave a steep current far from 0.
    const auto finish = [&] {
        const double x = secant(b, b.flo, b.fhi);
        const bool left = std::abs(b.flo) < std::abs(b.fhi);
        if (b.lo < x && x < b.hi && std::abs(checked(probe(x))) < std::abs(left ? b.flo : b.fhi))
            return x;
        return left ? b.lo : b.hi;
    };
    double l = b.flo, r = b.fhi;
    int previous = 0;
    bool bisect = false;
    for (std::size_t i = 0; i < options.max_iterations; ++i) {
        const double width = b.hi - b.lo;
        if (width <= options.time_tolerance) return finish();
        double x = secant(b, l, r);
        if (bisect || !(b.lo < x && x < b.hi)) x = std::midpoint(b.lo, b.hi);
        if (!(b.lo < x && x < b.hi)) return finish();
        const double f = checked(probe(x));
        if (f == 0) return x;
        const int side = (f < 0) == (b.flo < 0) ? -1 : 1;
        if (side == -1) {
            b.lo = x;
            b.flo = l = f;
            r = previous == side ? r / 2 : b.fhi;
        } else {
            b.hi = x;
            b.fhi = r = f;
            l = previous == side ? l / 2 : b.flo;
        }
        bisect = previous == side && b.hi - b.lo > 0.75 * width;
        previous = side;
    }
    if (b.hi - b.lo <= options.time_tolerance) return finish();
    throw std::runtime_error("events: root iteration limit");
}

namespace {

// A search may span a later event that changes the error estimate. Keep N1's
// state, step, algebraic and solver checks, but do not adapt the probe length.
StepOptions probe_options(double minimum) {
    constexpr double loose = std::numeric_limits<double>::max();
    return {.rtol = 0, .voltage_atol = loose, .current_atol = loose,
            .min_step = minimum, .max_retries = 0};
}

// Reintegrate from the committed state, sharing probes between indicators.
// trial pins both paths to t (unlike two successive fixed calls). Relax only
// the LTE here: a shorter retry would measure the indicator at the wrong time.
struct Probes {
    const Stepper& stepper;
    const State& start;
    const State& end;
    std::map<double, State> cache;

    const State& at(double t) {
        if (t == start.time) return start;
        if (t == end.time) return end;
        // No room for four distinct stage/end times on the two-half path.
        // This is only a bracketing hint; a final step must still pass N1.
        if (t - start.time < 5 * (std::nextafter(start.time, t) - start.time)) return start;
        if (auto it = cache.find(t); it != cache.end()) return it->second;
        const double h = clip_step(start.time, t - start.time, t);
        auto probe = stepper.trial(start, h, probe_options(h));
        return cache.emplace(t, std::move(probe.second_half.end)).first->second;
    }
};

std::optional<double> candidate(const Indicator& indicator, const Trial& trial,
                                Probes& probes, RootOptions options) {
    const std::array stages{&probes.start, &trial.first_half.stage, &trial.first_half.end,
                            &trial.full.stage, &trial.second_half.stage, &probes.end};
    std::array<double, 6> values{};
    double scale = 1;
    for (std::size_t i = 0; i < stages.size(); ++i) {
        values[i] = checked(indicator.value(*stages[i]));
        scale = std::max(scale, std::abs(values[i]));
    }
    const double tolerance = indicator.value_tolerance;
    const double roundoff = std::min(tolerance, 64 * std::numeric_limits<double>::epsilon() * scale);
    const ScalarProbe value = [&](double t) {
        // An exact appointment can leave a few ulps of either sign at zero.
        if (t == probes.end.time && std::abs(values.back()) <= roundoff) return 0.0;
        return checked(indicator.value(probes.at(t)));
    };
    const auto crossing = [&](const Bracket& bracket) {
        const double t = refine_root(value, bracket, options);
        // A pre-crossing residual can be tiny in the old mode but large in
        // the new mode (e.g. a diode's current divided by nS leakage). Prefer
        // the first representable point on the far side, within both original
        // tolerances. Never probe past the bracket or a hardware appointment.
        const double sign = indicator.direction == Direction::Rising ? 1 : -1;
        if (t >= bracket.hi || sign * value(t) >= 0) return t;
        double lo = t, hi = bracket.hi;
        for (std::size_t i = 0; i < options.max_iterations; ++i) {
            const double x = i == 0 ? std::nextafter(lo, hi) : std::midpoint(lo, hi);
            if (!(lo < x && x < hi)) break;
            if (sign * value(x) >= 0) hi = x;
            else lo = x;
        }
        return hi - t <= options.time_tolerance && std::abs(value(hi)) <= tolerance ? hi : t;
    };

    // A root just consumed is disarmed until the indicator leaves the noise
    // band on the pre-crossing side. It can re-arm within this very step.
    double from = probes.start.time;
    if (std::abs(values.front()) < tolerance) {
        const double sign = indicator.direction == Direction::Rising ? 1 : -1;
        const auto release = first_bracket([&](double t) { return sign * value(t) + tolerance; },
                                           from, probes.end.time, Direction::Falling, options);
        if (!release) return std::nullopt;
        from = release->hi;
    }

    // Stage values indicate where to spend extra subdivisions. Their LTE is
    // not the endpoint LTE, so verify every bracket with actual endpoint solves.
    for (std::size_t i = 1; i < stages.size(); ++i) {
        const double to = stages[i]->time;
        if (to <= from) continue;
        auto grid = options;
        const bool turning = i > 1 && (values[i] < values[i - 1]) != (values[i - 1] < values[i - 2]);
        if (!turning && (values[i] < 0) == (values[i - 1] < 0))
            grid.subdivisions = std::max<std::size_t>(2, options.subdivisions / (stages.size() - 1));
        if (auto b = first_bracket(value, from, to, indicator.direction, grid)) {
            if (b->fhi == 0 || b->hi - b->lo <= options.time_tolerance) return crossing(*b);
            // The Hermite estimate is a proposal, not proof of a crossing.
            // Time-varying ideal constraints can make interpolated storage
            // inconsistent; in that case keep the actual bracket untouched.
            const auto& left = probes.at(b->lo);
            const auto& right = probes.at(b->hi);
            if (left.time == b->lo && right.time == b->hi) {
                struct ProjectionFailed {};
                const auto predict = [&](double t) {
                    State state;
                    try {
                        state = probes.stepper.interpolate(left, right, t);
                    } catch (const std::runtime_error&) {
                        throw ProjectionFailed{};
                    }
                    return checked(indicator.value(state));
                };
                try {
                    const double t = refine_root(predict, *b, options);
                    if (t > b->lo && t < b->hi) {
                        const double f = value(t);
                        if (f == 0) return t;
                        if ((f < 0) == (b->flo < 0)) { b->lo = t; b->flo = f; }
                        else { b->hi = t; b->fhi = f; }
                    }
                } catch (const ProjectionFailed&) {
                    // Fall through to the actual two-half-step trajectory.
                }
            }
            return crossing(*b);
        }
        from = to;
    }
    return std::nullopt;
}

} // namespace

LocatedStep locate_step(const Stepper& stepper, const State& start, double max_step,
                        const std::vector<Indicator>& indicators, StepOptions steps, RootOptions roots) {
    validate(roots);
    std::set<std::string> ids;
    for (const auto& item : indicators) {
        if (item.id.empty() || !ids.insert(item.id).second || !item.value ||
            !(item.value_tolerance > 0) || !std::isfinite(item.value_tolerance) ||
            (item.direction != Direction::Rising && item.direction != Direction::Falling))
            throw std::invalid_argument("events: invalid or duplicate indicator " + item.id);
    }

    LocatedStep result;
    const auto advance = [&](double h) {
        result.trial = stepper.trial(start, h, steps);
        result.retries += result.trial.retries;
        steps.max_retries -= result.trial.retries;
    };
    if (indicators.empty()) {
        advance(max_step);
        return result;
    }

    // Validate the caller's tolerances before replacing them for the survey.
    // N1 still validates min_step, the state and the proposed time interval.
    const auto positive = [](double v) { return v > 0 && std::isfinite(v); };
    if (!std::isfinite(steps.rtol) || steps.rtol < 0 || !positive(steps.voltage_atol) ||
        !positive(steps.current_atol))
        throw std::invalid_argument("events: invalid integration tolerances");
    result.trial = stepper.trial(start, max_step, probe_options(steps.min_step));
    bool accepted = false;
    for (;;) {
        const auto& end = result.trial.second_half.end;
        Probes probes{stepper, start, end, {}};
        std::vector<std::pair<double, const Indicator*>> times;
        double earliest = end.time;
        for (const auto& item : indicators) {
            if (auto t = candidate(item, result.trial, probes, roots)) {
                earliest = std::min(earliest, *t);
                times.emplace_back(*t, &item);
            }
        }
        if (times.empty() && accepted) break;

        // Only test LTE up to the earliest event (or the original endpoint).
        // On backoff search the accepted shorter interval once more; it no
        // longer needs a second N1 check if that search finds no root.
        advance(earliest == end.time ? result.trial.step : clip_step(start.time, earliest - start.time, earliest));
        accepted = true;
        if (result.trial.retries) continue;
        if (times.empty()) break;
        bool valid = true;
        for (const auto& [time, item] : times) {
            if (time - earliest > roots.time_tolerance) continue;
            if (std::abs(checked(item->value(result.trial.second_half.end))) <= item->value_tolerance)
                result.roots.push_back(item->id);
            else if (time == earliest)
                valid = false;
        }
        if (valid) {
            std::sort(result.roots.begin(), result.roots.end());
            break;
        }
        if (!steps.max_retries) throw std::runtime_error("events: root residual retry limit");
        result.roots.clear();
        --steps.max_retries;
        ++result.retries;
        advance(result.trial.step / 2);
    }
    return result;
}

} // namespace ddea::kernel
