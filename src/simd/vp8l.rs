use fearless_simd::prelude::*;
use fearless_simd::u8x16;
use zerocopy::IntoBytes;

use crate::cpu::CpuFlags;
use crate::dsp::vp8l::{self as k, LosslessOps, Vp8lDsp};
use crate::simd::Backend;

impl<S: Backend> LosslessOps for S {
    #[inline]
    fn left(out: &mut [u32], mut seed: u32) {
        let s = S::detected();
        s.vectorize(|| {
            let (blocks, tail) = out.as_chunks_mut::<4>();
            let zero = u8x16::splat(s, 0);
            for x in blocks {
                let v = u8x16::from_slice(s, x.as_bytes());
                let pair = v + zero.slide::<12>(v);
                let prefix = pair + zero.slide::<8>(pair);
                let carry = [seed; 4];
                (prefix + u8x16::from_slice(s, carry.as_bytes()))
                    .store_slice(x.as_mut_bytes());
                seed = x[3];
            }
            k::pred_add_1(tail, seed);
        })
    }

    fn alpha_indices(dst: &mut [u8], src: &[u8], palette: &[u8; 16]) {
        let s = S::detected();
        s.vectorize(|| {
            let lut = u8x16::load_array_ref(s, palette);
            let (blocks, tail) = dst.as_chunks_mut::<32>();
            let n = blocks.len() * 16;
            for (out, inp) in blocks.iter_mut().zip(src[..n].as_chunks::<16>().0) {
                let indices = u8x16::load_array_ref(s, inp);
                let even = lut.swizzle_dyn(indices & 15);
                let odd = lut.swizzle_dyn(indices >> 4);
                let (lo, hi) = even.interleave(odd);
                lo.store_slice(&mut out[..16]);
                hi.store_slice(&mut out[16..]);
            }
            k::expand_alpha_nibbles(tail, &src[n..], palette);
        })
    }
}

fn predict<S: Backend, const MODE: usize>(
    plane: &mut [u32],
    out: usize,
    up: usize,
    n: usize,
) {
    if MODE == 1 {
        if n > 0 {
            let left = plane[out - 1];
            S::left(&mut plane[out..out + n], left);
        }
    } else {
        S::detected()
            .vectorize(|| (Vp8lDsp::scalar().pred_add[MODE])(plane, out, up, n));
    }
}

fn green<S: Backend, const MODE: usize>(row: &mut [u8], above: &[u8], res: &[u32]) {
    S::detected().vectorize(|| (Vp8lDsp::scalar().pred_green[MODE])(row, above, res));
}

fn pair<S: Backend, const MODE: usize>(
    plane: &mut [u32],
    out: usize,
    up: usize,
    below: usize,
    n: usize,
) {
    predict::<S, MODE>(plane, out, up, n);
    predict::<S, MODE>(plane, below, out, n);
}

macro_rules! modes {
    ($f:ident, $s:ty) => {
        [
            $f::<$s, 0>,
            $f::<$s, 1>,
            $f::<$s, 2>,
            $f::<$s, 3>,
            $f::<$s, 4>,
            $f::<$s, 5>,
            $f::<$s, 6>,
            $f::<$s, 7>,
            $f::<$s, 8>,
            $f::<$s, 9>,
            $f::<$s, 10>,
            $f::<$s, 11>,
            $f::<$s, 12>,
            $f::<$s, 13>,
        ]
    };
}

fn table<S: Backend>() -> Vp8lDsp {
    let mut pairs = Vp8lDsp::scalar().pred_add_pair;
    pairs[11] = Some(pair::<S, 11>);
    pairs[12] = Some(pair::<S, 12>);
    pairs[13] = Some(pair::<S, 13>);
    Vp8lDsp {
        pred_add: modes!(predict, S),
        pred_add_pair: pairs,
        pred_green: modes!(green, S),
        map_color32: |row, pal| {
            S::detected().vectorize(|| k::map_color32_pixels(row, pal))
        },
        color_row: |row, mult| S::detected().vectorize(|| k::color_row(row, mult)),
        extract_green: |dst, src| {
            S::detected().vectorize(|| k::extract_green(dst, src))
        },
        add_green: |row| S::detected().vectorize(|| k::add_green(row)),
        blend_row_argb: |dst, src| {
            S::detected().vectorize(|| k::blend_row_argb(dst, src))
        },
        blend_row_argb_premult: |dst, src| {
            S::detected().vectorize(|| k::blend_row_argb_premult(dst, src))
        },
        expand_alpha_nibbles: Some(S::alpha_indices),
    }
}

pub fn init(dsp: &mut Vp8lDsp, flags: CpuFlags) {
    if let Some(t) = crate::with_simd_backend!(flags, |S| table::<S>()) {
        *dsp = t;
    }
}
