use std::ffi::c_int;
use std::slice;

use super::count;
use wpd::dsp::filters::FilterDsp;
struct Scalar;

trait Filters {
    fn table() -> FilterDsp;
}
impl Filters for Scalar {
    fn table() -> FilterDsp {
        FilterDsp::scalar()
    }
}
#[cfg(feature = "asm")]
impl<S: wpd::simd::Backend> Filters for S {
    fn table() -> FilterDsp {
        wpd::simd::filters::table::<S>()
    }
}

/* A null prev marks the top row, which is left-predicted whatever the mode. */
pub type UnfilterFn = unsafe extern "C" fn(*const u8, *mut u8, c_int);

#[repr(C)]
#[allow(clippy::upper_case_acronyms)]
pub struct WPDFILTERSDSP {
    pub horizontal_unfilter: UnfilterFn,
    pub vertical_unfilter: UnfilterFn,
    pub gradient_unfilter: UnfilterFn,
}

macro_rules! unfilter_tramp {
    ($name:ident, $field:ident) => {
        unsafe extern "C" fn $name<B: Filters>(
            prev: *const u8,
            row: *mut u8,
            width: c_int,
        ) {
            let Some(width) = count(width) else {
                return;
            };

            // SAFETY: the caller (checkasm) passes `row` valid for `width`
            // writable bytes and `prev` either null or valid for `width`
            // readable bytes that do not overlap `row`.
            unsafe {
                (B::table().$field)(
                    (!prev.is_null()).then(|| slice::from_raw_parts(prev, width)),
                    slice::from_raw_parts_mut(row, width),
                )
            }
        }
    };
}

unfilter_tramp!(horizontal_unfilter_c, horizontal_unfilter);
unfilter_tramp!(vertical_unfilter_c, vertical_unfilter);
unfilter_tramp!(gradient_unfilter_c, gradient_unfilter);

impl WPDFILTERSDSP {
    fn table<B: Filters>() -> Self {
        Self {
            horizontal_unfilter: horizontal_unfilter_c::<B>,
            vertical_unfilter: vertical_unfilter_c::<B>,
            gradient_unfilter: gradient_unfilter_c::<B>,
        }
    }
    pub(crate) fn new() -> Self {
        #[cfg(feature = "asm")]
        if let Some(table) =
            wpd::with_simd_backend!(wpd::cpu::flags(), |S| Self::table::<S>())
        {
            return table;
        }
        Self::table::<Scalar>()
    }
}

/// Fills `*dsp` with the unfilter kernels for the running CPU.
///
/// # Safety
///
/// `dsp` must be non-null, aligned and valid for a write of one
/// `WPDFILTERSDSP`. Its previous contents are overwritten without being read.
#[no_mangle]
pub unsafe extern "C" fn wpd_filters_dsp_init(dsp: *mut WPDFILTERSDSP) {
    // SAFETY: `dsp` is valid for a write of one `WPDFILTERSDSP` per this
    // function's `# Safety` contract.
    unsafe { dsp.write(WPDFILTERSDSP::new()) }
}
