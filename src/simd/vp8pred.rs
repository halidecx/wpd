use fearless_simd::prelude::*;
use fearless_simd::u8x16;

use crate::cpu::CpuFlags;
use crate::dsp::vp8pred::{
    self as k, Vp8Pred, DC_128_PRED8X8, DC_PRED, DC_PRED8X8, DIAG_DOWN_LEFT_PRED,
    DIAG_DOWN_RIGHT_PRED, HOR_DOWN_PRED, HOR_PRED, HOR_PRED8X8, HOR_UP_PRED,
    LEFT_DC_PRED8X8, PLANE_PRED8X8, TM_VP8_PRED, TOP_DC_PRED8X8, VERT_LEFT_PRED,
    VERT_PRED, VERT_PRED8X8, VERT_RIGHT_PRED,
};
use crate::simd::Backend;

#[inline(always)]
fn true_motion<S: Simd, const N: usize>(
    simd: S,
    buf: &mut [u8],
    offset: usize,
    stride: usize,
) {
    let corner = buf[offset - stride - 1];
    let mut top = [0; 16];
    top[..N].copy_from_slice(&buf[offset - stride..][..N]);
    let top = u8x16::load_array(simd, top);
    // Only one of the two differences can be nonzero in each lane.
    let rise = top.saturating_sub(corner);
    let fall = u8x16::splat(simd, corner).saturating_sub(top);
    for y in 0..N {
        let start = offset + y * stride;
        let left = u8x16::splat(simd, buf[start - 1]);
        let pixels = left.saturating_add(rise).saturating_sub(fall);
        buf[start..][..N].copy_from_slice(&pixels.to_array()[..N]);
    }
}

fn block<S: Backend, const N: usize, const MODE: usize>(
    buf: &mut [u8],
    o: usize,
    stride: usize,
) {
    let simd = S::detected();
    simd.vectorize(
        #[inline(always)]
        move || match MODE {
            PLANE_PRED8X8 => true_motion::<S, N>(simd, buf, o, stride),
            DC_PRED8X8 => k::pred_dc::<N>(buf, o, stride),
            HOR_PRED8X8 => k::pred_horizontal::<N>(buf, o, stride),
            VERT_PRED8X8 => k::pred_vertical::<N>(buf, o, stride),
            TOP_DC_PRED8X8 => k::pred_top_dc::<N>(buf, o, stride),
            LEFT_DC_PRED8X8 => k::pred_left_dc::<N>(buf, o, stride),
            DC_128_PRED8X8 => k::pred_dc128::<N>(buf, o, stride),
            _ => unreachable!(),
        },
    )
}

fn block4<S: Backend, const MODE: usize>(
    buf: &mut [u8],
    o: usize,
    stride: usize,
    tr: &[u8; 4],
) {
    let simd = S::detected();
    simd.vectorize(
        #[inline(always)]
        move || match MODE {
            VERT_PRED => k::pred4x4_vertical(buf, o, stride, tr),
            HOR_PRED => k::pred4x4_horizontal(buf, o, stride),
            DC_PRED => k::pred4x4_dc(buf, o, stride),
            DIAG_DOWN_LEFT_PRED => k::pred4x4_down_left(buf, o, stride, tr),
            DIAG_DOWN_RIGHT_PRED => k::pred4x4_down_right(buf, o, stride),
            VERT_RIGHT_PRED => k::pred4x4_vertical_right(buf, o, stride),
            HOR_DOWN_PRED => k::pred4x4_horizontal_down(buf, o, stride),
            VERT_LEFT_PRED => k::pred4x4_vertical_left(buf, o, stride, tr),
            HOR_UP_PRED => k::pred4x4_horizontal_up(buf, o, stride),
            TM_VP8_PRED => true_motion::<S, 4>(simd, buf, o, stride),
            _ => unreachable!(),
        },
    )
}

macro_rules! predictors {
    ($f:ident, $s:ty, 4) => {
        [
            $f::<$s, VERT_PRED>,
            $f::<$s, HOR_PRED>,
            $f::<$s, DC_PRED>,
            $f::<$s, DIAG_DOWN_LEFT_PRED>,
            $f::<$s, DIAG_DOWN_RIGHT_PRED>,
            $f::<$s, VERT_RIGHT_PRED>,
            $f::<$s, HOR_DOWN_PRED>,
            $f::<$s, VERT_LEFT_PRED>,
            $f::<$s, HOR_UP_PRED>,
            $f::<$s, TM_VP8_PRED>,
        ]
    };
    ($f:ident, $s:ty, $n:literal) => {
        [
            $f::<$s, $n, DC_PRED8X8>,
            $f::<$s, $n, HOR_PRED8X8>,
            $f::<$s, $n, VERT_PRED8X8>,
            $f::<$s, $n, PLANE_PRED8X8>,
            $f::<$s, $n, LEFT_DC_PRED8X8>,
            $f::<$s, $n, TOP_DC_PRED8X8>,
            $f::<$s, $n, DC_128_PRED8X8>,
        ]
    };
}

pub fn table<S: Backend>() -> Vp8Pred {
    Vp8Pred {
        pred4x4: predictors!(block4, S::Block, 4),
        pred8x8: predictors!(block, S::Block, 8),
        pred16x16: predictors!(block, S::Block, 16),
    }
}

pub fn init(dsp: &mut Vp8Pred, flags: CpuFlags) {
    if let Some(t) = crate::with_simd_backend!(flags, |S| table::<S>()) {
        *dsp = t;
    }
}
