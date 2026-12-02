use std::ffi::c_int;

use super::count;
use std::slice;

use wpd::dsp::vp8l::{self as k, LosslessOps};
use wpd::dsp::Scalar;

pub type PredAddFn = unsafe extern "C" fn(*const u32, *const u32, c_int, *mut u32);
pub type PredPairFn =
    unsafe extern "C" fn(*const u32, *const u32, c_int, *mut u32, *const u32, *mut u32);
pub type PredGreenFn = unsafe extern "C" fn(*const u32, *const u8, c_int, *mut u8);
pub type RowFn = unsafe extern "C" fn(*mut u8, *const u8, c_int);
pub type MapColorFn = unsafe extern "C" fn(*mut u8, *const u8, *const u32, c_int);
pub type ColorRowFn = unsafe extern "C" fn(*mut u32, *const u32, c_int, u32);
pub type AddGreenFn = unsafe extern "C" fn(*mut u32, *const u32, c_int);
pub type ExpandAlphaFn = unsafe extern "C" fn(*mut u8, *const u8, *const u8, c_int);

pub const PRED_COUNT: usize = 14;

#[repr(C)]
pub struct WPDLosslessDSP {
    pub pred_add: [PredAddFn; PRED_COUNT],
    pub pred_add_pair: [PredPairFn; PRED_COUNT],
    pub extract_green: RowFn,
    pub map_color32: MapColorFn,
    pub blend_row_argb: RowFn,
    pub blend_row_argb_premult: RowFn,
    pub color_row: ColorRowFn,
    pub add_green: AddGreenFn,
    pub pred_green: [PredGreenFn; PRED_COUNT],
    pub expand_alpha_nibbles: ExpandAlphaFn,
}

unsafe extern "C" fn pred_add_0_c<B: LosslessOps>(
    inp: *const u32,
    _upper: *const u32,
    n: c_int,
    out: *mut u32,
) {
    debug_assert_eq!(inp, out.cast_const());
    let Some(n) = count(n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `out` valid for `n` writable
    // pixels.
    unsafe {
        B::run(
            #[inline(always)]
            || k::pred_add_0(slice::from_raw_parts_mut(out, n)),
        )
    }
}

unsafe extern "C" fn pred_add_1_c<B: LosslessOps>(
    inp: *const u32,
    _upper: *const u32,
    n: c_int,
    out: *mut u32,
) {
    debug_assert_eq!(inp, out.cast_const());
    let Some(n) = count(n).filter(|&n| n != 0) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `out` valid for `n` writable pixels
    // with a readable left neighbour at `out[-1]`.
    unsafe {
        let left = *out.sub(1);
        B::left(slice::from_raw_parts_mut(out, n), left);
    }
}

macro_rules! pred_tramp {
    ($name:ident, $kernel:ident, $l:literal, $tl:literal, $tr:literal) => {
        unsafe extern "C" fn $name<B: LosslessOps>(
            inp: *const u32,
            upper: *const u32,
            n: c_int,
            out: *mut u32,
        ) {
            debug_assert_eq!(inp, out.cast_const());
            let Some(n) = count(n).filter(|&n| n != 0) else {
                return;
            };
            // SAFETY: the caller (checkasm) passes `out` valid for `n` writable
            // pixels plus a readable `out[-1]`, and `upper`, disjoint from
            // `out`, readable over `upper[-1..=n]`; this reads only the part
            // of that the mode's flags select.
            unsafe {
                let left = if $l { *out.sub(1) } else { 0 };
                let top_left = if $tl { *upper.sub(1) } else { 0 };
                B::run(
                    #[inline(always)]
                    || {
                        k::$kernel(
                            slice::from_raw_parts_mut(out, n),
                            slice::from_raw_parts(upper, n + $tr as usize),
                            left,
                            top_left,
                        )
                    },
                );
            }
        }
    };
}

pred_tramp!(pred_add_2_c, pred_add_2, false, false, false);
pred_tramp!(pred_add_3_c, pred_add_3, false, false, true);
unsafe extern "C" fn pred_add_4_c<B: LosslessOps>(
    inp: *const u32,
    upper: *const u32,
    n: c_int,
    out: *mut u32,
) {
    debug_assert_eq!(inp, out.cast_const());
    if count(n).is_none_or(|n| n == 0) {
        return;
    }
    // SAFETY: the caller (checkasm) passes `upper` readable over
    // `upper[-1..=n]`, so `upper - 1` is readable for the `n` pixels mode 2
    // reads; `out` is passed through under the same contract.
    unsafe { pred_add_2_c::<B>(inp, upper.sub(1), n, out) }
}
pred_tramp!(pred_add_5_c, pred_add_5, true, false, true);
pred_tramp!(pred_add_6_c, pred_add_6, true, true, false);
pred_tramp!(pred_add_7_c, pred_add_7, true, false, false);
pred_tramp!(pred_add_8_c, pred_add_8, false, true, false);
pred_tramp!(pred_add_9_c, pred_add_9, false, false, true);
pred_tramp!(pred_add_10_c, pred_add_10, true, true, true);
unsafe extern "C" fn nonlinear<B: LosslessOps, const MODE: usize>(
    inp: *const u32,
    upper: *const u32,
    n: c_int,
    out: *mut u32,
) {
    debug_assert_eq!(inp, out.cast_const());
    let Some(n) = count(n).filter(|&n| n != 0) else {
        return;
    };
    // SAFETY: the caller supplies disjoint rows, the preceding left and top-left
    // samples, and n readable upper pixels and writable output pixels.
    unsafe {
        let left = *out.sub(1);
        let tl = *upper.sub(1);
        B::nonlinear::<MODE>(
            slice::from_raw_parts_mut(out, n),
            slice::from_raw_parts(upper, n),
            left,
            tl,
        );
    }
}

unsafe extern "C" fn nonlinear_pair<B: LosslessOps, const MODE: usize>(
    inp: *const u32,
    upper: *const u32,
    n: c_int,
    out: *mut u32,
    in_b: *const u32,
    out_b: *mut u32,
) {
    debug_assert_eq!((inp, in_b), (out.cast_const(), out_b.cast_const()));
    let Some(n) = count(n).filter(|&n| n != 0) else {
        return;
    };
    // SAFETY: the caller supplies disjoint rows of n pixels and a readable
    // preceding pixel for each of the three rows.
    unsafe {
        let seeds = [*out.sub(1), *out_b.sub(1), *upper.sub(1)];
        B::pair::<MODE>(
            slice::from_raw_parts_mut(out, n),
            slice::from_raw_parts_mut(out_b, n),
            slice::from_raw_parts(upper, n),
            seeds,
        );
    }
}

/* The lower row after the upper, over its output. */
macro_rules! pair_tramp {
    ($name:ident, $single:ident) => {
        unsafe extern "C" fn $name<B: LosslessOps>(
            inp: *const u32,
            upper: *const u32,
            n: c_int,
            out: *mut u32,
            in_b: *const u32,
            out_b: *mut u32,
        ) {
            // SAFETY: the caller (checkasm) passes each row as `$single`
            // requires: `out`/`out_b` writable for `n` pixels with a readable
            // `[-1]`, `upper` and `out` (the second row's upper) readable over
            // `[-1..=n]`, and the three rows disjoint.
            unsafe {
                $single::<B>(inp, upper, n, out);
                $single::<B>(in_b, out.cast_const(), n, out_b);
            }
        }
    };
}

pair_tramp!(pred_add_pair_0_c, pred_add_0_c);
pair_tramp!(pred_add_pair_1_c, pred_add_1_c);
pair_tramp!(pred_add_pair_2_c, pred_add_2_c);
pair_tramp!(pred_add_pair_3_c, pred_add_3_c);
pair_tramp!(pred_add_pair_4_c, pred_add_4_c);
pair_tramp!(pred_add_pair_5_c, pred_add_5_c);
pair_tramp!(pred_add_pair_6_c, pred_add_6_c);
pair_tramp!(pred_add_pair_7_c, pred_add_7_c);
pair_tramp!(pred_add_pair_8_c, pred_add_8_c);
pair_tramp!(pred_add_pair_9_c, pred_add_9_c);
pair_tramp!(pred_add_pair_10_c, pred_add_10_c);

/* The green predictors read out[-1] and upper[-1..=n]; mode 1 no upper. */
macro_rules! green_tramp {
    ($name:ident, $kernel:ident, $up:literal) => {
        unsafe extern "C" fn $name<B: LosslessOps>(
            res: *const u32,
            upper: *const u8,
            n: c_int,
            out: *mut u8,
        ) {
            let Some(n) = count(n) else {
                return;
            };
            // SAFETY: the caller (checkasm) passes `out` writable over
            // `out[-1..n]`, `res` readable for `n` pixels and, for every mode
            // but 1, `upper` readable over `upper[-1..=n]`; none overlap `out`.
            unsafe {
                let above: &[u8] = if $up {
                    slice::from_raw_parts(upper.sub(1), n + 2)
                } else {
                    &[]
                };
                B::run(
                    #[inline(always)]
                    || {
                        k::$kernel(
                            slice::from_raw_parts_mut(out.sub(1), n + 1),
                            above,
                            slice::from_raw_parts(res, n),
                        )
                    },
                );
            }
        }
    };
}

green_tramp!(pred_green_0_c, pred_green_0, true);
unsafe extern "C" fn pred_green_1_c<B: LosslessOps>(
    res: *const u32,
    _upper: *const u8,
    n: c_int,
    out: *mut u8,
) {
    let Some(n) = count(n) else { return };
    // SAFETY: the caller supplies n disjoint residuals and writable green pixels
    // with one readable left neighbor.
    unsafe {
        B::green_left(
            slice::from_raw_parts_mut(out.sub(1), n + 1),
            slice::from_raw_parts(res, n),
        );
    }
}

green_tramp!(pred_green_2_c, pred_green_2, true);
green_tramp!(pred_green_3_c, pred_green_3, true);
green_tramp!(pred_green_4_c, pred_green_4, true);
green_tramp!(pred_green_5_c, pred_green_5, true);
green_tramp!(pred_green_6_c, pred_green_6, true);
green_tramp!(pred_green_7_c, pred_green_7, true);
green_tramp!(pred_green_8_c, pred_green_8, true);
green_tramp!(pred_green_9_c, pred_green_9, true);
green_tramp!(pred_green_10_c, pred_green_10, true);
unsafe extern "C" fn pred_green_11_c<B: LosslessOps>(
    res: *const u32,
    upper: *const u8,
    n: c_int,
    out: *mut u8,
) {
    let Some(n) = count(n) else { return };
    // SAFETY: the caller supplies disjoint rows and a readable preceding
    // neighbor for both the upper and output rows.
    unsafe {
        B::green_select(
            slice::from_raw_parts_mut(out.sub(1), n + 1),
            slice::from_raw_parts(upper.sub(1), n + 1),
            slice::from_raw_parts(res, n),
        );
    }
}
green_tramp!(pred_green_12_c, pred_green_12, true);
green_tramp!(pred_green_13_c, pred_green_13, true);

unsafe extern "C" fn add_green_c<B: LosslessOps>(
    dst: *mut u32,
    src: *const u32,
    n: c_int,
) {
    let Some(n) = count(n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `dst` valid for `n` writable
    // pixels and `src` for `n` readable ones; `ptr::copy` tolerates overlap,
    // and only `dst` is borrowed afterwards.
    unsafe {
        if dst.cast_const() != src {
            std::ptr::copy(src, dst, n);
        }
        B::run(
            #[inline(always)]
            || k::add_green(slice::from_raw_parts_mut(dst, n)),
        );
    }
}

unsafe extern "C" fn extract_green_c<B: LosslessOps>(
    dst: *mut u8,
    src: *const u8,
    n: c_int,
) {
    let Some(n) = count(n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `dst` valid for `n` writable bytes
    // and `src` for `n` readable ARGB pixels, not overlapping.
    unsafe {
        B::run(
            #[inline(always)]
            || {
                k::extract_green(
                    slice::from_raw_parts_mut(dst, n),
                    slice::from_raw_parts(src, 4 * n),
                )
            },
        )
    }
}

unsafe extern "C" fn map_color32_c<B: LosslessOps>(
    dst: *mut u8,
    src: *const u8,
    palette: *const u32,
    n: c_int,
) {
    let Some(n) = count(n).map(|n| 4 * n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `palette` readable for 256 entries,
    // `dst` writable for `n` pixels, and `src` either equal to `dst` (the
    // in-place path, one borrow) or readable for `n` pixels apart from it.
    unsafe {
        let palette = slice::from_raw_parts(palette, 256);
        if dst.cast_const() == src {
            B::run(
                #[inline(always)]
                || k::map_color32_inplace(slice::from_raw_parts_mut(dst, n), palette),
            );
        } else {
            B::run(
                #[inline(always)]
                || {
                    k::map_color32(
                        slice::from_raw_parts_mut(dst, n),
                        slice::from_raw_parts(src, n),
                        palette,
                    )
                },
            );
        }
    }
}

unsafe extern "C" fn expand_alpha_nibbles_c<B: LosslessOps>(
    dst: *mut u8,
    src: *const u8,
    palette: *const u8,
    n: c_int,
) {
    let Some(n) = count(n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `n` blocks: `dst` writable for
    // `16 * n` bytes, `src` readable for `8 * n`, `palette` for 16, with
    // neither source overlapping `dst`.
    unsafe {
        B::alpha_indices(
            slice::from_raw_parts_mut(dst, 16 * n),
            slice::from_raw_parts(src, 8 * n),
            &*palette.cast::<[u8; 16]>(),
        )
    }
}

unsafe extern "C" fn color_row_c<B: LosslessOps>(
    dst: *mut u32,
    src: *const u32,
    n: c_int,
    mult: u32,
) {
    let Some(n) = count(n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `dst` writable for `n` pixels and
    // `src` either equal to it (never borrowed then) or readable for `n`
    // pixels apart from it.
    unsafe {
        let row = slice::from_raw_parts_mut(dst, n);

        if dst.cast_const() != src {
            row.copy_from_slice(slice::from_raw_parts(src, n));
        }
        B::color(row, mult);
    }
}

unsafe extern "C" fn blend_row_argb_c<B: LosslessOps>(
    dst: *mut u8,
    src: *const u8,
    n: c_int,
) {
    let Some(n) = count(n).map(|n| 4 * n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `dst` writable and `src` readable
    // for `n` ARGB pixels each, not overlapping.
    unsafe {
        B::run(
            #[inline(always)]
            || {
                B::blend::<false>(
                    slice::from_raw_parts_mut(dst, n),
                    slice::from_raw_parts(src, n),
                )
            },
        )
    }
}

unsafe extern "C" fn blend_row_argb_premult_c<B: LosslessOps>(
    dst: *mut u8,
    src: *const u8,
    n: c_int,
) {
    let Some(n) = count(n).map(|n| 4 * n) else {
        return;
    };
    // SAFETY: the caller (checkasm) passes `dst` writable and `src` readable
    // for `n` ARGB pixels each, not overlapping.
    unsafe {
        B::run(
            #[inline(always)]
            || {
                B::blend::<true>(
                    slice::from_raw_parts_mut(dst, n),
                    slice::from_raw_parts(src, n),
                )
            },
        )
    }
}

impl WPDLosslessDSP {
    pub(crate) fn new() -> Self {
        #[cfg(feature = "asm")]
        if let Some(table) =
            wpd::with_simd_backend!(wpd::cpu::flags(), |S| Self::table::<S>())
        {
            return table;
        }
        Self::table::<Scalar>()
    }

    fn table<B: LosslessOps>() -> Self {
        WPDLosslessDSP {
            pred_add: [
                pred_add_0_c::<B>,
                pred_add_1_c::<B>,
                pred_add_2_c::<B>,
                pred_add_3_c::<B>,
                pred_add_4_c::<B>,
                pred_add_5_c::<B>,
                pred_add_6_c::<B>,
                pred_add_7_c::<B>,
                pred_add_8_c::<B>,
                pred_add_9_c::<B>,
                pred_add_10_c::<B>,
                nonlinear::<B, 11>,
                nonlinear::<B, 12>,
                nonlinear::<B, 13>,
            ],
            pred_add_pair: [
                pred_add_pair_0_c::<B>,
                pred_add_pair_1_c::<B>,
                pred_add_pair_2_c::<B>,
                pred_add_pair_3_c::<B>,
                pred_add_pair_4_c::<B>,
                pred_add_pair_5_c::<B>,
                pred_add_pair_6_c::<B>,
                pred_add_pair_7_c::<B>,
                pred_add_pair_8_c::<B>,
                pred_add_pair_9_c::<B>,
                pred_add_pair_10_c::<B>,
                nonlinear_pair::<B, 11>,
                nonlinear_pair::<B, 12>,
                nonlinear_pair::<B, 13>,
            ],
            extract_green: extract_green_c::<B>,
            map_color32: map_color32_c::<B>,
            blend_row_argb: blend_row_argb_c::<B>,
            blend_row_argb_premult: blend_row_argb_premult_c::<B>,
            color_row: color_row_c::<B>,
            add_green: add_green_c::<B>,
            pred_green: [
                pred_green_0_c::<B>,
                pred_green_1_c::<B>,
                pred_green_2_c::<B>,
                pred_green_3_c::<B>,
                pred_green_4_c::<B>,
                pred_green_5_c::<B>,
                pred_green_6_c::<B>,
                pred_green_7_c::<B>,
                pred_green_8_c::<B>,
                pred_green_9_c::<B>,
                pred_green_10_c::<B>,
                pred_green_11_c::<B>,
                pred_green_12_c::<B>,
                pred_green_13_c::<B>,
            ],
            expand_alpha_nibbles: expand_alpha_nibbles_c::<B>,
        }
    }
}

/// Fills `*dsp` with the lossless kernels for the running CPU.
///
/// # Safety
///
/// `dsp` must be non-null, aligned and valid for a write of one
/// `WPDLosslessDSP`. Its previous contents are overwritten without being read.
#[no_mangle]
pub unsafe extern "C" fn wpd_vp8l_dsp_init(dsp: *mut WPDLosslessDSP) {
    // SAFETY: `dsp` is valid for a write of one `WPDLosslessDSP` per this
    // function's `# Safety` contract.
    unsafe { dsp.write(WPDLosslessDSP::new()) }
}
