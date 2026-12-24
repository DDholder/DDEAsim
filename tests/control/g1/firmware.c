#include "firmware.h"

#include <math.h>
#include <string.h>

typedef struct { double integral; } State;

// Measure the compiled C records, independently of the host's port table.
#define FIELD(T, member) { #member, \
    _Generic(((T *)0)->member, double: G1_F64, uint8_t: G1_U8), \
    offsetof(T, member), sizeof(((T *)0)->member), \
    _Generic(((T *)0)->member, double: _Alignof(double), uint8_t: _Alignof(uint8_t)) }
#define LAYOUT(T, fields) { fields, sizeof(fields) / sizeof(fields[0]), sizeof(T), _Alignof(T) }

static const G1Field inputs[] = { FIELD(G1Inputs, vout) };
static const G1Field outputs[] = {
    FIELD(G1Outputs, duty), FIELD(G1Outputs, integral), FIELD(G1Outputs, frozen)
};

#if defined(_WIN32)
#define G1_OS "windows"
#elif defined(__APPLE__)
#define G1_OS "darwin"
#elif defined(__linux__)
#define G1_OS "linux"
#else
#define G1_OS "unknown"
#endif
#if defined(_M_X64) || defined(__x86_64__)
#define G1_ARCH "-x64"
#elif defined(_M_ARM64) || defined(__aarch64__)
#define G1_ARCH "-arm64"
#elif UINTPTR_MAX == UINT32_MAX
#define G1_ARCH "-32"
#else
#define G1_ARCH "-64"
#endif

const G1Abi g1_firmware_abi = {
    1, G1_OS G1_ARCH, "cdecl", LAYOUT(G1Inputs, inputs), LAYOUT(G1Outputs, outputs), sizeof(State)
};

void g1_init(void *state, const void *params, void *output) {
    (void)params;
    const State initial = {0};
    const G1Outputs y = {0.5, 0, 0};
    memcpy(state, &initial, sizeof initial);
    memcpy(output, &y, sizeof y);
}

void g1_step(double t, double dt, const void *input, void *output, void *state, const void *params) {
    (void)t;
    (void)params;
    State s;
    G1Inputs u;
    memcpy(&s, state, sizeof s);
    memcpy(&u, input, sizeof u);

    const double error = 12.0 - u.vout;
    const double delta = 10.0 * dt * error;
    const double base = 0.5 + 0.01 * error;
    const double trial = base + s.integral + delta;
    const uint8_t freeze = (trial > 0.95 && delta > 0) || (trial < 0.05 && delta < 0);
    if (!freeze) s.integral += delta;
    const double duty = fmin(0.95, fmax(0.05, base + s.integral));
    const G1Outputs y = {duty, s.integral, freeze};
    memcpy(state, &s, sizeof s);
    memcpy(output, &y, sizeof y);
}
