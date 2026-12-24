#include "abi.h"
#include "block.h"

// No SDK includes, CRT, imported DLLs or entry-point initialization.
int _fltused = 0;
__declspec(dllexport) const Descriptor ddea_descriptor = {
    ABI_VERSION + BAD_VERSION, ABI_MACHINE, ABI_CDECL, ABI_INT32, sizeof(int),
    sizeof(Input), sizeof(Output), sizeof(Params), sizeof(State), __alignof(State),
    (unsigned)(__int64)&((State*)0)->count + BAD_LAYOUT
};

#if !MISSING_STEP
__declspec(dllexport) void __cdecl ddea_step(double t, double dt, const Input* input,
                                             Output* output, State* state, const Params* params) {
    (void)t;
    (void)dt;
    if (!input) *(volatile int*)0 = 1; // Only the isolated crash test passes null.
    state->sum += input->value * params->gain * GAIN;
    ++state->count;
    output->result = state->sum;
}
#endif
