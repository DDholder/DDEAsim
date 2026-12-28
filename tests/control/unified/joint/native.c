/* UC23。两个实例各自计数，使用电压、电流、故障和真实调用间隔。 */
#include "native.h"

void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) {
    (void)p;
    s->count = 0;
    y->duty = 0.5;
    y->enable = 1;
    y->calls = 0;
}

void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y,
               BlockState *s, const BlockParams *p) {
    (void)t;
    double error = u->reference - u->feedback[0] - 0.5 * u->feedback[1];
    double value = 0.5 + (p->gain + 100.0 * dt) * error;
    y->enable = !u->fault;
    y->duty = value < 0.05 ? 0.05 : (value > 0.95 ? 0.95 : value);
    y->calls = ++s->count;
}

void ddea_terminate(BlockState *s, const BlockParams *p) {
    (void)p;
    (void)s;
}
