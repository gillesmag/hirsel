"""Bound the binary64 circular kernels before final rounding over whole intervals."""
from fractions import Fraction as F
from math import comb, factorial
from pathlib import Path
import re

import gmpy2 as mp

from scalar_oracle import log2_floor, pow2

END = F(7854, 10000)
U = F(1, 2**53)


def polynomial_error(coeff, odd):
    # Subtract an exact Taylor polynomial in z=x*x and translate it to each
    # cell center before taking magnitudes. For sine bound sin(x)/x.
    exact = [F((-1)**k, factorial(2*k + odd)) for k in range(13)]
    diff = [(coeff[k] if k < len(coeff) else 0)-v for k, v in enumerate(exact)]
    radius = END**2/128
    tail = END**26/factorial(26 + odd)
    bound = 0
    for cell in range(64):
        mid = (2*cell+1)*radius
        shifted = [sum(diff[j]*comb(j,k)*mid**(j-k) for j in range(k,len(diff)))
                   for k in range(len(diff))]
        bound = max(bound, sum(abs(v)*radius**k for k,v in enumerate(shifted)) + tail)
    return bound


def val(q):
    return mp.mpfr(mp.mpq(q.numerator, q.denominator))


def half_ulp(m):
    return mp.exp2(mp.get_exp(m)-54) if m else 0


class Bound:
    """Upper bounds on ideal magnitude and absolute forward error."""
    def __init__(self, magnitude, error=0):
        self.m = magnitude
        self.e = error

    @classmethod
    def rounded(cls, m, e):
        return cls(m, e+half_ulp(m+e))

    def __mul__(self, b):
        return self.rounded(self.m*b.m, self.m*b.e+b.m*self.e+self.e*b.e)

    def __add__(self, b):
        # Magnitudes also enclose subtraction.
        return self.rounded(self.m+b.m, self.e+b.e)


def bounds_at(lo, hi, sin, cos, sine_error, cosine_error):
    x = Bound(val(hi))
    y = Bound(half_ulp(x.m))
    z = x*x
    w = z*z
    v = z*x
    s1,s2,s3,s4,s5,s6 = sin
    r = s2 + z*(s3+z*s4) + z*w*(s5+z*s6)
    direct = v*(s1+z*r)
    reduced = (z*(Bound(y.m/2)+v*r)+y) + v*s1
    # The medium/near splits retain at least 58 relative bits. Fixed-point
    # large reduction has >95 bits before reconstruction. For a tail y the
    # linearization uses 1-x*x/2 in sine and x in cosine.
    reduction = x.m*mp.exp2(-58)
    sin_pre = (max(direct.e, reduced.e) + x.m*sine_error + y.m*x.m**4/24
               + y.m**2 + reduction)
    c1,c2,c3,c4,c5,c6 = cos
    r = z*(c1+z*(c2+z*c3)) + w*w*(c4+z*(c5+z*c6))
    # FastTwoSum restores the rounding of 1-half exactly. Multiplication by
    # 1/2 is exact, leaving only half of the original square's error.
    correction = Bound(val(U)) + (z*r+x*y)
    cos_pre = correction.e + z.e/2 + cosine_error + y.m*x.m**3/6 + y.m**2 + reduction
    sin_lower = lo-lo**3/6-U*hi-hi*pow2(-58)
    return sin_pre/val(pow2(log2_floor(sin_lower)-52)), cos_pre/val(U)


def table(source, name, ideal):
    body = source.split('const '+name+':', 1)[1].split('=[', 1)[1].split(']', 1)[0]
    stored = [F.from_float(float(v)) for v in body.split(',') if v.strip()][::-1]
    assert len(stored) == len(ideal)
    return [Bound(val(abs(c)), val(abs(c-r))) for c,r in zip(ideal, stored)]


def horner(z, coeff):
    p = Bound(0)
    for c in reversed(coeff):
        # A fused multiply-add introduces one rounding after the sum.
        e = z.m*p.e + z.e*(p.m+p.e) + c.e
        p = Bound.rounded(z.m*p.m+c.m, e)
    return p


def inverse_budget(lo, hi, coeff, asin):
    # Work in magnitudes. For a quotient or square-root argument represented
    # by q+low, |low| <= 3u|q|. Errors from its computation, its derivative
    # and the second-order Taylor remainder are below 128u²|q| here.
    # Allow for sqrt(z) being rounded to a cell endpoint. Both s and
    # sqrt(z) then lie below this enlarged magnitude.
    x = Bound(val(hi*(1+4*U)))
    z = x*x
    if asin:
        # At half angles z is exact. The direct square is the larger error.
        derivative = 2
        truncation = val(hi**59*F(comb(58,29), 4**29*59)*F(4,3))
    else:
        derivative = 1
        truncation = val(hi**67/67)
    p = horner(z, coeff)
    cubic = x*z
    tail = Bound.rounded(cubic.m*p.m + 3*val(U)*x.m*derivative,
                         cubic.m*p.e + cubic.e*(p.m+p.e))
    err = tail.e + truncation + 128*val(U)**2*x.m
    # Direct result and small positive acos = 2*asin(q). Lower bounds
    # include the correction to the input. Exact power-of-two scaling
    # preserves the relative error and the number of ulps.
    lower = lo*(1-4*U) if asin else lo-lo**3/3-4*U*hi
    direct = err/val(pow2(log2_floor(lower)-52))
    if asin:
        # For the pi/2-2*asin(q) branch, the result is at least pi/6,
        # spacing >= 2^-53. The outer sums round only corrections.
        offset_err = 2*err + 3*half_ulp(2*tail.m) + 128*val(U)**2
        return max(direct, offset_err/val(U))
    # Above the diagonal switch |q| <= 1/3 (plus division rounding).
    # All quadrant reconstructions have spacing >= 2^-54 there.
    diagonal = 0
    if lo <= F(1,3)*(1+4*U):
        diagonal = (err + 4*half_ulp(tail.m) + 128*val(U)**2)/val(U/2)
    # Steep or left, without diagonal reduction: angle >= atan(2).
    quadrant = (err + 3*half_ulp(tail.m) + 128*val(U)**2)/val(2*U)
    return max(direct, diagonal, quadrant)


def tangent_budget(lo, hi, sine, cosine):
    x = Bound(val(hi))
    z = x*x
    cube = x*z
    y = half_ulp(x.m)
    u = val(U)
    # The leading term in sine uses a split cube and TwoSum; cosine
    # subtracts both parts of the square. Their residual arithmetic costs
    # <128u² times the corresponding leading magnitude on this interval.
    sp = horner(z, sine)
    cp = horner(z, cosine)
    fifth = cube*z
    small_s = Bound.rounded(fifth.m*sp.m+y, fifth.m*sp.e+fifth.e*(sp.m+sp.e))
    small_c = (z*z)*cp
    cubic_error = val(abs(F(-1,6)-F.from_float(-1/6))) * x.m**3
    se = (cubic_error + small_s.e + 2*half_ulp(small_s.m+2*u*x.m)
          + val(hi**21/factorial(21)) + 128*u*u*x.m)
    ce = (small_c.e + 4*half_ulp(small_c.m+4*u) + y*x.m**3/6
          + val(hi**22/factorial(22)) + 128*u*u)
    # Use relative errors for both divide orders. Ratio correction via FMA
    # costs O(u²). Its input reduction error is amplified by at most two
    # relative to x on this interval since 2x/sin(2x) < 2.
    sin_lower = lo-lo**3/6-2*U*hi
    cos_lower = 1-hi**2/2-2*U
    # Compute reciprocals with directed upward rounding.
    return (se*val(1/sin_lower) + ce*val(1/cos_lower)
            + 2*mp.exp2(-58) + 128*u*u)/u



def main():
    src = (Path(__file__).resolve().parents[3]/'float.hirsel').read_text()
    def coefficients(prefix):
        return [F.from_float(float(s)) for s in re.findall(r'const '+prefix+r'\d: f64 = (\S+)',src)]
    sin,cos = coefficients('SIN_S'),coefficients('COS_C')
    assert len(sin) == len(cos) == 6
    se = polynomial_error([1,*sin], 1)
    ce = polynomial_error([1,F(-1,2),*cos], 0)
    with mp.context(precision=160, round=mp.RoundUp):
        s = [Bound(val(abs(c))) for c in sin]
        c = [Bound(val(abs(v))) for v in cos]
        # Below the direct tiny cutoffs the result is x or one by the Taylor
        # inequality. Reduced nonzero arguments exceed 2^-64 (reduction_bound).
        edges = [pow2(e) for e in range(-66,-7)]
        edges += [F(i,256) for i in range(2,202)] + [END]
        cells = [bounds_at(a,b,s,c,val(se),val(ce)) for a,b in zip(edges,edges[1:])]
        for i, name in enumerate(('sin','cos')):
            pre = max(pair[i] for pair in cells)
            assert pre < 0.5, (name, pre)
            print(f'{name} pre-rounding error < {float(pre)+1e-9:.9f} ulp')

        sine = table(src,'TAN_SINE',[F((-1)**k,factorial(2*k+1)) for k in range(2,10)])
        cosine = table(src,'TAN_COSINE',[F((-1)**k,factorial(2*k)) for k in range(2,11)])
        arcsine = table(src,'ASIN_TAIL',[F(comb(2*k,k),4**k*(2*k+1)) for k in range(1,29)])
        arctan = table(src,'ATAN_TAIL',[F((-1)**k,2*k+1) for k in range(1,33)])
        # For direct inverse arguments below 2^-66 the cubic is too small
        # to change the linear result; acos rounds to pi/2. Half-angle
        # square roots and nonzero reduced diagonal ratios exceed 2^-66.
        for name, algorithm in [('tan', lambda l,h: tangent_budget(l,h,sine,cosine)),
                                ('asin/acos',lambda l,h: inverse_budget(l,h,arcsine,True)),
                                ('atan/atan2',lambda l,h: inverse_budget(l,h,arctan,False))]:
            pre = max(algorithm(l,h) for l,h in zip(edges,edges[1:])
                      if name == 'tan' or h <= F(1,2))
            assert pre < 0.5, (name, pre)
            print(f'{name} pre-rounding error < {float(pre)+1e-9:.9f} ulp')


if __name__ == '__main__':
    main()
