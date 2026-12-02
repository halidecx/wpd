//! Bilinear chroma reconstruction and the VP8 fixed-point RGB matrix.
use fearless_simd::{i16x8, prelude::*, u16x8, u8x16};

use crate::dsp::yuv::{bpp, UpsampleDst, UpsampleSrc, UPSAMPLE_BLOCK};
use crate::simd::Backend;

#[inline(always)]
fn samples<S: Simd>(s: S, row: &[u8]) -> u16x8<S> {
    let bytes: &[u8; 8] = row.first_chunk().expect("eight chroma samples");
    fearless_simd::u64x2::load_array(s, [u64::from_ne_bytes(*bytes), 0])
        .bitcast::<u8x16<S>>()
        .widen()
        .0
}

#[inline(always)]
fn interpolate<S: Simd>(s: S, top: &[u8], bottom: &[u8]) -> [[u16x8<S>; 2]; 2] {
    let tl = samples(s, top);
    let tr = samples(s, &top[1..]);
    let bl = samples(s, bottom);
    let br = samples(s, &bottom[1..]);
    let a = tr + bl;
    let b = tl + br;
    let sum = a + b + 8;
    let d12 = (sum + a * 2) >> 3;
    let d03 = (sum + b * 2) >> 3;
    let (t0, t1) = ((d12 + tl) >> 1).interleave((d03 + tr) >> 1);
    let (b0, b1) = ((d03 + bl) >> 1).interleave((d12 + br) >> 1);
    [[t0, t1], [b0, b1]]
}

#[inline(always)]
fn product<S: Simd>(x: u16x8<S>, k: u16) -> u16x8<S> {
    let (lo, hi) = (x << 8).widening_mul(k);
    (lo >> 16).narrow(hi >> 16)
}

#[inline(always)]
fn rgb<S: Simd>(y: u16x8<S>, u: u16x8<S>, v: u16x8<S>) -> [u16x8<S>; 3] {
    let yy: i16x8<S> = product(y, 19077).bitcast();
    let r: i16x8<S> = (product(v, 26149) - 14234).bitcast();
    let b: i16x8<S> = (product(u, 33050) - 17685).bitcast();
    let g: i16x8<S> = (product(u, 6419) + product(v, 13320)).bitcast();
    [yy + r, yy + 8708 - g, yy.saturating_add(b)]
        .map(|v| ((v >> 6).max(0).min(255)).bitcast())
}

#[inline(always)]
fn pixels<S: Simd, const L: usize>(
    s: S,
    y: &[u8],
    u: [u16x8<S>; 2],
    v: [u16x8<S>; 2],
    dst: &mut [u8],
) {
    let [rl, gl, bl] = rgb(samples(s, y), u[0], v[0]);
    let [rh, gh, bh] = rgb(samples(s, &y[8..]), u[1], v[1]);
    let (r, g, b) = (rl.narrow(rh), gl.narrow(gh), bl.narrow(bh));
    let a = u8x16::splat(s, 255);
    let lanes = match L {
        0 => [a, r, g, b],
        1 => [r, g, b, a],
        2 => [b, g, r, a],
        _ => {
            let (r, g, b) = (r.to_array(), g.to_array(), b.to_array());
            for (i, p) in dst[..48].as_chunks_mut::<3>().0.iter_mut().enumerate() {
                *p = if L == 3 {
                    [r[i], g[i], b[i]]
                } else {
                    [b[i], g[i], r[i]]
                };
            }
            return;
        }
    };
    u8x16::store_four_interleaved(lanes, &mut dst[..64]);
}

pub fn upsample<S: Backend, const L: usize>(
    src: &UpsampleSrc<'_>,
    dst: &mut UpsampleDst<'_>,
    blocks: usize,
) {
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            for x in (0..blocks * UPSAMPLE_BLOCK).step_by(16) {
                let c = x / 2;
                let [tu, bu] = interpolate(s, &src.top_u[c..], &src.cur_u[c..]);
                let [tv, bv] = interpolate(s, &src.top_v[c..], &src.cur_v[c..]);
                pixels::<S, L>(s, &src.top_y[x..], tu, tv, &mut dst.top[x * bpp(L)..]);
                if let (Some(y), Some(out)) = (src.bottom_y, dst.bottom.as_deref_mut())
                {
                    pixels::<S, L>(s, &y[x..], bu, bv, &mut out[x * bpp(L)..]);
                }
            }
        },
    );
}

pub fn point<S: Backend, const L: usize, const SUB: usize>(
    dst: &mut [u8],
    y: &[u8],
    u: &[u8],
    v: &[u8],
) {
    use crate::dsp::yuv::{yuv420_row, yuv444_row};
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            let count = (dst.len() / bpp(L))
                .min(y.len())
                .min(u.len().min(v.len()).saturating_mul(SUB));
            let n = count / 16 * 16;
            for x in (0..n).step_by(16) {
                let chroma = |plane: &[u8]| {
                    if SUB == 2 {
                        let a = samples(s, &plane[x / 2..]);
                        let (lo, hi) = a.interleave(a);
                        [lo, hi]
                    } else {
                        let (lo, hi) = u8x16::from_slice(s, &plane[x..x + 16]).widen();
                        [lo, hi]
                    }
                };
                pixels::<S, L>(
                    s,
                    &y[x..],
                    chroma(u),
                    chroma(v),
                    &mut dst[x * bpp(L)..],
                );
            }
            let dst = &mut dst[n * bpp(L)..count * bpp(L)];
            if SUB == 2 {
                yuv420_row::<L>(dst, &y[n..], &u[n / 2..], &v[n / 2..]);
            } else {
                yuv444_row::<L>(dst, &y[n..], &u[n..], &v[n..]);
            }
        },
    );
}
