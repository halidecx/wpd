//! VP8 deblocking processes eight adjacent edge samples in parallel.
use crate::dsp::vp8::FilterOps;
use crate::simd::Backend;
use fearless_simd::{i16x8, prelude::*};

#[inline(always)]
fn limit(x: i32) -> i16 {
    x.clamp(-1, 1024) as i16
}

#[inline(always)]
fn filter<
    S: Simd,
    const N: usize,
    const V: bool,
    const INNER: bool,
    const SIMPLE: bool,
>(
    s: S,
    buf: &mut [u8],
    stride: usize,
    edge: i32,
    inner: i32,
    hev: i32,
) {
    let (across, along) = if V { (stride, 1) } else { (1, stride) };
    let width = if SIMPLE { 4 } else { 8 };
    // Two adjacent rows may overlap for artificial strides. Preserve the scalar
    // update order in that case.
    if stride < if V { N } else { width } {
        if SIMPLE {
            crate::dsp::vp8::loop_filter_simple::<V>(buf, stride, edge);
        } else {
            crate::dsp::vp8::loop_filter::<N, V, INNER>(buf, stride, edge, inner, hev);
        }
        return;
    }
    for j in (0..N).step_by(8) {
        let load = |k: usize| {
            i16x8::load_array(
                s,
                core::array::from_fn(|i| i16::from(buf[(j + i) * along + k * across])),
            )
        };
        let start = if SIMPLE { 0 } else { 2 };
        let [p1, p0, q0, q1] = core::array::from_fn(|i| load(start + i));
        let edge_ok =
            ((p0 - q0).abs() * 2 + ((p1 - q1).abs() >> 1)).simd_le(limit(edge));
        if !edge_ok.any_true() {
            continue;
        }
        let clip = |x: i16x8<S>| x.max(-128).min(127);
        let store = |buf: &mut [u8], k: usize, v: i16x8<S>| {
            let bytes = v.max(0).min(255).to_array().map(|x| x as u8);
            for (i, x) in bytes.into_iter().enumerate() {
                buf[(j + i) * along + k * across] = x;
            }
        };
        let delta = (q0 - p0) * 3;
        let a = clip(delta + clip(p1 - q1));
        if SIMPLE {
            store(buf, 1, edge_ok.select(p0 + ((a + 3).min(127) >> 3), p0));
            store(buf, 2, edge_ok.select(q0 - ((a + 4).min(127) >> 3), q0));
            continue;
        }
        let (p3, p2, q2, q3) = (load(0), load(1), load(6), load(7));
        let variance = (p1 - p0).abs().max((q1 - q0).abs());
        let max_step = variance
            .max((p3 - p2).abs())
            .max((p2 - p1).abs())
            .max((q3 - q2).abs())
            .max((q2 - q1).abs());
        let ok = edge_ok & max_step.simd_le(limit(inner));
        if !ok.any_true() {
            continue;
        }
        let high = variance.simd_gt(limit(hev));
        let short = if INNER {
            high.select(a, clip(delta))
        } else {
            a
        };
        let f1 = (short + 4).min(127) >> 3;
        let f2 = (short + 3).min(127) >> 3;
        let outer = ok & !high;
        let (dp, dq, side) = if INNER {
            (f2, f1, (f1 + 1) >> 1)
        } else {
            let wide = (a * 27 + 63) >> 7;
            let far = (a * 9 + 63) >> 7;
            store(buf, 1, outer.select(p2 + far, p2));
            store(buf, 6, outer.select(q2 - far, q2));
            (
                high.select(f2, wide),
                high.select(f1, wide),
                (a * 18 + 63) >> 7,
            )
        };
        store(buf, 2, outer.select(p1 + side, p1));
        store(buf, 3, ok.select(p0 + dp, p0));
        store(buf, 4, ok.select(q0 - dq, q0));
        store(buf, 5, outer.select(q1 - side, q1));
    }
}

// Four columns share a transform. The upper lanes duplicate the low half
// so the transpose and multiply can stay in 128-bit registers.
#[inline(always)]
fn transpose<S: Simd>(s: S, rows: [i16x8<S>; 4]) -> [i16x8<S>; 4] {
    let a = rows.map(|x| x.to_array());
    core::array::from_fn(|i| {
        i16x8::load_array(s, core::array::from_fn(|j| a[j % 4][i]))
    })
}

#[inline(always)]
fn transform_pass<S: Simd, const WHT: bool>(r: [i16x8<S>; 4]) -> [i16x8<S>; 4] {
    let [a, b, c, d] = r;
    if WHT {
        return [a + d + b + c, a - d + b - c, a + d - b - c, a - d - b + c];
    }
    let hi = |v: i16x8<S>, k: i16| {
        let (low, high) = v.widening_mul(k);
        (low >> 16).narrow(high >> 16)
    };
    // x86 used a wrapping double before the signed high multiply. This
    // matters when damaged bitstreams yield coefficients outside the VP8 range.
    let sine = |v: i16x8<S>| {
        if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
            hi(v + v, 17734)
        } else {
            let (lo, hi) = v.widening_mul(17734);
            (lo >> 15).narrow(hi >> 15)
        }
    };
    let t2 = sine(b) - (hi(d, 20091) + d);
    let t3 = hi(b, 20091) + b + sine(d);
    [a + c + t3, a - c + t2, a - c - t2, a + c - t3]
}

#[inline(always)]
fn transform<S: Simd, const WHT: bool>(s: S, input: &[i16; 16]) -> [[i16; 8]; 4] {
    let rows = core::array::from_fn(|i| {
        i16x8::load_array(s, core::array::from_fn(|j| input[i * 4 + j % 4]))
    });
    let mut cols = transpose(s, transform_pass::<S, WHT>(rows));
    let round_first = WHT || cfg!(any(target_arch = "x86", target_arch = "x86_64"));
    if round_first {
        cols[0] += if WHT { 3 } else { 4 };
    }
    let out = transform_pass::<S, WHT>(cols).map(|x| {
        if round_first {
            x >> 3
        } else {
            (x >> 3) + ((x >> 2) & 1)
        }
    });
    transpose(s, out).map(|x| x.to_array())
}
impl<S: Backend> FilterOps for S {
    fn transform(dst: &mut [u8], stride: usize, block: &mut [i16; 16]) {
        let s = S::detected();
        s.vectorize(|| {
            let out = transform::<S, false>(s, block);
            block.fill(0);
            for (i, row) in out.iter().enumerate() {
                for (x, d) in dst[i * stride..][..4].iter_mut().enumerate() {
                    *d = (i16::from(*d) + row[x]).clamp(0, 255) as u8;
                }
            }
        })
    }
    fn wht(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
        let s = S::detected();
        s.vectorize(|| {
            let out = transform::<S, true>(s, dc);
            dc.fill(0);
            for i in 0..16 {
                block[i][0] = out[i / 4][i % 4];
            }
        })
    }
    fn edge<const N: usize, const V: bool, const INNER: bool>(
        buf: &mut [u8],
        stride: usize,
        e: i32,
        i: i32,
        hev: i32,
    ) {
        let s = S::detected();
        s.vectorize(|| filter::<S, N, V, INNER, false>(s, buf, stride, e, i, hev))
    }
    fn simple<const V: bool>(buf: &mut [u8], stride: usize, e: i32) {
        let s = S::detected();
        s.vectorize(|| filter::<S, 16, V, false, true>(s, buf, stride, e, 0, 0))
    }
}
