pub mod filters;
pub mod rescale;
pub mod vp8;
pub mod vp8l;
pub mod vp8pred;
pub mod yuv;

#[inline(always)]
pub(crate) const fn clip_uint8(v: i32) -> u8 {
    let lo = if v < 0 { 0 } else { v };

    (if lo > 255 { 255 } else { lo }) as u8
}

/// Runs a kernel with the instruction set selected while building its DSP table.
pub trait Platform {
    fn run<R>(f: impl FnOnce() -> R) -> R;
}

pub struct Scalar;

impl Platform for Scalar {
    #[inline(always)]
    fn run<R>(f: impl FnOnce() -> R) -> R {
        f()
    }
}

#[cfg(feature = "asm")]
impl<S: crate::simd::Backend> Platform for S {
    #[inline(always)]
    fn run<R>(f: impl FnOnce() -> R) -> R {
        Self::detected().vectorize(f)
    }
}
