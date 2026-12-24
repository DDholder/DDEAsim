#ifndef DDEA_G1_FIRMWARE_H
#define DDEA_G1_FIRMWARE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct { double vout; } G1Inputs;
typedef struct { double duty, integral; uint8_t frozen; } G1Outputs;

typedef enum { G1_F64, G1_U8 } G1Type;
typedef struct {
    const char *id;
    G1Type type;
    size_t offset, size, alignment;
} G1Field;
typedef struct {
    const G1Field *fields;
    size_t count, size, alignment;
} G1Layout;
typedef struct {
    unsigned version;
    const char *platform, *calling_convention;
    G1Layout inputs, outputs;
    size_t state_size;
} G1Abi;

extern const G1Abi g1_firmware_abi;
void g1_init(void *state, const void *params, void *outputs);
void g1_step(double t, double dt, const void *inputs, void *outputs, void *state, const void *params);

#ifdef __cplusplus
}
#endif
#endif
