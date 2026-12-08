//! Bilinear chroma reconstruction and the VP8 fixed-point RGB matrix.
use fearless_simd::{i16x16, i16x8, prelude::*, u16x16, u16x8, u8x16};

use crate::dsp::yuv::{bpp, UpsampleDst, UpsampleSrc, UPSAMPLE_BLOCK};
use crate::simd::Backend;

#[inline(always)]
fn scale_channels<S: Simd, const BIAS: u16, const FIRST: bool>(
    pixels: fearless_simd::u32x8<S>,
) -> fearless_simd::u32x8<S> {
    use fearless_simd::u32x8;
    let shift = if FIRST == cfg!(target_endian = "little") {
        0
    } else {
        24
    };
    let alpha = (pixels >> shift) & 255;
    let weight = (alpha | (alpha << 16)).bitcast::<u16x16<S>>();
    let words = pixels.bitcast::<u16x16<S>>();
    // Bias 1 truncates the byte product divided by 255; bias 128 rounds it.
    let scale = |x: u16x16<S>| {
        let t = x * weight + BIAS;
        (t + (t >> 8)) >> 8
    };
    let scaled = (scale(words & 255) | (scale(words >> 8) << 8)).bitcast::<u32x8<S>>();
    (scaled & !(255 << shift)) | (alpha << shift)
}

pub fn multiply_plane<S: Backend>(plane: &mut [u8], alpha: &[u8]) {
    use fearless_simd::u8x32;
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            let n = plane.len().min(alpha.len());
            let (pixels, tail) = plane[..n].as_chunks_mut::<32>();
            let (weights, rem) = alpha[..n].as_chunks::<32>();
            for (out, a) in pixels.iter_mut().zip(weights) {
                let p = u8x32::load_array_ref(s, out).bitcast::<u16x16<S>>();
                let a = u8x32::load_array_ref(s, a).bitcast::<u16x16<S>>();
                let round = |product: u16x16<S>| {
                    let (lo, hi) = (product + 128).widening_mul(257);
                    (lo >> 16).narrow(hi >> 16)
                };
                let even = round((p & 255) * (a & 255));
                let odd = round((p >> 8) * (a >> 8));
                (even | (odd << 8)).bitcast::<u8x32<S>>().store_slice(out);
            }
            crate::dsp::yuv::multiply_row(tail, rem, false);
        },
    );
}

pub fn argb_to_uv<S: Backend>(
    u: &mut [u8],
    v: &mut [u8],
    argb: &[u8],
    stride: usize,
    n: usize,
    weight_alpha: bool,
) {
    use fearless_simd::{u32x8, u8x32};
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            let full = n / 16;
            for (i, (up, vp)) in u[..8 * full]
                .as_chunks_mut::<8>()
                .0
                .iter_mut()
                .zip(v[..8 * full].as_chunks_mut::<8>().0)
                .enumerate()
            {
                let pos = 64 * i;
                let top = &argb[pos..pos + 64];
                let bottom = &argb[pos + stride..pos + stride + 64];
                let load = |r: &[u8]| u8x32::from_slice(s, r).bitcast::<u32x8<S>>();
                let top0 = load(&top[..32]);
                let top1 = load(&top[32..]);
                let bot0 = load(&bottom[..32]);
                let bot1 = load(&bottom[32..]);
                // A flat 2×16 block needs one chroma calculation. Keep the
                // alpha-weighted rounding even when every pixel is identical.
                let first = u32x8::splat(s, top0.to_array()[0]);
                if ((top0 ^ first) | (top1 ^ first) | (bot0 ^ first) | (bot1 ^ first))
                    .simd_eq(0)
                    .all_true()
                {
                    crate::dsp::yuv::argb_to_uv(
                        &mut up[..1],
                        &mut vp[..1],
                        &top[..8],
                        0,
                        2,
                        weight_alpha,
                    );
                    *up = [up[0]; 8];
                    *vp = [vp[0]; 8];
                    continue;
                }
                crate::dsp::yuv::argb_to_uv(
                    up,
                    vp,
                    &argb[pos..],
                    stride,
                    16,
                    weight_alpha,
                );
            }
            if !n.is_multiple_of(16) {
                crate::dsp::yuv::argb_to_uv(
                    &mut u[8 * full..],
                    &mut v[8 * full..],
                    &argb[64 * full..],
                    stride,
                    n % 16,
                    weight_alpha,
                );
            }
        },
    );
}

pub fn premultiply_packed<S: Backend, const FIRST: bool>(row: &mut [u8]) {
    use fearless_simd::{u32x8, u8x32};
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            let shift = if FIRST == cfg!(target_endian = "little") {
                0
            } else {
                24
            };
            let (blocks, tail) = row.as_chunks_mut::<128>();
            for block in blocks {
                let pixels: &mut [[u8; 32]; 4] = zerocopy::transmute_mut!(block);
                let words =
                    pixels.map(|p| u8x32::load_array(s, p).bitcast::<u32x8<S>>());
                let [a, b, c, d] = words.map(|p| (p >> shift) & 255);
                if (a & b & c & d).simd_eq(255).all_true() {
                    continue;
                }
                let binary = (((a + 1) | (b + 1) | (c + 1) | (d + 1)) & 254)
                    .simd_eq(0)
                    .all_true();
                for (out, p) in pixels.iter_mut().zip(words) {
                    let scaled = if binary {
                        ((p >> shift) & 255)
                            .simd_eq(255)
                            .select(p, u32x8::splat(s, 0))
                    } else {
                        scale_channels::<S, 1, FIRST>(p)
                    };
                    scaled.bitcast::<u8x32<S>>().store_slice(out);
                }
            }
            let (blocks, tail) = tail.as_chunks_mut::<32>();
            for block in blocks {
                let pixels = u8x32::load_array_ref(s, block).bitcast::<u32x8<S>>();
                scale_channels::<S, 1, FIRST>(pixels)
                    .bitcast::<u8x32<S>>()
                    .store_slice(block);
            }
            crate::dsp::yuv::premultiply_row(tail, FIRST);
        },
    );
}

pub fn pack_24<S: Backend, const BGR: bool>(dst: &mut [u8], src: &[u8]) {
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            let scalar =
                <crate::dsp::Scalar as crate::dsp::yuv::YuvOps>::pack_24::<BGR>;
            if !S::BYTE_SHUFFLE {
                return scalar(dst, src);
            }
            let indices = u8x16::load_array(
                s,
                if BGR {
                    [3, 2, 1, 7, 6, 5, 11, 10, 9, 15, 14, 13, 0, 0, 0, 0]
                } else {
                    [1, 2, 3, 5, 6, 7, 9, 10, 11, 13, 14, 15, 0, 0, 0, 0]
                },
            );
            let blocks = (dst.len() / 3).min(src.len() / 4) / 16;
            let (out, rest) = dst.split_at_mut(blocks * 48);
            let (pixels, tail) = src.split_at(blocks * 64);
            for (d, p) in out
                .as_chunks_mut::<48>()
                .0
                .iter_mut()
                .zip(pixels.as_chunks::<64>().0)
            {
                let four: &[[u8; 16]; 4] = zerocopy::transmute_ref!(p);
                let [a, b, c, e] =
                    four.map(|v| u8x16::load_array(s, v).swizzle_dyn(indices));
                a.store_slice(&mut d[..16]);
                b.store_slice(&mut d[12..28]);
                c.store_slice(&mut d[24..40]);
                d[36..].copy_from_slice(&e.to_array()[..12]);
            }
            scalar(rest, tail);
        },
    );
}

pub fn pack_565<S: Backend, const SWAP: bool>(dst: &mut [u8], src: &[u8]) {
    use fearless_simd::{u32x8, u8x32};
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            let blocks = (dst.len() / 2).min(src.len() / 4) / 16;
            let (pixels, tail) = src.split_at(blocks * 64);
            let (out, rest) = dst.split_at_mut(blocks * 32);
            for (out, pixels) in out
                .as_chunks_mut::<32>()
                .0
                .iter_mut()
                .zip(pixels.as_chunks::<64>().0)
            {
                let halves: &[[u8; 32]; 2] = zerocopy::transmute_ref!(pixels);
                let [lo, hi] = halves.map(|p| {
                    let v = u8x32::load_array(s, p).bitcast::<u32x8<S>>();
                    if cfg!(target_endian = "little") {
                        (v & 0xf800) | ((v >> 13) & 0x07e0) | (v >> 27)
                    } else {
                        ((v >> 8) & 0xf800) | ((v >> 5) & 0x07e0) | ((v >> 3) & 31)
                    }
                });
                let words = lo.relaxed_narrow(hi);
                let words = if SWAP != cfg!(target_endian = "little") {
                    (words << 8) | (words >> 8)
                } else {
                    words
                };
                words.bitcast::<u8x32<S>>().store_slice(out);
            }
            <crate::dsp::Scalar as crate::dsp::yuv::YuvOps>::pack_565::<SWAP>(
                rest, tail,
            );
        },
    );
}

pub fn pack_4444<S: Backend, const SWAP: bool>(dst: &mut [u8], src: &[u8]) {
    use fearless_simd::{u32x8, u8x32};
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            let n = (dst.len() / 2).min(src.len() / 4) / 16;
            let (head, tail) = src.split_at(n * 64);
            let (out, rest) = dst.split_at_mut(n * 32);
            for (d, chunk) in out
                .as_chunks_mut::<32>()
                .0
                .iter_mut()
                .zip(head.as_chunks::<64>().0)
            {
                let pack = |p: u8x32<S>| {
                    let p = p.bitcast::<u32x8<S>>();
                    // Pair the nibbles in memory order, RG and BA (or BA and RG).
                    let rotate_right = SWAP != cfg!(target_endian = "little");
                    let paired = if rotate_right {
                        (p >> 8) | (p << 24)
                    } else {
                        (p << 8) | (p >> 24)
                    };
                    let words = paired.bitcast::<u16x16<S>>();
                    if cfg!(target_endian = "little") {
                        (words & 0xf0) | (words >> 12)
                    } else {
                        ((words >> 8) & 0xf0) | ((words >> 4) & 15)
                    }
                };
                let halves: &[[u8; 32]; 2] = zerocopy::transmute_ref!(chunk);
                let [a, b] = halves.map(|part| pack(u8x32::load_array(s, part)));
                a.narrow(b).store_slice(d);
            }
            <crate::dsp::Scalar as crate::dsp::yuv::YuvOps>::pack_4444::<SWAP>(
                rest, tail,
            );
        },
    );
}

pub fn premultiply_4444<S: Backend, const SWAP: bool>(row: &mut [u8]) {
    use fearless_simd::u8x32;
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            let order = |v: u16x16<S>| {
                if SWAP != cfg!(target_endian = "little") {
                    (v << 8) | (v >> 8)
                } else {
                    v
                }
            };
            let (blocks, tail) = row.as_chunks_mut::<32>();
            for block in blocks {
                let pixels =
                    order(u8x32::load_array_ref(s, block).bitcast::<u16x16<S>>());
                let alpha = pixels & 15;
                // For a product of two nibbles (0..=225), multiplying by 145
                // and shifting 11 gives the high output nibble of the original
                // fixed-point expression: product * 17 * 0x1111 >> 20.
                let weight = alpha * 145;
                let channel = |shift| (((pixels >> shift) & 15) * weight) >> 11;
                let result =
                    (channel(12) << 12) | (channel(8) << 8) | (channel(4) << 4) | alpha;
                order(result).bitcast::<u8x32<S>>().store_slice(block);
            }
            crate::dsp::yuv::premultiply_row_4444(tail, SWAP);
        },
    );
}

pub fn premultiply_argb<S: Backend>(row: &mut [u8], inverse: bool) {
    use fearless_simd::{u32x8, u8x32};
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            if cfg!(target_endian = "big") {
                return crate::dsp::yuv::premultiply_argb_row(row, inverse);
            }
            let (chunks, tail) = row.as_chunks_mut::<32>();
            if inverse {
                for bytes in chunks {
                    let pixels = u8x32::load_array(s, *bytes).bitcast::<u32x8<S>>();
                    let a = pixels & 255;
                    if a.simd_eq(255).all_true() {
                        continue;
                    }
                    // Binary alpha preserves opaque pixels and clears transparent ones.
                    if (a.simd_eq(0) | a.simd_eq(255)).all_true() {
                        *bytes = (pixels & (u32x8::splat(s, 0) - (a & 1)))
                            .bitcast::<u8x32<S>>()
                            .to_array();
                    } else {
                        crate::dsp::yuv::premultiply_argb_row(bytes, true);
                    }
                }
                return crate::dsp::yuv::premultiply_argb_row(tail, true);
            }
            for bytes in chunks {
                let pixels = u8x32::load_array(s, *bytes).bitcast::<u32x8<S>>();
                scale_channels::<S, 128, true>(pixels)
                    .bitcast::<u8x32<S>>()
                    .store_slice(bytes);
            }
            crate::dsp::yuv::premultiply_argb_row(tail, false);
        },
    );
}

#[inline(always)]
fn samples<S: Simd>(s: S, row: &[u8]) -> u16x8<S> {
    let bytes: &[u8; 8] = row.first_chunk().expect("eight chroma samples");
    fearless_simd::u64x2::load_array(s, [u64::from_ne_bytes(*bytes), 0])
        .bitcast::<u8x16<S>>()
        .widen()
        .0
}

#[inline(always)]
fn interpolate<S: Simd>(s: S, top: &[u8], bottom: &[u8]) -> [[u16x16<S>; 2]; 2] {
    let load = |row: &[u8]| {
        let (lo, hi) = u8x16::from_slice(s, &row[..16]).widen();
        lo.combine(hi)
    };
    let tl = load(top);
    let tr = load(&top[1..]);
    let bl = load(bottom);
    let br = load(&bottom[1..]);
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
    // Keep the high half of each product in its original lane.
    i16x16::load_array(
        x.simd,
        (x << 8)
            .to_array()
            .map(|v| ((u32::from(v) * u32::from(k)) >> 16) as i16),
    )
}

#[inline(always)]
fn pixels<S: Backend, const L: usize>(
    s: S,
    y: &[u8],
    u: u16x16<S>,
    v: u16x16<S>,
    dst: &mut [u8],
) {
    let (yl, yh) = u8x16::from_slice(s, &y[..16]).widen();
    let yy = product(yl.combine(yh), 19077);
    let clip = |v: i16x16<S>| (v >> 6).max(0).min(255).bitcast::<u16x16<S>>();
    let r = clip(yy + (product(v, 26149) - 14234));
    let g = clip(yy + 8708 - product(u, 6419) - product(v, 13320));
    // The blue sum can exceed i16::MAX. Every such value clips to 255.
    let b = clip(yy.saturating_add(product(u, 33050) - 17685));
    if cfg!(target_arch = "x86_64") && S::BYTE_SHUFFLE {
        use zerocopy::IntoBytes;
        // Each word holds two channels. Interleaving words packs sixteen
        // pixels directly into two AVX2 stores.
        let (lo, hi) = match L {
            0 => ((r << 8) | 255, g | (b << 8)),
            1 | 3 => (r | (g << 8), b | 0xff00),
            _ => (b | (g << 8), r | 0xff00),
        };
        let (first, last) = lo.interleave(hi);
        if bpp(L) == 4 {
            dst[..32].copy_from_slice(first.to_array().as_bytes());
            dst[32..64].copy_from_slice(last.to_array().as_bytes());
        } else {
            // Four RGB pixels occupy twelve bytes. The next group replaces the
            // four spare bytes of each wide store; the final store is exact.
            let indices = u8x16::load_array(
                s,
                [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 0, 0, 0, 0],
            );
            let (a, b) = first.split();
            let (c, d) = last.split();
            let pack = |v: u16x8<S>| v.bitcast::<u8x16<S>>().swizzle_dyn(indices);
            pack(a).store_slice(&mut dst[..16]);
            pack(b).store_slice(&mut dst[12..28]);
            pack(c).store_slice(&mut dst[24..40]);
            dst[36..48].copy_from_slice(&pack(d).to_array()[..12]);
        }
        return;
    }
    let narrow = |v: u16x16<S>| {
        let (lo, hi) = v.split();
        lo.relaxed_narrow(hi)
    };
    let (r, g, b) = (narrow(r), narrow(g), narrow(b));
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
    crate::simd::store_four(lanes, &mut dst[..64]);
}

#[inline(always)]
fn convert_block<S: Backend, const L: usize>(
    s: S,
    y: &[u8],
    out: &mut [u8],
    u: [u16x16<S>; 2],
    v: [u16x16<S>; 2],
) {
    let y = &y[..32];
    let (left, right) = out[..32 * bpp(L)].split_at_mut(16 * bpp(L));
    pixels::<S, L>(s, y, u[0], v[0], left);
    pixels::<S, L>(s, &y[16..], u[1], v[1], right);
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
            for block in 0..blocks {
                let x = block * UPSAMPLE_BLOCK;
                let c = x / 2;
                let [tu, bu] =
                    interpolate(s, &src.top_u[c..][..17], &src.cur_u[c..][..17]);
                let [tv, bv] =
                    interpolate(s, &src.top_v[c..][..17], &src.cur_v[c..][..17]);
                convert_block::<S, L>(
                    s,
                    &src.top_y[x..],
                    &mut dst.top[x * bpp(L)..],
                    tu,
                    tv,
                );
                if let (Some(y), Some(out)) = (src.bottom_y, dst.bottom.as_deref_mut())
                {
                    convert_block::<S, L>(s, &y[x..], &mut out[x * bpp(L)..], bu, bv);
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
                        lo.combine(hi)
                    } else {
                        let (lo, hi) = u8x16::from_slice(s, &plane[x..x + 16]).widen();
                        lo.combine(hi)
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
