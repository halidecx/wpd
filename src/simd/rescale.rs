//! Four-channel horizontal resampling and fixed-point vertical filtering.

use fearless_simd::prelude::*;
use fearless_simd::u32x4;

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

pub fn import_row_expand<S: Backend>(dst: &mut [u32], src: &[u8], p: Import) {
    if p.num_channels != 4 || p.dst_width == 0 {
        return scalar::import_row_expand(dst, src, p);
    }
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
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
            let mut src = src[..4 * p.src_width].as_chunks::<4>().0.iter();
            let mut sum = u32x4::splat(s, 0);
            let mut accum = 0i32;
            for out in dst[..4 * p.dst_width].as_chunks_mut::<4>().0 {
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
fn bytes<S: Simd>(v: u32x4<S>) -> [u8; 4] {
    v.min(255).to_array().map(|x| x as u8)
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
            let n = dst.len() / 4 * 4;
            let (out, tail) = dst.split_at_mut(n);
            let blocks = out.as_chunks_mut::<4>().0;
            let frow4 = frow[..n].as_chunks::<4>().0;
            if let Some((a, b)) = p.blend() {
                let irow4 = irow[..n].as_chunks::<4>().0;
                for ((dst, f), i) in blocks.iter_mut().zip(frow4).zip(irow4) {
                    let (flo, fhi) = u32x4::load_array_ref(s, f).widening_mul(a);
                    let (ilo, ihi) = u32x4::load_array_ref(s, i).widening_mul(b);
                    let val = ((flo + ilo + ROUNDER) >> 32)
                        .narrow((fhi + ihi + ROUNDER) >> 32);
                    *dst = bytes(mul_fix(val, p.fy_scale, ROUNDER));
                }
                scalar::export_row_expand(tail, &irow[n..], &frow[n..], p);
            } else {
                for (dst, f) in blocks.iter_mut().zip(frow4) {
                    *dst = bytes(mul_fix(
                        u32x4::load_array_ref(s, f),
                        p.fy_scale,
                        ROUNDER,
                    ));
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
            let n = dst.len() / 4 * 4;
            let (out, tail) = dst.split_at_mut(n);
            let (acc, acc_tail) = irow.split_at_mut(n);
            let blocks = out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(acc.as_chunks_mut::<4>().0);
            let yscale = p.yscale();
            if yscale == 0 {
                for (dst, i) in blocks {
                    *dst = bytes(mul_fix(
                        u32x4::load_array_ref(s, i),
                        p.fxy_scale,
                        ROUNDER,
                    ));
                    *i = [0; 4];
                }
                scalar::export_row_shrink(tail, acc_tail, &[], p);
            } else {
                for ((dst, i), f) in blocks.zip(frow[..n].as_chunks::<4>().0) {
                    let fract = mul_fix(u32x4::load_array_ref(s, f), yscale, 0);
                    *dst = bytes(mul_fix(
                        u32x4::load_array_ref(s, i) - fract,
                        p.fxy_scale,
                        ROUNDER,
                    ));
                    fract.store_slice(i);
                }
                scalar::export_row_shrink(tail, acc_tail, &frow[n..], p);
            }
        },
    );
}

pub fn init(dsp: &mut RescaleDsp, flags: CpuFlags) {
    if let Some(table) = crate::with_simd_backend!(flags, |S| RescaleDsp {
        import_row_expand: import_row_expand::<S>,
        import_row_shrink: import_row_shrink::<S>,
        export_row_expand: export_row_expand::<S>,
        export_row_shrink: export_row_shrink::<S>,
    }) {
        *dsp = table;
    }
}
