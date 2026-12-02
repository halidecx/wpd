use std::slice;

use wpd::dsp::vp8pred::{
    Vp8Pred, DC_128_PRED8X8, DC_PRED, DIAG_DOWN_LEFT_PRED, HOR_PRED8X8, HOR_UP_PRED,
    LEFT_DC_PRED8X8, PLANE_PRED8X8, VERT_LEFT_PRED, VERT_PRED,
};
struct Scalar;

pub type Pred4x4Fn = unsafe extern "C" fn(*mut u8, *const u8, isize);
pub type PredFn = unsafe extern "C" fn(*mut u8, isize);

pub const PRED4X4_COUNT: usize = 10;
pub const PRED8X8_COUNT: usize = 7;

#[repr(C)]
pub struct VP8PredContext {
    pub pred4x4: [Pred4x4Fn; PRED4X4_COUNT],
    pub pred8x8: [PredFn; PRED8X8_COUNT],
    pub pred16x16: [PredFn; PRED8X8_COUNT],
}

trait Predictors {
    fn table() -> Vp8Pred;
}
impl Predictors for Scalar {
    fn table() -> Vp8Pred {
        Vp8Pred::scalar()
    }
}
#[cfg(feature = "asm")]
impl<S: wpd::simd::Backend> Predictors for S {
    fn table() -> Vp8Pred {
        wpd::simd::vp8pred::table::<S>()
    }
}
unsafe extern "C" fn raw_block<B: Predictors, const N: usize, const MODE: usize>(
    src: *mut u8,
    stride: isize,
) {
    let stride = stride as usize;
    let o = match MODE {
        PLANE_PRED8X8 => stride + 1,
        HOR_PRED8X8 | LEFT_DC_PRED8X8 => 1,
        DC_128_PRED8X8 => 0,
        _ => stride,
    };
    // SAFETY: checkasm supplies the NxN block and the edges read by this mode.
    let buf =
        unsafe { slice::from_raw_parts_mut(src.sub(o), o + (N - 1) * stride + N) };
    let table = B::table();
    let f = if N == 8 {
        table.pred8x8[MODE]
    } else {
        table.pred16x16[MODE]
    };
    f(buf, o, stride);
}

unsafe extern "C" fn raw4<B: Predictors, const MODE: usize>(
    src: *mut u8,
    tr: *const u8,
    stride: isize,
) {
    let stride = stride as usize;
    let o = match MODE {
        HOR_UP_PRED => 1,
        DIAG_DOWN_LEFT_PRED | DC_PRED | VERT_LEFT_PRED => stride,
        _ => stride + 1,
    };
    let tr = if matches!(MODE, VERT_PRED | DIAG_DOWN_LEFT_PRED | VERT_LEFT_PRED) {
        // SAFETY: these modes require four readable top-right samples. Copy them
        // before writing the destination block.
        unsafe { tr.cast::<[u8; 4]>().read() }
    } else {
        [0; 4]
    };
    // SAFETY: the caller supplies the 4x4 block and the edges used by this mode.
    let buf = unsafe { slice::from_raw_parts_mut(src.sub(o), o + 3 * stride + 4) };
    (B::table().pred4x4[MODE])(buf, o, stride, &tr);
}

fn table<B: Predictors>() -> VP8PredContext {
    VP8PredContext {
        pred4x4: [
            raw4::<B, 0>,
            raw4::<B, 1>,
            raw4::<B, 2>,
            raw4::<B, 3>,
            raw4::<B, 4>,
            raw4::<B, 5>,
            raw4::<B, 6>,
            raw4::<B, 7>,
            raw4::<B, 8>,
            raw4::<B, 9>,
        ],
        pred8x8: [
            raw_block::<B, 8, 0>,
            raw_block::<B, 8, 1>,
            raw_block::<B, 8, 2>,
            raw_block::<B, 8, 3>,
            raw_block::<B, 8, 4>,
            raw_block::<B, 8, 5>,
            raw_block::<B, 8, 6>,
        ],
        pred16x16: [
            raw_block::<B, 16, 0>,
            raw_block::<B, 16, 1>,
            raw_block::<B, 16, 2>,
            raw_block::<B, 16, 3>,
            raw_block::<B, 16, 4>,
            raw_block::<B, 16, 5>,
            raw_block::<B, 16, 6>,
        ],
    }
}

/// Fills `*p` with the intra predictors for the running CPU.
///
/// # Safety
///
/// `p` must be non-null, aligned and valid for a write of one
/// `VP8PredContext`. Its previous contents are overwritten without being read.
#[no_mangle]
pub unsafe extern "C" fn ff_vp8_pred_init(p: *mut VP8PredContext) {
    #[cfg(feature = "asm")]
    let table = wpd::with_simd_backend!(wpd::cpu::flags(), |S| table::<S>())
        .unwrap_or_else(table::<Scalar>);
    #[cfg(not(feature = "asm"))]
    let table = table::<Scalar>();

    // SAFETY: `p` is valid for a write of one `VP8PredContext` per this
    // function's `# Safety` contract.
    unsafe { p.write(table) }
}
