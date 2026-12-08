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
    (a.max(b) - a.min(b))
        .pairwise_widening_add()
        .pairwise_widening_add()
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
    // A run of zero residuals over identical left and top-left samples
    // reproduces the upper row exactly in modes 11 and 12.
    let mut copied = 0;
    if MODE != 13 && left == top_left {
        for (dst, src) in out
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .zip(upper.as_chunks::<16>().0)
        {
            if dst.iter().any(|&x| x != 0) {
                break;
            }
            *dst = *src;
            copied += 16;
        }
    }
    let (left, top_left) = if copied > 0 {
        (upper[copied - 1], upper[copied - 1])
    } else {
        (left, top_left)
    };
    let out = &mut out[copied..];
    let upper = &upper[copied..];
    let mut l = pixel(s, left);
    let mut tl = pixel(s, top_left);
    for (o, &top) in out.iter_mut().zip(upper) {
        let t = pixel(s, top);
        l = step::<S, MODE>(l, t, tl) + pixel(s, *o);
        *o = low_pixel(l);
        tl = t;
    }
}

// Keep the top row four pixels ahead. The two carries then advance
// independently inside each group, including for modes that read top-left.
#[inline(always)]
fn paired<S: Simd, const MODE: usize>(
    s: S,
    out: &mut [u32],
    below: &mut [u32],
    upper: &[u32],
    seeds: [u32; 3],
) {
    let [left, lower_left, tl] = seeds;
    if MODE != 13
        && left == tl
        && lower_left == left
        && out.iter().all(|&x| x == 0)
        && below.iter().all(|&x| x == 0)
    {
        out.copy_from_slice(upper);
        below.copy_from_slice(upper);
        return;
    }
    let n = out.len();
    if n < 8 {
        predictor::<S, MODE>(s, out, upper, left, tl);
        predictor::<S, MODE>(s, below, out, lower_left, left);
        return;
    }
    let quad =
        |a, b| fearless_simd::u32x4::load_array(s, [a, b, 0, 0]).bitcast::<u8x16<S>>();
    predictor::<S, MODE>(s, &mut out[..4], upper, left, tl);
    let mut carry = quad(out[3], lower_left);
    let mut corner = quad(upper[3], left);
    let full = n / 4 * 4;
    for start in (4..full).step_by(4) {
        let (done, rest) = out.split_at_mut(start);
        let prev = &done[start - 4..];
        for j in 0..4 {
            let t = quad(upper[start + j], prev[j]);
            let b = &mut below[start + j - 4];
            carry = step::<S, MODE>(carry, t, corner) + quad(rest[j], *b);
            let [x, y, _, _] = carry.bitcast::<fearless_simd::u32x4<S>>().to_array();
            rest[j] = x;
            *b = y;
            corner = t;
        }
    }
    let [top_left, bot_left, _, _] =
        carry.bitcast::<fearless_simd::u32x4<S>>().to_array();
    predictor::<S, MODE>(
        s,
        &mut out[full..],
        &upper[full..],
        top_left,
        upper[full - 1],
    );
    predictor::<S, MODE>(
        s,
        &mut below[full - 4..],
        &out[full - 4..],
        bot_left,
        out[full - 5],
    );
}

#[inline(always)]
fn color<S: Backend>(s: S, row: &mut [u32], mult: u32) {
    let [_, rb, gb, gr] = mult.to_ne_bytes().map(|b| i16::from(b as i8));
    if !cfg!(target_endian = "little") {
        return k::color_row(row, mult);
    }
    // Each 16-bit lane holds A:R or G:B in memory order. Broadcast the
    // signed green channel to both lanes, then apply red's correction to blue.
    // The high byte of (sample * weight * 8) is the required delta modulo 256.
    let weights = fearless_simd::u32x8::splat(
        s,
        u32::from((gr << 3) as u16) | (u32::from((gb << 3) as u16) << 16),
    )
    .bitcast::<fearless_simd::i16x16<S>>();
    let (chunks, tail) = row.as_chunks_mut::<8>();
    let add_blue = |px: fearless_simd::u8x32<S>| {
        let red = (px.bitcast::<fearless_simd::u32x8<S>>() << 16)
            .bitcast::<fearless_simd::i16x16<S>>()
            >> 8;
        let delta = ((red * (rb << 3)).bitcast::<fearless_simd::u32x8<S>>()
            & 0xff000000)
            .bitcast::<fearless_simd::u8x32<S>>();
        px + delta
    };
    if gr == 0 && gb == 0 {
        for chunk in chunks {
            add_blue(fearless_simd::u8x32::from_slice(s, chunk.as_bytes()))
                .store_slice(chunk.as_mut_bytes());
        }
        return k::color_row(tail, mult);
    }
    for chunk in chunks {
        let px = fearless_simd::u8x32::from_slice(s, chunk.as_bytes());
        let g = px.bitcast::<fearless_simd::u32x8<S>>() & 0x00ff0000;
        let green = ((g >> 8) | (g << 8)).bitcast::<fearless_simd::i16x16<S>>() >> 8;
        let correction = ((green * weights).bitcast::<fearless_simd::u32x8<S>>()
            & 0xff00ff00)
            .bitcast::<fearless_simd::u8x32<S>>();
        let px = px + correction;
        let corrected = if rb == 0 { px } else { add_blue(px) };
        corrected.store_slice(chunk.as_mut_bytes());
    }
    k::color_row(tail, mult);
}

const RECIPROCAL: [u32; 256] = {
    let mut table = [0; 256];
    let mut a = 1;
    while a < 256 {
        table[a] = (1 << 24) / a as u32;
        a += 1;
    }
    table
};

#[inline(always)]
fn blend<S: Simd, const PRE: bool>(s: S, dst: &mut [u8], src: &[u8]) {
    use fearless_simd::{u32x8, u8x32};
    let n = dst.len().min(src.len()) / 128 * 128;
    if PRE || n == 0 {
        return blend_groups::<S, PRE>(s, dst, src);
    }
    let (out, out_tail) = dst.split_at_mut(n);
    let (input, in_tail) = src.split_at(n);
    for (out, input) in out
        .as_chunks_mut::<128>()
        .0
        .iter_mut()
        .zip(input.as_chunks::<128>().0)
    {
        let vectors: &[[u8; 32]; 4] = zerocopy::transmute_ref!(input);
        let [p0, p1, p2, p3] =
            vectors.map(|v| u8x32::load_array(s, v).bitcast::<u32x8<S>>());
        if ((p0 | p1 | p2 | p3) & 255).simd_eq(0).all_true() {
            continue;
        }
        if ((p0 & p1 & p2 & p3) & 255).simd_eq(255).all_true() {
            *out = *input;
            continue;
        }
        // Adding one to an alpha of 0 or 255 leaves bits 1..7 clear.
        // A binary run can composite all 32 pixels without any multiplies.
        if (((p0 + 1) | (p1 + 1) | (p2 + 1) | (p3 + 1)) & 254)
            .simd_eq(0)
            .all_true()
        {
            for (d, top) in out.as_chunks_mut::<32>().0.iter_mut().zip([p0, p1, p2, p3])
            {
                let bottom = u8x32::load_array_ref(s, d).bitcast::<u32x8<S>>();
                (top & 255)
                    .simd_eq(255)
                    .select(top, bottom)
                    .bitcast::<u8x32<S>>()
                    .store_slice(d);
            }
            continue;
        }
        blend_groups::<S, PRE>(s, out, input);
    }
    blend_groups::<S, PRE>(s, out_tail, in_tail);
}

#[inline(always)]
fn blend_groups<S: Simd, const PRE: bool>(s: S, dst: &mut [u8], src: &[u8]) {
    use fearless_simd::{u32x8, u8x32};
    let n = dst.len().min(src.len()) / 32 * 32;
    for (d, src) in dst[..n]
        .as_chunks_mut::<32>()
        .0
        .iter_mut()
        .zip(src[..n].as_chunks::<32>().0)
    {
        let input = u8x32::load_array_ref(s, src);
        let top = input.bitcast::<u32x8<S>>();
        let a = top & 255;
        if a.simd_eq(255).all_true() {
            *d = *src;
            continue;
        }
        if !PRE && a.simd_eq(0).all_true() {
            continue;
        }
        let bottom = u8x32::load_array_ref(s, d).bitcast::<u32x8<S>>();
        let opaque = a.simd_eq(255);
        // In premultiplied input, zero alpha can still carry nonzero colour.
        let clear = if PRE { top.simd_eq(0) } else { a.simd_eq(0) };
        if (opaque | clear).all_true() {
            opaque
                .select(top, bottom)
                .bitcast::<u8x32<S>>()
                .store_slice(d);
            continue;
        }
        if !PRE && (bottom & 255).simd_eq(255).all_true() {
            // Over an opaque canvas the output alpha stays 255 and both
            // channel weights fit in a byte. For sums up to 255 * 255 the
            // original 24-bit reciprocal reduces to these two shifts.
            use fearless_simd::u16x16;
            let weight = (a | (a << 16)).bitcast::<u16x16<S>>();
            let inv = u16x16::splat(s, 255) - weight;
            let t = top.bitcast::<u16x16<S>>();
            let b = bottom.bitcast::<u16x16<S>>();
            let scale = |x: u16x16<S>| (x + (x >> 8)) >> 8;
            let even = scale((t & 255) * weight + (b & 255) * inv);
            let odd = scale((t >> 8) * weight + (b >> 8) * inv);
            let mixed = (even | (odd << 8)).bitcast::<u32x8<S>>() | 255;
            opaque
                .select(top, a.simd_eq(0).select(bottom, mixed))
                .bitcast::<u8x32<S>>()
                .store_slice(d);
            continue;
        }
        let inv = u32x8::splat(s, 256) - a;
        let result = if PRE {
            use fearless_simd::u16x16;
            let weights = (inv | (inv << 16)).bitcast::<u16x16<S>>();
            let bg = bottom.bitcast::<u16x16<S>>();
            let lo = ((bg & 255) * weights) >> 8;
            let hi = ((bg >> 8) * weights) & 0xff00;
            (top.bitcast::<u8x32<S>>() + (lo | hi).bitcast::<u8x32<S>>()).bitcast()
        } else {
            let tmp = ((bottom & 255) * inv) >> 8;
            let alpha = a + tmp;
            let scale =
                u32x8::load_array(s, alpha.to_array().map(|x| RECIPROCAL[x as usize]));
            let mut result = alpha;
            for i in [8, 16, 24] {
                let sum = ((top >> i) & 255) * a + ((bottom >> i) & 255) * tmp;
                result |= ((sum * scale) >> 24) << i;
            }
            a.simd_eq(0).select(bottom, result)
        };
        a.simd_eq(255)
            .select(top, result)
            .bitcast::<u8x32<S>>()
            .store_slice(d);
    }
    if PRE {
        k::blend_row_argb_premult(&mut dst[n..], &src[n..]);
    } else {
        k::blend_row_argb(&mut dst[n..], &src[n..]);
    }
}

impl<S: Backend> LosslessOps for S {
    fn palette(row: &mut [u8], palette: &[u32]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                use fearless_simd::{u32x8, u8x32};
                let colors = &palette[..256];
                let byte = if cfg!(target_endian = "little") {
                    16
                } else {
                    8
                };
                let mask = 255 << byte;
                // Indexed frames often contain long solid runs. One palette
                // lookup fills 32 pixels when all their green indices agree.
                let (tiles, tail) = row.as_chunks_mut::<128>();
                for tile in tiles {
                    let index = usize::from(tile[2]);
                    let sample = u32x8::splat(s, (index as u32) << byte);
                    let lanes = tile.as_chunks::<32>().0;
                    let indicator = (u8x32::load_array_ref(s, &lanes[0])
                        .bitcast::<u32x8<S>>()
                        ^ sample)
                        | (u8x32::load_array_ref(s, &lanes[1]).bitcast::<u32x8<S>>()
                            ^ sample)
                        | (u8x32::load_array_ref(s, &lanes[2]).bitcast::<u32x8<S>>()
                            ^ sample)
                        | (u8x32::load_array_ref(s, &lanes[3]).bitcast::<u32x8<S>>()
                            ^ sample);
                    if (indicator & mask).simd_eq(0).all_true() {
                        let color =
                            u32x8::splat(s, colors[index]).bitcast::<u8x32<S>>();
                        for part in tile.as_chunks_mut::<32>().0 {
                            color.store_slice(part);
                        }
                    } else {
                        k::map_color32_inplace(tile, colors);
                    }
                }
                k::map_color32_inplace(tail, colors);
            },
        );
    }
    fn green(row: &mut [u32]) {
        if cfg!(target_endian = "big") {
            return k::add_green(row);
        }
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                let (full, tail) = row.as_chunks_mut::<8>();
                for px in full {
                    let v = fearless_simd::u32x8::load_array_ref(s, px);
                    let g = v & 0x00ff0000;
                    (v.bitcast::<fearless_simd::u8x32<S>>()
                        + ((g >> 8) | (g << 8)).bitcast::<fearless_simd::u8x32<S>>())
                    .bitcast::<fearless_simd::u32x8<S>>()
                    .store_slice(px);
                }
                k::add_green(tail);
            },
        );
    }
    fn blend<const PRE: bool>(dst: &mut [u8], src: &[u8]) {
        if cfg!(target_endian = "big") {
            return if PRE {
                k::blend_row_argb_premult(dst, src)
            } else {
                k::blend_row_argb(dst, src)
            };
        }
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || blend::<S, PRE>(s, dst, src),
        );
    }
    fn nonlinear<const MODE: usize>(
        out: &mut [u32],
        upper: &[u32],
        left: u32,
        tl: u32,
    ) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || predictor::<S, MODE>(s, out, upper, left, tl),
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
            move || paired::<S, MODE>(s, out, below, upper, seeds),
        );
    }
    fn color(row: &mut [u32], mult: u32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || color(s, row, mult),
        );
    }

    #[inline]
    fn left(out: &mut [u32], seed: u32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                let (blocks, tail) = out.as_chunks_mut::<8>();
                let zero = u8x16::splat(s, 0);
                let splat = |p| fearless_simd::u32x4::splat(s, p).bitcast::<u8x16<S>>();
                let mut carry = splat(seed);
                let scan = |v: u8x16<S>| {
                    let pairs = v + zero.slide::<12>(v);
                    pairs + zero.slide::<8>(pairs)
                };
                let last = |v: u8x16<S>| {
                    splat(v.bitcast::<fearless_simd::u32x4<S>>().to_array()[3])
                };
                for block in blocks {
                    let bytes = block.as_mut_bytes();
                    let (a, b) = bytes.split_at_mut(16);
                    let aa = scan(u8x16::from_slice(s, a));
                    let bb = scan(u8x16::from_slice(s, b));
                    let middle = last(aa);
                    (carry + aa).store_slice(a);
                    (carry + (middle + bb)).store_slice(b);
                    carry += middle + last(bb);
                }
                k::pred_add_1(tail, low_pixel(carry));
            },
        )
    }

    fn green_select(row: &mut [u8], above: &[u8], res: &[u32]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                let mut left = row[0];
                let (blocks, tail) = res.as_chunks::<16>();
                for (k, b) in blocks.iter().enumerate() {
                    let x = k * 16;
                    let [_, _, g, _] = u8x16::load_four_interleaved(s, b.as_bytes());
                    let t = u8x16::from_slice(s, &above[x + 1..x + 17]);
                    let tl = u8x16::from_slice(s, &above[x..x + 16]);
                    let d = t.max(tl) - t.min(tl);
                    let top = t + g;
                    let prev = u8x16::splat(s, left).slide::<15>(top);
                    let value = if (prev.max(tl) - prev.min(tl)).simd_le(d).all_true() {
                        top
                    } else {
                        let zero = u8x16::splat(s, 0);
                        let mut scan = g + zero.slide::<15>(g);
                        scan += zero.slide::<14>(scan);
                        scan += zero.slide::<12>(scan);
                        scan += zero.slide::<8>(scan);
                        scan += left;
                        let prev = u8x16::splat(s, left).slide::<15>(scan);
                        if (prev.max(tl) - prev.min(tl)).simd_gt(d).all_true() {
                            scan
                        } else {
                            let mut r = g.to_array();
                            let limit = d.to_array();
                            for j in 0..16 {
                                let pick = if left.abs_diff(above[x + j]) <= limit[j] {
                                    above[x + j + 1]
                                } else {
                                    left
                                };
                                left = pick.wrapping_add(r[j]);
                                r[j] = left;
                            }
                            u8x16::load_array(s, r)
                        }
                    };
                    value.store_slice(&mut row[x + 1..x + 17]);
                    left = value.to_array()[15];
                }
                let n = blocks.len() * 16;
                for (j, r) in tail.iter().enumerate() {
                    let top = above[n + j + 1];
                    let tl = above[n + j];
                    let p = if left.abs_diff(tl) <= top.abs_diff(tl) {
                        top
                    } else {
                        left
                    };
                    left = p.wrapping_add(r.to_ne_bytes()[2]);
                    row[n + j + 1] = left;
                }
            },
        );
    }
    fn green_left(row: &mut [u8], res: &[u32]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                let (seed, out) = row.split_at_mut(1);
                let mut carry = u8x16::splat(s, seed[0]);
                let (blocks, tail) = res.as_chunks::<16>();
                let zero = u8x16::splat(s, 0);
                for (dst, r) in out.as_chunks_mut::<16>().0.iter_mut().zip(blocks) {
                    let [_, _, mut g, _] =
                        u8x16::load_four_interleaved(s, r.as_bytes());
                    g += zero.slide::<15>(g);
                    g += zero.slide::<14>(g);
                    g += zero.slide::<12>(g);
                    g += zero.slide::<8>(g);
                    (carry + g).store_slice(dst);
                    carry += u8x16::splat(s, g.to_array()[15]);
                }
                let mut c = carry.to_array()[0];
                for (d, r) in out[blocks.len() * 16..].iter_mut().zip(tail) {
                    c = c.wrapping_add(r.to_ne_bytes()[2]);
                    *d = c;
                }
            },
        );
    }
    fn alpha_indices(dst: &mut [u8], src: &[u8], palette: &[u8; 16]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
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

#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
mod dispatch {
    use super::{k, Backend, LosslessOps, Vp8lDsp};
    use zerocopy::IntoBytes;
    fn predict<S: Backend, const MODE: usize>(
        plane: &mut [u32],
        out: usize,
        up: usize,
        n: usize,
    ) {
        if MODE >= 11 && n > 0 {
            let (head, tail) = plane.split_at_mut(out);
            S::nonlinear::<MODE>(
                &mut tail[..n],
                &head[up..],
                head[out - 1],
                head[up - 1],
            );
        } else if MODE == 1 {
            if n > 0 {
                let left = plane[out - 1];
                S::left(&mut plane[out..out + n], left);
            }
        } else {
            S::detected().vectorize(
                #[inline(always)]
                move || (Vp8lDsp::scalar().pred_add[MODE])(plane, out, up, n),
            );
        }
    }

    fn green<S: Backend, const MODE: usize>(row: &mut [u8], above: &[u8], res: &[u32]) {
        if MODE == 11 {
            return S::green_select(row, above, res);
        }
        if MODE == 1 {
            return S::green_left(row, res);
        }
        S::detected().vectorize(
            #[inline(always)]
            move || (Vp8lDsp::scalar().pred_green[MODE])(row, above, res),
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

    pub(super) fn table<S: Backend>() -> Vp8lDsp {
        let mut pairs = Vp8lDsp::scalar().pred_add_pair;
        pairs[11] = Some(pair::<S, 11>);
        pairs[12] = Some(pair::<S, 12>);
        pairs[13] = Some(pair::<S, 13>);
        Vp8lDsp {
            pred_add: modes!(predict, S),
            pred_add_pair: pairs,
            pred_green: modes!(green, S),
            map_color32: |row, pal| S::palette(row.as_mut_bytes(), pal),
            color_row: S::color,
            extract_green: |dst, src| {
                S::detected().vectorize(
                    #[inline(always)]
                    move || k::extract_green(dst, src),
                )
            },
            add_green: S::green,
            blend_row_argb: S::blend::<false>,
            blend_row_argb_premult: S::blend::<true>,
            expand_alpha_nibbles: S::BYTE_SHUFFLE.then_some(S::alpha_indices),
        }
    }
}

pub fn init(dsp: &mut Vp8lDsp, flags: CpuFlags) {
    if let Some(t) = crate::with_simd_backend!(flags, |S| dispatch::table::<S>()) {
        *dsp = t;
    }
}
