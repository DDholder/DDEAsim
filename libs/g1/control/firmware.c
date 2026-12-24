#include "firmware.h"

#include <math.h>
#include <string.h>

typedef struct { double vout; } Input;
typedef struct { double duty; } Output;
typedef struct { double integral; } State;

// Report the C compiler's actual record layouts, independent of the C++ host.
#define RECORD(T, field) { sizeof(T), _Alignof(T), offsetof(T, field), \
    sizeof(((T *)0)->field), _Generic(((T *)0)->field, double: _Alignof(double)) }

__declspec(dllexport) const G1Descriptor g1_descriptor = {
    1, "windows-x64", "cdecl", RECORD(Input, vout), RECORD(Output, duty), sizeof(State)
};

__declspec(dllexport) void __cdecl g1_init(void *state, const void *params, void *output) {
    (void)params;
    const State initial = {0};
    const Output y = {0.5};
    memcpy(state, &initial, sizeof initial);
    memcpy(output, &y, sizeof y);
}

__declspec(dllexport) void __cdecl g1_step(double t, double dt, const void *input, void *output,
                                         void *state, const void *params) {
    (void)t;
    (void)params;
    State s;
    Input u;
    memcpy(&s, state, sizeof s);
    memcpy(&u, input, sizeof u);

    const double error = 12.0 - u.vout;
    const double delta = 10.0 * dt * error;
    const double base = 0.5 + 0.01 * error;
    const double trial = base + s.integral + delta;
    if (!((trial > 0.95 && delta > 0) || (trial < 0.05 && delta < 0))) s.integral += delta;
    const Output y = {fmin(0.95, fmax(0.05, base + s.integral))};
    memcpy(state, &s, sizeof s);
    memcpy(output, &y, sizeof y);
}
