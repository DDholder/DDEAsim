#include <ddea/kernel/transient.hpp>
#include "constraints.hpp"
#include "switching_detail.hpp"

#include <Eigen/LU>
#include <cmath>
#include <stdexcept>
#include <utility>

namespace ddea::kernel {
namespace {

// A constant-source, index-one segment admits a cheap whole-interval bound.
// This avoids a grid of reintegrations on every controller tick. For a state
// change d, A*d = [integral(b-G*x); 0], A = [E; Q*G], where Q eliminates E.
// With L a left inverse and D = max ||d||_inf, we therefore have
// D <= ||I-L*A|| D + h ||L_left|| (||b-G*x0|| + ||G|| D).
// Fall back to the full N2 search whenever this cannot exclude every root.
struct ExcursionBound {
    double gain{}, feedback{};
    Eigen::VectorXd rhs;

    explicit ExcursionBound(const CircuitPlan& plan) {
        for (const auto& e : plan.elements()) if (e.signal) return;
        const auto n = plan.E().rows();
        const auto q = detail::Constraints(plan).algebraic;
        Eigen::MatrixXd a(n + q.rows(), n);
        a.topRows(n) = plan.E();
        a.bottomRows(q.rows()) = q * plan.G();
        if (!a.allFinite()) return;
        const auto lu = a.fullPivLu();
        if (lu.rank() != n) return;
        const Eigen::MatrixXd left = lu.solve(Eigen::MatrixXd::Identity(a.rows(), a.rows()));
        const auto norm = [](const Eigen::MatrixXd& m) { return m.cwiseAbs().rowwise().sum().maxCoeff(); };
        if (!left.allFinite() || !(norm(left) * norm(a) < 1e8) ||
            !(norm(Eigen::MatrixXd::Identity(n, n) - left * a) < 0.125)) return;
        rhs = plan.rhs(0);
        gain = norm(left.leftCols(n));
        feedback = gain * norm(plan.G());
    }

    bool excludes(const CircuitPlan& plan, const State& start, double h,
                  const std::vector<Indicator>& indicators) const {
        if (rhs.size() == 0 || !(h * feedback < 0.25)) return false;
        // D < 2 h ||L_left|| ||b-G*x0||. An off-voltage margin uses up
        // to two entries, a current margin one. Keep roundoff headroom.
        const double limit = 4 * h * gain * (rhs - plan.G() * start.x).lpNorm<Eigen::Infinity>() +
                             1e-10 * (1 + start.x.lpNorm<Eigen::Infinity>());
        for (const auto& item : indicators) {
            if (!(item.value(start) < -limit - item.value_tolerance)) return false;
        }
        return true;
    }
};

// Keep the plan and its borrowers at a stable address until the next event.
struct Segment {
    Resolved point;
    Stepper stepper;
    std::vector<Indicator> indicators;
    std::optional<ExcursionBound> bound;

    Segment(const Network& net, const Storage& storage, double time, const Gates& gates, Modes seed,
            ModeOptions options, LinearSolver& solver, std::uint64_t version)
        : point(resolve(net, storage, time, gates, std::move(seed), options)),
          stepper(point.plan, solver, {.mode = version}),
          indicators(detail::monitors(net, point, options)) {
        if (!indicators.empty()) bound.emplace(point.plan);
    }
};

bool high(const Gates& gates, const std::string& drive) {
    const auto it = gates.find(drive);
    return it != gates.end() && it->second;
}

} // namespace

struct Transient::Impl {
    Network net;
    SwitchOptions options;
    LinearSolver solver;
    Gates gates;
    std::unique_ptr<Segment> active;
    std::uint64_t version{};
    double suggested;
    RunStats stats{};

    Impl(Network network, SwitchOptions opts)
        : net(std::move(network)), options(opts), solver(opts.cache_capacity), suggested(opts.max_step) {
        for (const auto& drive : detail::validate_switching(net, options)) gates.emplace(drive, false);
        active = std::make_unique<Segment>(net, net.initial, 0, gates, Modes{}, options.modes, solver, version);
        stats.frames = 1;
    }

    std::unique_ptr<Segment> settle(const Segment& previous, const State& state, const Gates& drives,
                                    const std::vector<std::string>& roots = {}) {
        const auto& point = previous.point;
        return std::make_unique<Segment>(net, storage_at(point.plan, state), state.time, drives,
                                         detail::root_seed(net, point.modes, roots), options.modes,
                                         solver, ++version);
    }

    void advance(double end, const Gates& drives) {
        if (!std::isfinite(end) || end < active->point.state.time)
            throw std::invalid_argument("invalid or past transient appointment");
        for (const auto& [drive, level] : drives) {
            if (!gates.contains(drive)) throw std::invalid_argument("unknown drive: " + drive);
        }
        std::size_t changes = 0;
        for (const auto& [drive, level] : gates) changes += level != high(drives, drive);

        // Keep speculative states and gate/root transitions local, including
        // when several successful substeps precede an exhausted retry budget.
        auto pending = changes ? settle(*active, active->point.state, drives) : nullptr;
        const Segment* segment = pending ? pending.get() : active.get();
        State state = segment->point.state;
        auto next = suggested;
        auto totals = stats;
        totals.edges += changes;
        while (state.time < end) {
            if (totals.frames - stats.frames >= options.max_steps)
                throw std::runtime_error("switching step budget exhausted");
            const auto& indicators = segment->indicators;
            const bool safe = segment->bound && segment->bound->excludes(
                segment->point.plan, state, end - state.time, indicators);
            auto step = detail::next_step(segment->stepper, state, next, end, indicators, options, safe);
            state = std::move(step.trial.second_half.end);
            next = step.trial.suggested_step;
            ++totals.frames;
            totals.retries += step.retries;
            totals.roots += step.roots.size();
            if (!step.roots.empty()) {
                pending = settle(*segment, state, drives, step.roots);
                segment = pending.get();
                state = segment->point.state;
            }
        }
        if (pending) active = std::move(pending);
        active->point.state = std::move(state);
        if (changes) {
            for (auto& [drive, level] : gates) level = high(drives, drive);
        }
        suggested = next;
        stats = totals;
    }
};

Transient::Transient(Network network, SwitchOptions options)
    : impl_(std::make_unique<Impl>(std::move(network), options)) {}

Transient::~Transient() = default;

Sample Transient::sample() const {
    return detail::sample(impl_->net, impl_->active->point);
}

void Transient::set_resistance(const std::string& id, double ohms) {
    if (!(ohms > 0) || !std::isfinite(ohms)) throw std::invalid_argument("invalid resistance: " + id);
    for (auto& e : impl_->net.linear) {
        if (e.id != id || e.kind != Kind::R) continue;
        if (e.value == ohms) return;
        const double old = std::exchange(e.value, ohms);
        try {
            impl_->active = impl_->settle(*impl_->active, impl_->active->point.state, impl_->gates);
        } catch (...) {
            e.value = old;
            throw;
        }
        return;
    }
    throw std::invalid_argument("unknown resistor: " + id);
}

void Transient::advance(double absolute_end_seconds, const Gates& gates) {
    try {
        impl_->advance(absolute_end_seconds, gates);
    } catch (...) {
        impl_->stats.solver = impl_->solver.stats();
        throw;
    }
    impl_->stats.solver = impl_->solver.stats();
}

const RunStats& Transient::stats() const {
    return impl_->stats;
}

} // namespace ddea::kernel
