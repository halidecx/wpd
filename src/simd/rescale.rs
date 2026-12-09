//! Four-channel horizontal resampling and fixed-point vertical filtering.

use fearless_simd::prelude::*;
use fearless_simd::{u32x4, u32x8, u64x4};

use crate::cpu::CpuFlags;
use crate::dsp::rescale::{
    self as scalar, ExportExpand, ExportShrink, Import, RescaleDsp, ROUNDER,
};
use crate::simd::Backend;

#[inline(always)]
fn pixel<S: Simd>(s: S, bytes: &[u8; 4]) -> u32x4<S> {
    u32x4::load_array(s, bytes.map(u32::from))
}

#[inline(always)]
fn mul_fix<S: Simd>(v: u32x4<S>, weight: u32, round: u64) -> u32x4<S> {
    let (lo, hi) = v.widening_mul(weight);
    ((lo + round) >> 32).narrow((hi + round) >> 32)
}

// The four channel dot products fit in signed words at WebP image widths.
#[inline(always)]
fn expand_words<S: Simd>(s: S, dst: &mut [u32], src: &[u8], p: Import) {
    use fearless_simd::{i16x8, u8x16};
    let mut pixels = src[..4 * p.src_width]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u32::from_ne_bytes(*p));
    let mut left = pixels.next().expect("nonempty source");
    let mut right = pixels.next().unwrap_or(left);
    let pair = |l, r| {
        let px = u32x4::load_array(s, [l, r, 0, 0])
            .bitcast::<u8x16<S>>()
            .widen()
            .0;
        let right = px.slide::<4>(px);
        px.interleave(right).0.bitcast::<i16x8<S>>()
    };
    let mut window = pair(left, right);
    let mut weight = p.x_add as i32;
    for out in dst[..4 * p.dst_width].as_chunks_mut::<4>().0 {
        if weight < 0 {
            left = right;
            right = pixels.next().expect("rescaler source window");
            window = pair(left, right);
            weight += p.x_add as i32;
        }
        let weights =
            u32x4::splat(s, (weight as u32) | ((p.x_add - weight as u32) << 16))
                .bitcast::<i16x8<S>>();
        window
            .pairwise_dot_product(weights)
            .bitcast::<u32x4<S>>()
            .store_slice(out);
        weight -= p.x_sub as i32;
    }
}

// For a wide expansion several outputs interpolate the same two samples.
// Within that span the weighted value is an arithmetic progression.
#[inline(always)]
fn expand_plane<S: Simd>(s: S, dst: &mut [u32], src: &[u8], p: Import) {
    let mut dst = &mut dst[..p.dst_width];
    if p.x_sub == 0 {
        dst.fill(u32::from(src[0]).wrapping_mul(p.x_add));
        return;
    }
    let offsets = u32x8::load_array(s, [0, 1, 2, 3, 4, 5, 6, 7]);
    let mut weight = p.x_add;
    for pair in src[..p.src_width].windows(2) {
        let n = dst.len().min((weight / p.x_sub) as usize + 1);
        let (out, rest) = dst.split_at_mut(n);
        let left = u32::from(pair[0]);
        let right = u32::from(pair[1]);
        let step = right.wrapping_sub(left).wrapping_mul(p.x_sub);
        let mut value = right
            .wrapping_mul(p.x_add)
            .wrapping_add(left.wrapping_sub(right).wrapping_mul(weight));
        let (blocks, tail) = out.as_chunks_mut::<8>();
        let mut values = offsets * step + value;
        for block in blocks {
            values.store_slice(block);
            values += step.wrapping_mul(8);
        }
        value = value.wrapping_add(step.wrapping_mul((n & !7) as u32));
        for sample in tail {
            *sample = value;
            value = value.wrapping_add(step);
        }
        dst = rest;
        if dst.is_empty() {
            return;
        }
        weight = p.x_add - (n as u32 * p.x_sub - weight);
    }
}

pub fn expand_planned<S: Backend>(
    dst: &mut [u32],
    src: &[u8],
    plan: &[scalar::ExpandBlock],
) {
    use fearless_simd::{i16x16, u8x16};
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        || {
            for (i, block) in plan.iter().enumerate() {
                let samples =
                    u8x16::from_slice(s, &src[block.source..block.source + 16])
                        .swizzle_dyn(u8x16::load_array_ref(s, &block.indices));
                let (lo, hi) = samples.widen();
                let sum = lo
                    .combine(hi)
                    .bitcast::<i16x16<S>>()
                    .pairwise_dot_product(i16x16::load_array_ref(s, &block.weights));
                let start = (i * 8).min(dst.len() - 8);
                sum.bitcast::<u32x8<S>>()
                    .store_slice(&mut dst[start..start + 8]);
            }
        },
    );
}

pub fn import_row_expand<S: Backend>(dst: &mut [u32], src: &[u8], p: Import) {
    if p.num_channels == 1
        && p.dst_width > 1
        && p.src_width > 0
        && p.x_add as usize == p.dst_width - 1
        && p.x_sub as usize == p.src_width - 1
        && p.x_add / 6 >= p.x_sub
        && p.x_add <= i32::MAX as u32
    {
        let s = S::detected();
        return s.vectorize(
            #[inline(always)]
            || expand_plane(s, dst, src, p),
        );
    }
    if p.num_channels != 4 || p.dst_width == 0 {
        return scalar::import_row_expand(dst, src, p);
    }
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            if cfg!(target_endian = "little")
                && !S::BYTE_SHUFFLE
                && p.x_add <= i16::MAX as u32
                && p.x_sub <= p.x_add
            {
                return expand_words(s, dst, src, p);
            }
            let mut src = src[..4 * p.src_width]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|x| pixel(s, x));
            let mut left = src.next().expect("nonempty source");
            let mut right = src.next().unwrap_or(left);
            let mut accum = p.x_add as i32;
            for out in dst[..4 * p.dst_width].as_chunks_mut::<4>().0 {
                if accum < 0 {
                    left = right;
                    right = src.next().expect("rescaler source window");
                    accum += p.x_add as i32;
                }
                (right * p.x_add + (left - right) * (accum as u32)).store_slice(out);
                accum -= p.x_sub as i32;
            }
        },
    );
}

pub fn import_row_shrink<S: Backend>(dst: &mut [u32], src: &[u8], p: Import) {
    if p.num_channels != 4 {
        return scalar::import_row_shrink(dst, src, p);
    }
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            let src = &src[..4 * p.src_width];
            let dst = &mut dst[..4 * p.dst_width];
            if p.x_add <= i32::MAX as u32
                && p.x_sub != 0
                && p.x_sub.checked_mul(4) == Some(p.x_add)
                && src.len() / 16 >= p.dst_width
            {
                // Every fourth source pixel ends an output pixel exactly.
                for (bytes, out) in src
                    .as_chunks::<16>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    let (lo, hi) = fearless_simd::u8x16::load_array(s, *bytes).widen();
                    let pairs = lo + hi;
                    let sum = (pairs + pairs.slide::<4>(pairs)).widen().0;
                    (sum * p.x_sub).store_slice(out);
                }
                return;
            }
            let mut src = src.as_chunks::<4>().0.iter();
            let mut sum = u32x4::splat(s, 0);
            let mut accum = 0i32;
            for out in dst.as_chunks_mut::<4>().0 {
                let mut base = u32x4::splat(s, 0);
                accum += p.x_add as i32;
                while accum > 0 {
                    accum -= p.x_sub as i32;
                    base = pixel(s, src.next().expect("rescaler source window"));
                    sum += base;
                }
                let fract = base * (-accum as u32);
                (sum * p.x_sub - fract).store_slice(out);
                sum = mul_fix(fract, p.fx_scale, ROUNDER);
            }
        },
    );
}

#[inline(always)]
fn products<S: Simd>(v: u32x8<S>, weight: u32) -> [u64x4<S>; 2] {
    if cfg!(target_arch = "aarch64") {
        let (lo, hi) = v.widening_mul(weight);
        return [lo, hi];
    }
    // On x86, keep even and odd channels in their original product lanes.
    let v = v.bitcast::<u64x4<S>>();
    [
        (v & u64::from(u32::MAX)) * u64::from(weight),
        (v >> 32) * u64::from(weight),
    ]
}
#[inline(always)]
fn high<S: Simd>([a, b]: [u64x4<S>; 2], round: u64) -> u32x8<S> {
    if cfg!(target_arch = "aarch64") {
        return ((a + round) >> 32).narrow((b + round) >> 32);
    }
    (((a + round) >> 32) | ((b + round) & (u64::MAX << 32))).bitcast()
}
#[inline(always)]
fn bytes<S: Simd>(a: u32x8<S>, b: u32x8<S>) -> [u8; 16] {
    let (al, ah) = a.min(255).split();
    let (bl, bh) = b.min(255).split();
    al.relaxed_narrow(ah)
        .relaxed_narrow(bl.relaxed_narrow(bh))
        .to_array()
}

#[inline(always)]
fn expand_half<S: Simd>(
    s: S,
    f: &[u32; 16],
    i: &[u32; 16],
    x: usize,
    a: u32,
    b: u32,
    scale: u32,
) -> u32x8<S> {
    let [fe, fo] = products(u32x8::from_slice(s, &f[x..x + 8]), a);
    let [ie, io] = products(u32x8::from_slice(s, &i[x..x + 8]), b);
    if cfg!(target_arch = "aarch64") {
        let blended = high([fe + ie, fo + io], ROUNDER);
        return high(products(blended, scale), ROUNDER);
    }
    // Keep odd and even channels in their product lanes for both stages.
    let scale_channel = |sum: u64x4<S>| ((sum + ROUNDER) >> 32) * u64::from(scale);
    high([scale_channel(fe + ie), scale_channel(fo + io)], ROUNDER)
}
#[inline(always)]
fn shrink_half<S: Simd>(
    s: S,
    f: &[u32; 16],
    i: &mut [u32; 16],
    x: usize,
    yscale: u32,
    scale: u32,
) -> u32x8<S> {
    let frac = high(products(u32x8::from_slice(s, &f[x..x + 8]), yscale), 0);
    let result = high(
        products(u32x8::from_slice(s, &i[x..x + 8]) - frac, scale),
        ROUNDER,
    );
    frac.store_slice(&mut i[x..x + 8]);
    result
}
pub fn export_row_expand<S: Backend>(
    dst: &mut [u8],
    irow: &[u32],
    frow: &[u32],
    p: ExportExpand,
) {
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            let (blocks, tail) = dst.as_chunks_mut::<16>();
            let n = blocks.len() * 16;
            let fr = frow[..n].as_chunks::<16>().0;
            let scale = |f: u32x8<S>| high(products(f, p.fy_scale), ROUNDER);
            if let Some((a, b)) = p.blend() {
                for ((out, f), i) in
                    blocks.iter_mut().zip(fr).zip(irow[..n].as_chunks::<16>().0)
                {
                    *out = bytes(
                        expand_half(s, f, i, 0, a, b, p.fy_scale),
                        expand_half(s, f, i, 8, a, b, p.fy_scale),
                    );
                }
                scalar::export_row_expand(tail, &irow[n..], &frow[n..], p);
            } else {
                for (out, f) in blocks.iter_mut().zip(fr) {
                    *out = bytes(
                        scale(u32x8::from_slice(s, &f[..8])),
                        scale(u32x8::from_slice(s, &f[8..])),
                    );
                }
                scalar::export_row_expand(tail, &[], &frow[n..], p);
            }
        },
    );
}

pub fn export_row_shrink<S: Backend>(
    dst: &mut [u8],
    irow: &mut [u32],
    frow: &[u32],
    p: ExportShrink,
) {
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            let (blocks, tail) = dst.as_chunks_mut::<16>();
            let n = blocks.len() * 16;
            let (acc, rest) = irow.split_at_mut(n);
            let blocks = blocks.iter_mut().zip(acc.as_chunks_mut::<16>().0);
            let scale = |x| high(products(x, p.fxy_scale), ROUNDER);
            let yscale = p.yscale();
            if yscale == 0 {
                for (out, i) in blocks {
                    *out = bytes(
                        scale(u32x8::from_slice(s, &i[..8])),
                        scale(u32x8::from_slice(s, &i[8..])),
                    );
                    i.fill(0);
                }
                scalar::export_row_shrink(tail, rest, &[], p);
            } else {
                for ((out, i), f) in blocks.zip(frow[..n].as_chunks::<16>().0) {
                    *out = bytes(
                        shrink_half(s, f, i, 0, yscale, p.fxy_scale),
                        shrink_half(s, f, i, 8, yscale, p.fxy_scale),
                    );
                }
                scalar::export_row_shrink(tail, rest, &frow[n..], p);
            }
        },
    );
}

pub fn init(dsp: &mut RescaleDsp, flags: CpuFlags) {
    if let Some(table) = crate::with_simd_backend!(flags, |S| RescaleDsp {
        planned_expand: S::BYTE_SHUFFLE.then_some(expand_planned::<S>),
        import_row_expand: import_row_expand::<S>,
        import_row_shrink: import_row_shrink::<S>,
        export_row_expand: export_row_expand::<S>,
        export_row_shrink: export_row_shrink::<S>,
    }) {
        *dsp = table;
    }
}
