#include <ddea/platform/session.hpp>

#include <stdexcept>

namespace ddea::platform {

RunSession::RunSession(const std::filesystem::path& worker, const std::string& id,
                       const std::filesystem::path& dir, std::chrono::milliseconds timeout,
                       std::size_t block_size)
    : dir_(dir), worker_(worker, id, timeout), recorder_(dir, block_size) {}

RunSession::~RunSession() = default;

bool RunSession::interrupt() noexcept {
    auto expected = Decision::active;
    if (!decision_.compare_exchange_strong(expected, Decision::interrupted)) return false;
    stop_.request_stop();
    worker_.terminate();
    return true;
}

void RunSession::flush(std::stop_token stop, bool require_all) {
    recorder_.flush(stop);
    result_.durable = Recorder::recover(dir_);
    if (recorder_.durable() != result_.durable || result_.durable > result_.last_seen ||
        (require_all && result_.durable != result_.last_seen)) {
        throw std::runtime_error("Incomplete recording at commit boundary");
    }
}

void RunSession::finalize(std::string status, std::string error, bool known) {
    if (!result_.status.empty()) return;
    const auto decision = decision_.exchange(Decision::closing);
    if (decision == Decision::interrupted) {
        status = "cancelled";
        error = "Forced worker cancellation";
        known = false;
    }
    worker_.terminate();
    // Even on process loss, the recorder owns the already received samples.
    // A separate write failure takes precedence over an accepted cancellation.
    try {
        // A forced stop can interrupt push before it takes ownership. Drain only
        // the accepted prefix; never claim the interrupted commit is durable.
        flush({}, known);
        result_.complete = known;
    } catch (const std::exception& e) {
        status = "failed";
        error = e.what();
        result_.durable = Recorder::recover(dir_);
    }
    result_.final_commit_known = known;
    result_.error = std::move(error);
    result_.status = std::move(status);
    transitions_.push_back(result_.status);
}

bool RunSession::dispatch(const std::string& command, const Json& payload) {
    if (!result_.status.empty()) return false;
    if (command == "cancel" || command == "finish") {
        auto expected = Decision::active;
        decision_.compare_exchange_strong(expected, Decision::closing);
    }
    if (decision_ == Decision::interrupted) {
        finalize("cancelled", {}, false);
        return false;
    }
    bool known = false;
    try {
        auto reply = worker_.request(++sequence_, command, payload);
        if (command == "start") {
            if (!reply.at("steps").is_number_unsigned() || reply.at("steps") == 0) {
                throw std::runtime_error("Missing sample count");
            }
            started_ = std::move(reply);
        } else if (command == "step") {
            if (!reply.at("s").is_number_unsigned() || reply.at("s") != result_.last_seen + 1) {
                throw std::runtime_error("Non-contiguous worker commit");
            }
            ++result_.last_seen;
            known = true;
            recorder_.push(std::move(reply), stop_.get_token());
            result_.durable = recorder_.durable();
        } else {
            if (!reply.at("s").is_number_unsigned() || reply.at("s") != result_.last_seen) {
                throw std::runtime_error("Worker changed commit at a control boundary");
            }
            known = true;
            if (command == "pause") flush(stop_.get_token(), true);
        }
    } catch (const std::exception& e) {
        finalize("failed", e.what(), known);
        return false;
    }
    if (decision_ == Decision::interrupted) {
        finalize("cancelled", {}, false);
        return false;
    }
    return true;
}

void RunSession::start(const Json& model) {
    if (phase_ != Phase::ready || !result_.status.empty()) throw std::logic_error("Already started");
    transitions_.push_back("accepted");
    if (dispatch("start", model)) phase_ = Phase::running;
}

void RunSession::step() {
    if (phase_ != Phase::running || !result_.status.empty() || started_.at("steps") == result_.last_seen)
        throw std::logic_error("Not ready to step");
    dispatch("step");
}

void RunSession::pause() {
    if (phase_ != Phase::running || !result_.status.empty()) throw std::logic_error("Not running");
    if (dispatch("pause")) {
        phase_ = Phase::paused;
        transitions_.push_back("paused");
    }
}

void RunSession::resume() {
    if (phase_ != Phase::paused || !result_.status.empty()) throw std::logic_error("Not paused");
    if (dispatch("resume")) {
        phase_ = Phase::running;
        transitions_.push_back("resumed");
    }
}

const RunResult& RunSession::finish() {
    if (!result_.status.empty()) return result_;
    if (phase_ != Phase::running || started_.at("steps") != result_.last_seen)
        throw std::logic_error("Run has not reached its end");
    if (dispatch("finish")) finalize("completed", {}, true);
    return result_;
}

const RunResult& RunSession::cancel() {
    if (!result_.status.empty()) return result_;
    if (phase_ == Phase::ready) throw std::logic_error("Not started");
    transitions_.push_back("cancel-requested");
    if (dispatch("cancel")) finalize("cancelled", {}, true);
    return result_;
}

} // namespace ddea::platform
