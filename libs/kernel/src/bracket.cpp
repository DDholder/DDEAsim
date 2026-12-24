#include <ddea/kernel/events.hpp>

#include <algorithm>
#include <cmath>
#include <iterator>
#include <limits>
#include <map>
#include <numeric>
#include <stdexcept>

namespace ddea::kernel {

double clip_step(double time, double max_step, double boundary) {
    if (!std::isfinite(time) || !(max_step > 0) || !std::isfinite(max_step) || !(boundary >= time))
        throw std::invalid_argument("events: invalid step or past appointment");
    if (boundary == time) return 0;
    double h = std::min(max_step, boundary - time); // +infinity means no appointment
    if (time + h > boundary) h = std::nextafter(h, 0.0);
    if (!std::isfinite(time + h) || !(time + h > time))
        throw std::runtime_error("events: step cannot advance time");
    return h;
}

namespace {

struct Sample { double t, f; };

// A pair of roots may fit *between* adjacent mesh points. Probe the vertex
// predicted by three uniform samples, then narrow a same-sign valley using
// actual values. No fitted value is allowed to prove a crossing.
template<class Probe>
void inspect_extremum(Sample a, Sample b, Sample c, double tolerance, const Probe& sample) {
    if (a.f == 0 || b.f == 0 || c.f == 0 || (a.f < 0) != (b.f < 0) || (b.f < 0) != (c.f < 0))
        return;
    const double sign = b.f < 0 ? -1 : 1;
    const double left = sign * (a.f - b.f), right = sign * (c.f - b.f);
    if (!(left + right > 32 * std::numeric_limits<double>::epsilon() * std::abs(b.f))) return;
    const double offset = (left - right) / (2 * (left + right));
    if (!(std::abs(offset) < 1)) return;
    const double t = std::lerp(a.t, c.t, (1 + offset) / 2);
    const Sample vertex{t, sample(t)};
    if (sign * vertex.f <= 0) return;
    if (sign * vertex.f < sign * b.f) b = vertex;
    if (sign * b.f >= std::min(sign * a.f, sign * c.f)) return;
    while (c.t - a.t > tolerance) {
        const double l = std::midpoint(a.t, b.t), r = std::midpoint(b.t, c.t);
        if (!(a.t < l && l < b.t && b.t < r && r < c.t)) break;
        const Sample p{l, sample(l)}, q{r, sample(r)};
        if (sign * p.f <= 0 || sign * q.f <= 0) break;
        if (sign * p.f < sign * b.f) {
            c = b;
            b = p;
        } else if (sign * q.f < sign * b.f) {
            a = b;
            b = q;
        } else {
            a = p;
            c = q;
        }
    }
}

} // namespace

std::optional<Bracket> first_bracket(const ScalarProbe& probe, double start, double end,
                                     Direction direction, RootOptions options) {
    if (!probe || !std::isfinite(start) || !std::isfinite(end) || !(start < end) ||
        !std::isfinite(options.time_tolerance) || !(options.time_tolerance > 0) ||
        options.subdivisions == 0 || (direction != Direction::Rising && direction != Direction::Falling))
        throw std::invalid_argument("events: invalid bracket search");

    std::map<double, double> samples;
    const auto sample = [&](double t) {
        auto [it, inserted] = samples.try_emplace(t);
        if (inserted) {
            it->second = probe(t);
            if (!std::isfinite(it->second)) throw std::runtime_error("events: non-finite indicator");
        }
        return it->second;
    };
    const auto n = std::max<std::size_t>(2, options.subdivisions);
    Sample a{start, sample(start)}, b = a;
    for (std::size_t i = 0; i < n; ++i) {
        const double t = std::lerp(start, end, static_cast<double>(i + 1) / static_cast<double>(n));
        const Sample c{t, sample(t)};
        if (a.t < b.t && b.t < c.t) inspect_extremum(a, b, c, options.time_tolerance, sample);
        a = b;
        b = c;
    }

    const double sign = direction == Direction::Rising ? 1 : -1;
    for (auto it = samples.begin(); it != samples.end(); ++it) {
        if (sign * it->second >= 0) continue; // the initial zero is not armed
        auto next = std::next(it);
        if (next == samples.end() || sign * next->second < 0) continue;
        if (next->second == 0) {
            const auto after = std::next(next);
            if (after != samples.end()) {
                if (sign * after->second <= 0) continue; // touch or zero plateau
            } else {
                // Never look beyond an appointment. A simple terminal root has
                // a nonzero one-sided slope; a quadratic touch decays as d^2.
                const double near = std::lerp(it->first, end, 0.999);
                const double mid = std::midpoint(near, end);
                if (near < mid && mid < end && -sign * sample(mid) <= 0.375 * std::abs(sample(near)))
                    return std::nullopt;
            }
        }
        return Bracket{it->first, next->first, it->second, next->second};
    }
    return std::nullopt;
}

} // namespace ddea::kernel
