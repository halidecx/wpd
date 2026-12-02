//! Bilinear chroma reconstruction and the VP8 fixed-point RGB matrix.
use fearless_simd::{i16x16, i16x8, prelude::*, u16x16, u16x8, u8x16};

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
fn product<S: Simd>(x: u16x16<S>, k: u16) -> i16x16<S> {
    let (lo, hi) = (x << 8).widening_mul(k);
    (lo >> 16).narrow(hi >> 16).bitcast()
}

#[inline(always)]
fn pixels<S: Simd, const L: usize>(
    s: S,
    y: &[u8],
    u: [u16x8<S>; 2],
    v: [u16x8<S>; 2],
    dst: &mut [u8],
) {
    let (yl, yh) = u8x16::from_slice(s, &y[..16]).widen();
    let (yy, u, v) = (
        product(yl.combine(yh), 19077),
        u[0].combine(u[1]),
        v[0].combine(v[1]),
    );
    // Bias by 128 in Q6, then saturate to signed bytes and unbias.
    let convert = |c: i16x16<S>| {
        let (lo, hi) = (c >> 6).split();
        lo.saturating_narrow(hi).bitcast::<u8x16<S>>() ^ 128
    };
    let r = convert(yy + (product(v, 26149) - 22426));
    let g = convert(yy + 516 - product(u, 6419) - product(v, 13320));
    let b = convert(yy + (product(u, 33050) - 25877));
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

#[inline(always)]
fn wide<S: Simd>(v: i16x8<S>) -> fearless_simd::i32x8<S> {
    let (lo, hi) = v.widen();
    lo.combine(hi)
}

pub fn horizontal<S: Backend, const N: usize>(
    dst: &mut [i16],
    src: &[u8],
    coeffs: &[i16; N],
    tail: crate::dsp::yuv::ChromaHorizontalFn,
) {
    use fearless_simd::i32x8;
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            let (blocks, rest) = dst.as_chunks_mut::<16>();
            for (k, block) in blocks.iter_mut().enumerate() {
                let row = &src[k * 8..][..8 + N];
                if N == 4 {
                    let left = samples(s, &row[1..]).bitcast::<i16x8<S>>();
                    let center =
                        samples(s, &row[2..]).bitcast::<i16x8<S>>() * coeffs[1] - 8192;
                    let right = samples(s, &row[3..]).bitcast::<i16x8<S>>();
                    let even = center + left * coeffs[2] + right * coeffs[0];
                    let odd = center + right * coeffs[2] + left * coeffs[0];
                    let (a, b) = even.interleave(odd);
                    a.store_slice(&mut block[..8]);
                    b.store_slice(&mut block[8..]);
                    continue;
                }
                let mut even = i32x8::splat(s, 128);
                let mut odd = even;
                let mut prev = wide(samples(s, row).bitcast());
                for i in 0..N {
                    let next = wide(samples(s, &row[i + 1..]).bitcast());
                    even += prev * i32::from(coeffs[N - i - 1]);
                    odd += next * i32::from(coeffs[i]);
                    prev = next;
                }
                even >>= 8;
                odd >>= 8;
                let (el, eh) = even.split();
                let (ol, oh) = odd.split();
                let (a, b) = el.narrow(eh).interleave(ol.narrow(oh));
                a.store_slice(&mut block[..8]);
                b.store_slice(&mut block[8..]);
            }
            tail(rest, &src[blocks.len() * 8..]);
        },
    );
}

#[inline(always)]
fn filter<S: Simd, const N: usize>(
    s: S,
    rows: &[&[i16]; N],
    c: &[i32; N],
    x: usize,
) -> fearless_simd::i32x8<S> {
    let mut sum = fearless_simd::i32x8::splat(s, if N == 4 { 32 } else { 8192 });
    for t in 0..N {
        sum += wide(i16x8::from_slice(s, &rows[t][x..x + 8])) * c[t];
    }
    if N == 4 {
        sum >> 6
    } else {
        (sum >> 14) - 8192
    }
}

pub fn convolution<S: Backend, const N: usize, const L: usize>(
    dst: &mut [u8],
    y: &[u8],
    u: &[&[i16]; N],
    v: &[&[i16]; N],
    odd: bool,
    coeffs: &[i16; N],
    tail: crate::dsp::yuv::ChromaRowFn<N>,
) {
    use fearless_simd::i32x8;
    use zerocopy::IntoBytes;
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            let count = (dst.len() / bpp(L)).min(y.len());
            let n = count / 8 * 8;
            let c: [i32; N] = core::array::from_fn(|t| {
                i32::from(coeffs[if odd { t } else { N - 1 - t }])
            });
            let u = u.map(|r| &r[..count]);
            let v = v.map(|r| &r[..count]);
            for x in (0..n).step_by(8) {
                let u = filter(s, &u, &c, x);
                let v = filter(s, &v, &c, x);
                let yy = (wide(samples(s, &y[x..]).bitcast()) - 16) * (19077 * 64)
                    + (1 << 19);
                let clip = |v: i32x8<S>| (v >> 20).max(0).min(255);
                let r = clip(yy + v * 26149);
                let g = clip(yy - u * 6419 - v * 13320);
                let b = clip(yy + u * 33050);
                let out = &mut dst[x * bpp(L)..][..8 * bpp(L)];
                if cfg!(target_endian = "little") && (bpp(L) == 4 || S::BYTE_SHUFFLE) {
                    let packed = match L {
                        0 => (b << 24) | (g << 16) | (r << 8) | 255,
                        1 | 3 => r | (g << 8) | (b << 16) | (255u32 << 24) as i32,
                        _ => b | (g << 8) | (r << 16) | (255u32 << 24) as i32,
                    };
                    if bpp(L) == 4 {
                        out.copy_from_slice(packed.to_array().as_bytes());
                    } else {
                        let (lo, hi) = packed.split();
                        let indices = u8x16::load_array(
                            s,
                            [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 0, 0, 0, 0],
                        );
                        for (d, four) in
                            out.as_chunks_mut::<12>().0.iter_mut().zip([lo, hi])
                        {
                            let rgb = four.bitcast::<u8x16<S>>().swizzle_dyn(indices);
                            d.copy_from_slice(&rgb.to_array()[..12]);
                        }
                    }
                } else {
                    let (r, g, b) = (r.to_array(), g.to_array(), b.to_array());
                    for (i, p) in out.chunks_exact_mut(bpp(L)).enumerate() {
                        let (r, g, b) = (r[i] as u8, g[i] as u8, b[i] as u8);
                        match L {
                            0 => p.copy_from_slice(&[255, r, g, b]),
                            1 => p.copy_from_slice(&[r, g, b, 255]),
                            2 => p.copy_from_slice(&[b, g, r, 255]),
                            3 => p.copy_from_slice(&[r, g, b]),
                            _ => p.copy_from_slice(&[b, g, r]),
                        }
                    }
                }
            }
            if n < count {
                tail(
                    &mut dst[n * bpp(L)..],
                    &y[n..],
                    &u.map(|r| &r[n..]),
                    &v.map(|r| &r[n..]),
                    odd,
                );
            }
        },
    );
}
