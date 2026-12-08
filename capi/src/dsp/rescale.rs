use std::ffi::c_int;
use std::slice;

use super::count;
use wpd::dsp::rescale as k;
use wpd::dsp::rescale::{ExportExpand, ExportShrink, Import};

pub type ImportRowFn =
    unsafe extern "C" fn(*mut u32, *const u8, c_int, c_int, c_int, u32, u32, u32);
pub type ExportExpandRowFn =
    unsafe extern "C" fn(*mut u8, *const u32, *const u32, c_int, c_int, u32, u32);
pub type ExportShrinkRowFn =
    unsafe extern "C" fn(*mut u8, *mut u32, *const u32, c_int, c_int, u32, u32);

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
pub struct WPDRESCALEDSP {
    pub import_planned: ImportRowFn,
    pub import_row_expand: ImportRowFn,
    pub import_row_shrink: ImportRowFn,
    pub export_row_expand: ExportExpandRowFn,
    pub export_row_shrink: ExportShrinkRowFn,
}

macro_rules! import_tramp {
    ($name:ident $(<$s:ident : $bound:path>)?, $f:path) => {
        unsafe extern "C" fn $name $(<$s: $bound>)?(
            frow: *mut u32,
            src: *const u8,
            dst_width: c_int,
            src_width: c_int,
            num_channels: c_int,
            x_add: u32,
            x_sub: u32,
            fx_scale: u32,
        ) {
            let (Some(dw), Some(sw), Some(ch)) =
                (count(dst_width), count(src_width), count(num_channels))
            else {
                return;
            };
            /* An empty source row has nothing to resample from. An empty
             * destination one is the kernels' own business: guarding it
             * here would leave their entry tests ungated. */
            if sw == 0 || ch == 0 {
                return;
            }
            let p = Import {
                num_channels: ch,
                src_width: sw,
                dst_width: dw,
                x_add,
                x_sub,
                fx_scale,
            };

            // SAFETY: the caller (checkasm) passes `frow` valid for
            // `dst_width * num_channels` writable `u32`s and `src` for
            // `src_width * num_channels` readable bytes, not overlapping.
            unsafe {
                $f(
                    slice::from_raw_parts_mut(frow, dw * ch),
                    slice::from_raw_parts(src, sw * ch),
                    p,
                )
            }
        }
    };
}

/* Only the row a kernel actually reads becomes a slice: the other pointer
 * is free to be null, as it is on the pass that ignores it. */
macro_rules! export_expand_tramp {
    ($name:ident $(<$s:ident : $bound:path>)?, $f:path) => {
        unsafe extern "C" fn $name $(<$s: $bound>)?(
            dst: *mut u8,
            irow: *const u32,
            frow: *const u32,
            width: c_int,
            y_accum: c_int,
            y_sub: u32,
            fy_scale: u32,
        ) {
            let Some(n) = count(width) else {
                return;
            };
            let p = ExportExpand {
                y_accum,
                y_sub,
                fy_scale,
            };

            // SAFETY: the caller (checkasm) passes `dst` valid for `width`
            // writable bytes and `frow` for `width` readable `u32`s; `irow`
            // is only dereferenced when blending, when it is likewise valid
            // for `width` `u32`s. None of them overlaps `dst`.
            unsafe {
                $f(
                    slice::from_raw_parts_mut(dst, n),
                    match p.blend() {
                        Some(_) => slice::from_raw_parts(irow, n),
                        None => &[],
                    },
                    slice::from_raw_parts(frow, n),
                    p,
                )
            }
        }
    };
}

macro_rules! export_shrink_tramp {
    ($name:ident $(<$s:ident : $bound:path>)?, $f:path) => {
        unsafe extern "C" fn $name $(<$s: $bound>)?(
            dst: *mut u8,
            irow: *mut u32,
            frow: *const u32,
            width: c_int,
            y_accum: c_int,
            fy_scale: u32,
            fxy_scale: u32,
        ) {
            let Some(n) = count(width) else {
                return;
            };
            let p = ExportShrink {
                y_accum,
                fy_scale,
                fxy_scale,
            };

            // SAFETY: the caller (checkasm) passes `dst` valid for `width`
            // writable bytes and `irow` for `width` writable `u32`s; `frow` is
            // only dereferenced for a nonzero y scale, when it is valid for
            // `width` readable `u32`s. The three do not overlap.
            unsafe {
                $f(
                    slice::from_raw_parts_mut(dst, n),
                    slice::from_raw_parts_mut(irow, n),
                    match p.yscale() {
                        0 => &[],
                        _ => slice::from_raw_parts(frow, n),
                    },
                    p,
                )
            }
        }
    };
}

import_tramp!(import_row_expand_c, k::import_row_expand);
import_tramp!(import_row_shrink_c, k::import_row_shrink);
export_expand_tramp!(export_row_expand_c, k::export_row_expand);
export_shrink_tramp!(export_row_shrink_c, k::export_row_shrink);

#[cfg(all(
    feature = "asm",
    any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
))]
mod accelerated {
    use super::{
        c_int, count, slice, ExportExpand, ExportShrink, Import, WPDRESCALEDSP,
    };
    use wpd::{simd::rescale as simd, simd::Backend};

    fn planned<S: Backend>(dst: &mut [u32], src: &[u8], p: Import) {
        if p.num_channels == 1
            && p.dst_width.checked_sub(1) == Some(p.x_add as usize)
            && p.src_width.checked_sub(1) == Some(p.x_sub as usize)
        {
            let blocks = wpd::dsp::rescale::ExpandBlock::plan(p.src_width, p.dst_width);
            if !blocks.is_empty() {
                return simd::expand_planned::<S>(dst, src, &blocks);
            }
        }
        wpd::dsp::rescale::import_row_expand(dst, src, p);
    }
    import_tramp!(import_planned<S: Backend>, planned::<S>);
    import_tramp!(import_expand<S: Backend>, simd::import_row_expand::<S>);
    import_tramp!(import_shrink<S: Backend>, simd::import_row_shrink::<S>);
    export_expand_tramp!(export_expand<S: Backend>, simd::export_row_expand::<S>);
    export_shrink_tramp!(export_shrink<S: Backend>, simd::export_row_shrink::<S>);

    pub(super) fn table<S: Backend>() -> WPDRESCALEDSP {
        WPDRESCALEDSP {
            import_planned: if S::BYTE_SHUFFLE {
                import_planned::<S>
            } else {
                super::import_row_expand_c
            },
            import_row_expand: import_expand::<S>,
            import_row_shrink: import_shrink::<S>,
            export_row_expand: export_expand::<S>,
            export_row_shrink: export_shrink::<S>,
        }
    }
}

impl WPDRESCALEDSP {
    pub(crate) fn new() -> Self {
        #[cfg(feature = "asm")]
        if let Some(table) =
            wpd::with_simd_backend!(wpd::cpu::flags(), |S| accelerated::table::<S>())
        {
            return table;
        }

        Self {
            import_planned: import_row_expand_c,
            import_row_expand: import_row_expand_c,
            import_row_shrink: import_row_shrink_c,
            export_row_expand: export_row_expand_c,
            export_row_shrink: export_row_shrink_c,
        }
    }
}

/// Fills `*dsp` with the rescaler row kernels for the running CPU.
///
/// # Safety
///
/// `dsp` must be non-null, aligned and valid for a write of one
/// `WPDRESCALEDSP`. Its previous contents are overwritten without being read.
#[no_mangle]
pub unsafe extern "C" fn wpd_rescale_dsp_init(dsp: *mut WPDRESCALEDSP) {
    // SAFETY: `dsp` is valid for a write of one `WPDRESCALEDSP` per this
    // function's `# Safety` contract.
    unsafe { dsp.write(WPDRESCALEDSP::new()) }
}
