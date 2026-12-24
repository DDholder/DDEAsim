#ifndef DDEA_CBLOCK_CUSTOM_PI_H
#define DDEA_CBLOCK_CUSTOM_PI_H

#include <stdint.h>

typedef struct {
    float kp;
    float ki;
} BlockParams;

typedef struct {
    double vout;
    float iabc[3];
    uint8_t fault;
} BlockInputs;

typedef struct {
    double duty;
    uint8_t enable;
} BlockOutputs;

typedef struct {
    double integral;
} BlockState;

void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);
void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y,
               BlockState *s, const BlockParams *p);
void ddea_terminate(BlockState *s, const BlockParams *p);

#endif
