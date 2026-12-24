#pragma once

#include <stddef.h>

// The fixed V05 module has exactly one binary64 input and one binary64 output.
typedef struct {
    size_t size, alignment, offset, scalar_size, scalar_alignment;
} G1Record;

typedef struct {
    unsigned version;
    const char *platform, *convention;
    G1Record input, output;
    size_t state_size;
} G1Descriptor;
