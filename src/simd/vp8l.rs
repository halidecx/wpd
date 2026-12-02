use fearless_simd::prelude::*;
use fearless_simd::u8x16;
use zerocopy::IntoBytes;

use crate::cpu::CpuFlags;
use crate::dsp::vp8l::{self as k, LosslessOps, Vp8lDsp};
use crate::simd::Backend;

#[inline(always)]
fn pixel<S: Simd>(s: S, x: u32) -> u8x16<S> {
    fearless_simd::u32x4::load_array(s, [x, 0, 0, 0]).bitcast()
}

#[inline(always)]
fn low_pixel<S: Simd>(p: u8x16<S>) -> u32 {
    p.bitcast::<fearless_simd::u32x4<S>>().to_array()[0]
}

#[inline(always)]
fn distance<S: Simd>(a: u8x16<S>, b: u8x16<S>) -> fearless_simd::u32x4<S> {
    let d = (a.max(b) - a.min(b)).bitcast::<fearless_simd::u32x4<S>>();
    let pairs = (d & 0x00ff00ff) + ((d >> 8) & 0x00ff00ff);
    (pairs & 0xffff) + (pairs >> 16)
}

#[inline(always)]
fn step<S: Simd, const MODE: usize>(
    l: u8x16<S>,
    t: u8x16<S>,
    tl: u8x16<S>,
) -> u8x16<S> {
    if MODE == 11 {
        distance(l, tl)
            .simd_le(distance(t, tl))
            .select(t.bitcast::<fearless_simd::u32x4<S>>(), l.bitcast())
            .bitcast()
    } else if MODE == 12 {
        l.saturating_add(t.saturating_sub(tl))
            .saturating_sub(tl.saturating_sub(t))
    } else {
        let avg = (l & t) + ((l ^ t) >> 1);
        avg.saturating_add(avg.saturating_sub(tl) >> 1)
            .saturating_sub(tl.saturating_sub(avg) >> 1)
    }
}

#[inline(always)]
fn predictor<S: Simd, const MODE: usize>(
    s: S,
    out: &mut [u32],
    upper: &[u32],
    left: u32,
    top_left: u32,
) {
    let mut l = pixel(s, left);
    let mut tl = pixel(s, top_left);
    for (o, &top) in out.iter_mut().zip(upper) {
        let t = pixel(s, top);
        l = step::<S, MODE>(l, t, tl) + pixel(s, *o);
        *o = low_pixel(l);
        tl = t;
    }
}

// The lower pixel trails the upper one by a column. Its top is already
// available, so both carried predictors can run in the same register.
#[inline(always)]
fn paired<S: Simd, const MODE: usize>(
    s: S,
    out: &mut [u32],
    below: &mut [u32],
    upper: &[u32],
    seeds: [u32; 3],
) {
    if out.is_empty() {
        return;
    }
    let [left, lower_left, top_left] = seeds;
    let pair =
        |a, b| fearless_simd::u32x4::load_array(s, [a, b, 0, 0]).bitcast::<u8x16<S>>();
    predictor::<S, MODE>(s, &mut out[..1], upper, left, top_left);
    let mut l = pair(out[0], lower_left);
    let mut tl = pair(upper[0], left);
    let mut top = out[0];
    for ((o, b), &u) in out[1..].iter_mut().zip(below.iter_mut()).zip(&upper[1..]) {
        let t = pair(u, top);
        l = step::<S, MODE>(l, t, tl) + pair(*o, *b);
        let [x, y, _, _] = l.bitcast::<fearless_simd::u32x4<S>>().to_array();
        *o = x;
        *b = y;
        top = x;
        tl = t;
    }
    let n = out.len() - 1;
    let left = if n == 0 { lower_left } else { below[n - 1] };
    let tl = if n == 0 { seeds[0] } else { out[n - 1] };
    predictor::<S, MODE>(s, &mut below[n..], &out[n..], left, tl);
}

#[inline(always)]
fn color<S: Backend>(s: S, row: &mut [u32], mult: u32) {
    let [_, rb, gb, gr] = mult.to_ne_bytes().map(|b| i16::from(b as i8));
    if !cfg!(target_endian = "little") || !S::BYTE_SHUFFLE {
        return k::color_row(row, mult);
    }
    // Each 16-bit lane holds A:R or G:B in memory order. Broadcast the
    // signed green channel to both lanes, then apply red's correction to blue.
    let weights = fearless_simd::i16x16::load_array(
        s,
        [
            gr, gb, gr, gb, gr, gb, gr, gb, gr, gb, gr, gb, gr, gb, gr, gb,
        ],
    );
    let idx = fearless_simd::u8x32::load_array(
        s,
        core::array::from_fn(|i| ((i / 4) * 4 + 2) as u8),
    );
    let (chunks, tail) = row.as_chunks_mut::<8>();
    for chunk in chunks {
        let px = fearless_simd::u8x32::from_slice(s, chunk.as_bytes());
        let green = px.swizzle_dyn(idx).bitcast::<fearless_simd::i16x16<S>>() >> 8;
        let correction =
            (((green * weights) >> 5) << 8).bitcast::<fearless_simd::u8x32<S>>();
        let px = px + correction;
        let red = (px.bitcast::<fearless_simd::u32x8<S>>() << 16)
            .bitcast::<fearless_simd::i16x16<S>>()
            >> 8;
        let blue_delta = (((red * rb) >> 5) << 8).bitcast::<fearless_simd::u8x32<S>>();
        (px + blue_delta).store_slice(chunk.as_mut_bytes());
    }
    k::color_row(tail, mult);
}

impl<S: Backend> LosslessOps for S {
    fn nonlinear<const MODE: usize>(
        out: &mut [u32],
        upper: &[u32],
        left: u32,
        tl: u32,
    ) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || predictor::<S, MODE>(s, out, upper, left, tl),
        );
    }
    fn pair<const MODE: usize>(
        out: &mut [u32],
        below: &mut [u32],
        upper: &[u32],
        seeds: [u32; 3],
    ) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || paired::<S, MODE>(s, out, below, upper, seeds),
        );
    }
    fn color(row: &mut [u32], mult: u32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || color(s, row, mult),
        );
    }

    #[inline]
    fn left(out: &mut [u32], mut seed: u32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || {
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
            },
        )
    }

    fn alpha_indices(dst: &mut [u8], src: &[u8], palette: &[u8; 16]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || {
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
            },
        )
    }
}

fn predict<S: Backend, const MODE: usize>(
    plane: &mut [u32],
    out: usize,
    up: usize,
    n: usize,
) {
    if MODE >= 11 && n > 0 {
        let (head, tail) = plane.split_at_mut(out);
        S::nonlinear::<MODE>(&mut tail[..n], &head[up..], head[out - 1], head[up - 1]);
    } else if MODE == 1 {
        if n > 0 {
            let left = plane[out - 1];
            S::left(&mut plane[out..out + n], left);
        }
    } else {
        S::detected().vectorize(
            #[inline(always)]
            || (Vp8lDsp::scalar().pred_add[MODE])(plane, out, up, n),
        );
    }
}

fn green<S: Backend, const MODE: usize>(row: &mut [u8], above: &[u8], res: &[u32]) {
    S::detected().vectorize(
        #[inline(always)]
        || (Vp8lDsp::scalar().pred_green[MODE])(row, above, res),
    );
}

fn pair<S: Backend, const MODE: usize>(
    plane: &mut [u32],
    out: usize,
    up: usize,
    below: usize,
    n: usize,
) {
    if n == 0 {
        return;
    }
    let seeds = [plane[out - 1], plane[below - 1], plane[up - 1]];
    let (top, bottom) = plane.split_at_mut(below);
    let (above, row) = top.split_at_mut(out);
    S::pair::<MODE>(&mut row[..n], &mut bottom[..n], &above[up..up + n], seeds);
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
            S::detected().vectorize(
                #[inline(always)]
                || k::map_color32_pixels(row, pal),
            )
        },
        color_row: S::color,
        extract_green: |dst, src| {
            S::detected().vectorize(
                #[inline(always)]
                || k::extract_green(dst, src),
            )
        },
        add_green: |row| {
            S::detected().vectorize(
                #[inline(always)]
                || k::add_green(row),
            )
        },
        blend_row_argb: |dst, src| {
            S::detected().vectorize(
                #[inline(always)]
                || k::blend_row_argb(dst, src),
            )
        },
        blend_row_argb_premult: |dst, src| {
            S::detected().vectorize(
                #[inline(always)]
                || k::blend_row_argb_premult(dst, src),
            )
        },
        expand_alpha_nibbles: S::BYTE_SHUFFLE.then_some(S::alpha_indices),
    }
}

pub fn init(dsp: &mut Vp8lDsp, flags: CpuFlags) {
    if let Some(t) = crate::with_simd_backend!(flags, |S| table::<S>()) {
        *dsp = t;
    }
}
