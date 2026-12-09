use fearless_simd::prelude::*;
use fearless_simd::{u8x16, u8x64};

use crate::cpu::CpuFlags;
use crate::dsp::filters::FilterDsp;
use crate::simd::Backend;

const HORIZONTAL: u8 = 0;
const VERTICAL: u8 = 1;
const GRADIENT: u8 = 2;

#[inline(always)]
fn prefix<S: Simd>(s: S, mut v: u8x16<S>) -> u8x16<S> {
    let zero = u8x16::splat(s, 0);
    v += zero.slide::<15>(v);
    v += zero.slide::<14>(v);
    v += zero.slide::<12>(v);
    v + zero.slide::<8>(v)
}

#[inline(always)]
fn horizontal<S: Simd>(s: S, mut left: u8, row: &mut [u8]) {
    let (blocks, tail) = row.as_chunks_mut::<16>();
    for block in blocks {
        let pixels = prefix(s, u8x16::from_slice(s, block)) + left;
        pixels.store_slice(block);
        left = pixels.to_array()[15];
    }
    for x in tail {
        left = left.wrapping_add(*x);
        *x = left;
    }
}

#[inline(always)]
fn vertical<S: Simd>(s: S, above: &[u8], row: &mut [u8]) {
    let (dst, tail) = row.as_chunks_mut::<64>();
    let (top, rest) = above.as_chunks::<64>();
    for (x, a) in dst.iter_mut().zip(top) {
        (u8x64::from_slice(s, a) + u8x64::from_slice(s, x)).store_slice(x);
    }
    let (dst, bytes) = tail.as_chunks_mut::<16>();
    let (top, rest) = rest.as_chunks::<16>();
    for (x, a) in dst.iter_mut().zip(top) {
        (u8x16::from_slice(s, a) + u8x16::from_slice(s, x)).store_slice(x);
    }
    for (x, a) in bytes.iter_mut().zip(rest) {
        *x = x.wrapping_add(*a);
    }
}

#[inline(always)]
fn gradient<S: Simd>(s: S, above: &[u8], row: &mut [u8]) {
    let mut left = row[0].wrapping_add(above[0]);
    row[0] = left;
    let mut pos = 1;
    while pos < row.len() {
        let remaining = row.len() - pos;
        if remaining >= 16 {
            let top = u8x16::from_slice(s, &above[pos..pos + 16]);
            let tl = u8x16::from_slice(s, &above[pos - 1..pos + 15]);
            let residual = u8x16::from_slice(s, &row[pos..pos + 16]);
            // Without clipping the predictor telescopes to a wrapping prefix sum.
            // Accept the block only if every lane agrees with the clamped predictor.
            let out = prefix(s, top - tl + residual) + left;
            let prev = u8x16::splat(s, left).slide::<15>(out);
            let pred = prev
                .saturating_add(top.saturating_sub(tl))
                .saturating_sub(tl.saturating_sub(top));
            if pred.simd_eq(out - residual).all_true() {
                out.store_slice(&mut row[pos..pos + 16]);
                left = out.to_array()[15];
                pos += 16;
                continue;
            }
        }
        // Re-probe after a burst so noisy rows do not pay for speculation per pixel.
        let end = pos + remaining.min(64);
        let samples = &mut row[pos..end];
        for (x, top) in samples.iter_mut().zip(above[pos - 1..end].windows(2)) {
            let rise = top[1].saturating_sub(top[0]);
            let fall = top[0].saturating_sub(top[1]);
            left = x.wrapping_add(left.saturating_add(rise).saturating_sub(fall));
            *x = left;
        }
        pos = end;
    }
}

fn unfilter<S: Backend, const MODE: u8>(prev: Option<&[u8]>, row: &mut [u8]) {
    if row.is_empty() {
        return;
    }
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            if let Some(above) = prev {
                let above = &above[..row.len()];
                match MODE {
                    VERTICAL => vertical(s, above, row),
                    GRADIENT => gradient(s, above, row),
                    _ => horizontal(s, above[0], row),
                }
            } else {
                horizontal(s, 0, row);
            }
        },
    );
}

pub fn table<S: Backend>() -> FilterDsp {
    FilterDsp {
        horizontal_unfilter: unfilter::<S, HORIZONTAL>,
        vertical_unfilter: unfilter::<S, VERTICAL>,
        gradient_unfilter: unfilter::<S, GRADIENT>,
    }
}
pub fn init(dsp: &mut FilterDsp, flags: CpuFlags) {
    if let Some(t) = crate::with_simd_backend!(flags, |S| table::<S>()) {
        *dsp = t;
    }
}
