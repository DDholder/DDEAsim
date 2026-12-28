#ifndef DDEA_CBLOCK_JOINT_CONTROL_H
#define DDEA_CBLOCK_JOINT_CONTROL_H

#include <stdint.h>

#define DDEA_BOOL uint8_t
typedef struct {
    double gain;
} BlockParams;

typedef struct {
    double reference;
    double feedback[2];
    DDEA_BOOL fault;
} BlockInputs;

typedef struct {
    double duty;
    DDEA_BOOL enable;
    int32_t calls;
} BlockOutputs;

typedef struct {
    int32_t count;
} BlockState;


#include <stddef.h>
#if !defined(_WIN64) || !(defined(_M_X64) || defined(__x86_64__))
#error DDEA_WINDOWS_X64_REQUIRED
#endif
void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y,
               BlockState *s, const BlockParams *p);
const uint32_t *ddea_descriptor(void) {
    static const uint32_t words[] = {
        1,
        444,
        sizeof(BlockParams),
        sizeof(BlockInputs),
        sizeof(BlockOutputs),
        sizeof(BlockState),
        1,
        1,
        1,
        __alignof(BlockParams),
        1,
        2,
        1,
        offsetof(BlockParams,gain),
        sizeof(((BlockParams*)0)->gain),
        __alignof(((BlockParams*)0)->gain),
        4,
        103,
        97,
        105,
        110,
        __alignof(BlockInputs),
        3,
        2,
        1,
        offsetof(BlockInputs,reference),
        sizeof(((BlockInputs*)0)->reference),
        __alignof(((BlockInputs*)0)->reference),
        9,
        114,
        101,
        102,
        101,
        114,
        101,
        110,
        99,
        101,
        2,
        sizeof(((BlockInputs*)0)->feedback)/sizeof(((BlockInputs*)0)->feedback[0]),
        offsetof(BlockInputs,feedback),
        sizeof(((BlockInputs*)0)->feedback),
        __alignof(((BlockInputs*)0)->feedback),
        8,
        102,
        101,
        101,
        100,
        98,
        97,
        99,
        107,
        5,
        1,
        offsetof(BlockInputs,fault),
        sizeof(((BlockInputs*)0)->fault),
        __alignof(((BlockInputs*)0)->fault),
        5,
        102,
        97,
        117,
        108,
        116,
        __alignof(BlockOutputs),
        3,
        2,
        1,
        offsetof(BlockOutputs,duty),
        sizeof(((BlockOutputs*)0)->duty),
        __alignof(((BlockOutputs*)0)->duty),
        4,
        100,
        117,
        116,
        121,
        5,
        1,
        offsetof(BlockOutputs,enable),
        sizeof(((BlockOutputs*)0)->enable),
        __alignof(((BlockOutputs*)0)->enable),
        6,
        101,
        110,
        97,
        98,
        108,
        101,
        3,
        1,
        offsetof(BlockOutputs,calls),
        sizeof(((BlockOutputs*)0)->calls),
        __alignof(((BlockOutputs*)0)->calls),
        5,
        99,
        97,
        108,
        108,
        115,
        __alignof(BlockState),
        1,
        3,
        1,
        offsetof(BlockState,count),
        sizeof(((BlockState*)0)->count),
        __alignof(((BlockState*)0)->count),
        5,
        99,
        111,
        117,
        110,
        116
    };
    return words;
}
#endif
