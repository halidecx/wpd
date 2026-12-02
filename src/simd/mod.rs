//! CPU levels shared by the decoder and its checkasm adapters.

pub use fearless_simd::Level;
use fearless_simd::Simd;

#[cfg(target_arch = "aarch64")]
pub use fearless_simd::aarch64::Neon;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub use fearless_simd::x86::{Avx2, Sse2};

#[cfg(target_arch = "arm")]
pub use fearless_simd::Fallback;

#[cfg(target_arch = "arm")]
impl Backend for Fallback {
    type Block = Self;
    const BYTE_SHUFFLE: bool = false;
    fn detected() -> Self {
        Self::new()
    }
}

pub trait Backend: Simd {
    /// Backend for the 128-bit VP8 block transforms and predictors.
    type Block: Backend;
    const BYTE_SHUFFLE: bool;
    fn detected() -> Self;
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
macro_rules! backend {
    ($kind:ident, $get:ident, $shuffle:literal, $block:ty) => {
        impl Backend for $kind {
            type Block = $block;
            const BYTE_SHUFFLE: bool = $shuffle;
            #[inline]
            fn detected() -> Self {
                Level::baseline()
                    .$get()
                    .or_else(|| Level::new().$get())
                    .expect("installed SIMD backend")
            }
        }
    };
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
backend!(Sse2, as_sse2, false, Sse2);
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
backend!(Avx2, as_avx2, true, Sse2);
#[cfg(target_arch = "aarch64")]
backend!(Neon, as_neon, true, Neon);

/// Select once while constructing the DSP table. A wpd CPU mask can only
/// restrict the levels detected by the crate.
#[macro_export]
macro_rules! with_simd_backend {
    ($flags:expr, |$s:ident| $body:expr) => {{
        let flags = $flags;
        let level = $crate::simd::Level::new();
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            if flags.contains($crate::cpu::CpuFlags::AVX2) && level.as_avx2().is_some()
            {
                type $s = $crate::simd::Avx2;
                Some($body)
            } else if flags.contains($crate::cpu::CpuFlags::SSE2)
                && level.as_sse2().is_some()
            {
                type $s = $crate::simd::Sse2;
                Some($body)
            } else {
                None
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            if flags.contains($crate::cpu::CpuFlags::NEON) && level.as_neon().is_some()
            {
                type $s = $crate::simd::Neon;
                Some($body)
            } else {
                None
            }
        }
        #[cfg(not(any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64"
        )))]
        {
            let _ = (flags, level);
            None
        }
    }};
}

// NEON can store four interleaved channels directly. On x86 the byte and
// word unpacks below produce contiguous output without another shuffle.
#[inline(always)]
pub(crate) fn store_four<S: Backend>(
    lanes: [fearless_simd::u8x16<S>; 4],
    dst: &mut [u8],
) {
    use fearless_simd::{prelude::*, u16x8, u8x16};
    if cfg!(target_arch = "aarch64") {
        u8x16::store_four_interleaved(lanes, dst);
    } else {
        let [a, b, c, d] = lanes;
        let (ab0, ab1) = a.interleave(b);
        let (cd0, cd1) = c.interleave(d);
        let unpack = |x: u8x16<S>, y: u8x16<S>| {
            x.bitcast::<u16x8<S>>().interleave(y.bitcast::<u16x8<S>>())
        };
        let (r0, r1) = unpack(ab0, cd0);
        let (r2, r3) = unpack(ab1, cd1);
        for (part, v) in dst[..64]
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .zip([r0, r1, r2, r3])
        {
            v.bitcast::<u8x16<S>>().store_slice(part);
        }
    }
}

pub mod filters;
pub mod rescale;
pub mod vp8;
pub mod vp8l;
pub mod vp8pred;
pub mod yuv;
