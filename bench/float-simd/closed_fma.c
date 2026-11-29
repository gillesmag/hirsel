#include <stdint.h>
extern float fmaf(float, float, float);
extern double fma(double, double, double);
typedef union {float x; uint32_t u;} F;
typedef union {double x; uint64_t u;} D;
unsigned char probe(void *ctx, unsigned char *out, uint64_t site) {
    (void)ctx; (void)site;
    F f={.u=0x3f800001}, g={.u=0x3f7ffffe};
    D a={.u=0x3ff0000000000001}, b={.u=0x3feffffffffffffe};
    int ok=(F){.x=fmaf(f.x,g.x,-1)}.u==0xa8800000 &&
           (D){.x=fma(a.x,b.x,-1)}.u==0xb970000000000000 &&
           (F){.x=fmaf(0x1.fffffep127f,2,-0x1.fffffep127f)}.u==0x7f7fffff &&
           (D){.x=fma(-0x1p-1074,0.5,-0.0)}.u==0x8000000000000000;
    out[0]=!ok; out[1]=17; return 0;
}
