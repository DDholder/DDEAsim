#include <ddea/control/cblock.hpp>
#include "check.hpp"

#include <cstdint>
#include <cstring>
#include <limits>

using namespace ddea::control;
using enum FieldType;

namespace {

const CBlockPorts ports{
    {{"fault", boolean, 1}, {"vout", f64, 1}, {"iabc", f32, 3}, {"bias", i32, 1}, {"mode", u8, 1}},
    {{"duty", f32, 3}, {"enable", boolean, 1}, {"interval", f64, 1}}};

struct Inputs { std::uint8_t fault; double vout; float iabc[3]; std::int32_t bias; std::uint8_t mode; };
struct Outputs { float duty[3]; std::uint8_t enable; double interval; };
int inits{}, steps{}, terminations{};

template<class T>
T load(const void* bytes) {
    T result;
    std::memcpy(&result, bytes, sizeof result);
    return result;
}

std::vector<std::byte> params(double gain) {
    std::vector<std::byte> bytes(sizeof gain);
    std::memcpy(bytes.data(), &gain, sizeof gain);
    return bytes;
}

void init(void* s, const void* p, void* y) {
    ++inits;
    CHECK(load<double>(s) == 0 && load<Outputs>(y).duty[0] == 0);
    const auto initial = load<double>(p);
    std::memcpy(s, &initial, sizeof initial);
    const Outputs out{{0, 0, 0}, 1, 0};
    std::memcpy(y, &out, sizeof out);
}

void run(double t, double dt, const void* u, void* y, void* s, const void* p) {
    ++steps;
    const auto in = load<Inputs>(u);
    const double state = load<double>(s) + load<double>(p) * in.vout + in.bias;
    std::memcpy(s, &state, sizeof state);
    Outputs out{};
    for (int i = 0; i < 3; ++i) out.duty[i] = static_cast<float>(state + in.iabc[i] + t);
    out.enable = in.mode == 255 ? 2 : !in.fault; // invalid firmware encoding
    out.interval = dt;
    std::memcpy(y, &out, sizeof out);
}

const CCallbacks callbacks{run, init, [](void*, const void*) noexcept { ++terminations; },
                           sizeof(double), sizeof(double), true};

PortValues sample(double adc) {
    return {{"vout", {adc}}, {"iabc", {1.25, 2, 3.5}}, {"fault", {0}}, {"mode", {1}}, {"bias", {-1}}};
}

void rejects(auto action) {
    try { action(); } catch (const std::invalid_argument&) { return; }
    CHECK(false);
}

void abi_checks() {
    const auto d = describe(ports);
    CHECK(d.inputs.size == sizeof(Inputs) && d.inputs.alignment == alignof(Inputs));
    CHECK(d.outputs.size == sizeof(Outputs) && d.outputs.alignment == alignof(Outputs));
    CHECK(d.inputs.fields[1].offset == offsetof(Inputs, vout));
    CHECK(d.inputs.fields[2].offset == offsetof(Inputs, iabc));
    CHECK(d.inputs.fields[2].size == sizeof(Inputs::iabc));
    CHECK(d.outputs.fields[2].offset == offsetof(Outputs, interval));
    auto mismatch = [&](auto mutate) {
        auto actual = d;
        mutate(actual);
        rejects([&] { CBlock block(ports, actual, callbacks, params(1)); });
    };
    mismatch([](auto& a) { ++a.abi_version; });
    mismatch([](auto& a) { a.platform = "other"; });
    mismatch([](auto& a) { a.calling_convention = "stdcall"; });
    mismatch([](auto& a) { a.inputs.fields[0].port.id = "new_name"; });
    mismatch([](auto& a) { a.inputs.fields[0].port.type = u8; });
    mismatch([](auto& a) { --a.outputs.fields[0].port.width; });
    mismatch([](auto& a) { ++a.outputs.fields[0].offset; });
    mismatch([](auto& a) { ++a.inputs.fields[2].alignment; });
    mismatch([](auto& a) { ++a.inputs.fields[2].size; });
    mismatch([](auto& a) { a.inputs.fields.pop_back(); });
    mismatch([](auto& a) { ++a.inputs.alignment; });
    mismatch([](auto& a) { ++a.outputs.size; });
    rejects([&] { CBlock block(ports, d, {}); });
    rejects([&] { CBlock block(ports, d, callbacks); });
    rejects([] { describe({{{"u", f32, 1}}, {{"u", f64, 1}}}); });
    rejects([] { describe({{{"u", i32, 0}}, {}}); });
    rejects([] { describe({{{"u", f64, std::numeric_limits<std::size_t>::max()}}, {}}); });
    CHECK(inits == 0 && steps == 0 && terminations == 0);
}

void codec_checks() {
    CBlock block(ports, describe(ports), callbacks, params(2));
    CHECK(block.outputs().at("enable")[0] == 1);
    const auto first = block.step(0, 0, sample(3));
    CHECK(first.at("duty") == std::vector<double>{8.25, 9, 10.5});
    CHECK(first.at("interval")[0] == 0);
    auto invalid = [&](const std::string& id, std::vector<double> values) {
        auto u = sample(1);
        u[id] = values;
        rejects([&] { block.step(1, 1, u); });
    };
    invalid("iabc", {1, 2});
    invalid("iabc", {1, 2, 1e200});
    invalid("bias", {2147483648.0});
    invalid("bias", {0.5});
    invalid("mode", {-1});
    invalid("mode", {256});
    invalid("fault", {2});
    invalid("vout", {std::numeric_limits<double>::infinity()});
    auto wrong = sample(1);
    wrong.erase("vout");
    wrong["other"] = {1};
    rejects([&] { block.step(0, 1, wrong); });
    rejects([&] { block.step(0, -1, sample(0)); });
    CHECK(steps == 1);
    invalid("mode", {255});
    CHECK(steps == 2 && block.outputs() == first);
    auto u = sample(5);
    u["fault"] = {1};
    const auto next = block.step(1, 1, u);
    CHECK(next.at("enable")[0] == 0 && next.at("duty")[0] == 18.25);
}

void isolation_checks() {
    const auto d = describe(ports);
    auto solo = [&](double gain, double adc) {
        CBlock block(ports, d, callbacks, params(gain));
        return std::vector<PortValues>{block.step(0, 0.25, sample(adc)), block.step(1, 1, sample(adc + 1))};
    };
    const auto a = solo(2, 3), b = solo(5, 7);
    CHECK(a[0].at("interval")[0] == 0.25);
    {
        CBlock x(ports, d, callbacks, params(2)), y(ports, d, callbacks, params(5));
        CHECK(x.step(0, 0.25, sample(3)) == a[0]);
        CHECK(x.step(1, 1, sample(4)) == a[1]);
        CHECK(y.step(0, 0.25, sample(7)) == b[0]);
        CHECK(y.step(1, 1, sample(8)) == b[1]);
    }
    for (bool reverse : {false, true}) {
        CBlock x(ports, d, callbacks, params(2)), y(ports, d, callbacks, params(5));
        for (int i = 0; i < 2; ++i) {
            const double dt = i ? 1 : 0.25;
            if (reverse) CHECK(y.step(i, dt, sample(7 + i)) == b[i]);
            CHECK(x.step(i, dt, sample(3 + i)) == a[i]);
            if (!reverse) CHECK(y.step(i, dt, sample(7 + i)) == b[i]);
        }
        x.reset();
        CHECK(x.step(0, 0.25, sample(3)) == a[0]);
        CHECK(y.outputs() == b[1]);
    }
}

void exclusive_checks() {
    auto single = callbacks;
    single.reentrant = false;
    single.init = nullptr;
    const auto d = describe(ports);
    {
        CBlock x(ports, d, single, params(1));
        CHECK(x.outputs().at("enable")[0] == 0);
        rejects([&] { CBlock y(ports, describe(ports), single, params(2)); });
        rejects([&] { CBlock y(ports, d, callbacks, params(2)); });
    }
    auto bad = single;
    bad.init = [](void*, const void*, void*) { throw std::invalid_argument("failed init"); };
    rejects([&] { CBlock block(ports, d, bad, params(1)); });
    CBlock retry(ports, d, single, params(1));
}

void minimal_checks() {
    const CBlockPorts io{{{"vout", f64, 1}}, {{"duty", f64, 1}}};
    CCallbacks cb{};
    cb.step = [](double t, double, const void* u, void* y, void*, const void*) {
        if (t == 0) std::memcpy(y, u, sizeof(double)); // leave the last output at later triggers
    };
    CBlock block(io, describe(io), cb);
    CHECK(block.step(0, 0, {{"vout", {5}}}).at("duty")[0] == 5);
    CHECK(block.step(1, 1, {{"vout", {6}}}).at("duty")[0] == 5);
    block.reset();
    CHECK(block.outputs().at("duty")[0] == 0);
}

} // namespace

int main() {
    abi_checks();
    codec_checks();
    isolation_checks();
    CHECK(inits == 11 && terminations == 9);
    exclusive_checks();
    CHECK(terminations == 11);
    minimal_checks();
}
