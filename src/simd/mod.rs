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
    const BYTE_SHUFFLE: bool = false;
    fn detected() -> Self {
        Self::new()
    }
}

pub trait Backend: Simd {
    const BYTE_SHUFFLE: bool;
    fn detected() -> Self;
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
macro_rules! backend {
    ($kind:ident, $get:ident, $shuffle:literal) => {
        impl Backend for $kind {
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
backend!(Sse2, as_sse2, false);
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
backend!(Avx2, as_avx2, true);
#[cfg(target_arch = "aarch64")]
backend!(Neon, as_neon, true);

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
        #[cfg(target_arch = "arm")]
        {
            let _ = level;
            if flags.contains($crate::cpu::CpuFlags::NEON) {
                type $s = $crate::simd::Fallback;
                Some($body)
            } else {
                None
            }
        }
        #[cfg(not(any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "arm"
        )))]
        {
            let _ = (flags, level);
            None
        }
    }};
}

pub mod filters;
pub mod rescale;
pub mod vp8;
pub mod vp8l;
pub mod vp8pred;
pub mod yuv;
