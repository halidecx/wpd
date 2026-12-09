use std::ffi::c_int;
use std::slice;
use wpd::dsp::{vp8::FilterOps, Scalar};

use wpd::dsp::vp8 as k;

pub type WhtFn = unsafe extern "C" fn(*mut [[i16; 16]; 16], *mut i16);
pub type IdctFn = unsafe extern "C" fn(*mut u8, *mut i16, isize);
pub type Idct4Fn = unsafe extern "C" fn(*mut u8, *mut [i16; 16], isize);
pub type LfFn = unsafe extern "C" fn(*mut u8, isize, c_int, c_int, c_int);
pub type LfUvFn = unsafe extern "C" fn(*mut u8, *mut u8, isize, c_int, c_int, c_int);
pub type LfMbFn = unsafe extern "C" fn(*mut u8, isize, c_int, c_int, c_int, c_int);
pub type LfUvMbFn =
    unsafe extern "C" fn(*mut u8, *mut u8, isize, c_int, c_int, c_int, c_int);
pub type LfSimpleFn = unsafe extern "C" fn(*mut u8, isize, c_int);
pub type LfSimpleMbFn = unsafe extern "C" fn(*mut u8, isize, c_int, c_int);
pub type LfAllFn =
    unsafe extern "C" fn(*mut u8, isize, c_int, c_int, c_int, c_int, c_int);
pub type LfUvAllFn =
    unsafe extern "C" fn(*mut u8, *mut u8, isize, c_int, c_int, c_int, c_int, c_int);

#[repr(C)]
pub struct VP8DSPContext {
    pub vp8_luma_dc_wht: WhtFn,
    pub vp8_luma_dc_wht_dc: WhtFn,
    pub vp8_idct_add: IdctFn,
    pub vp8_idct_dc_add: IdctFn,
    pub vp8_idct_dc_add4y: Idct4Fn,
    pub vp8_idct_dc_add4uv: Idct4Fn,

    pub vp8_v_loop_filter16y: LfFn,
    pub vp8_h_loop_filter16y: LfFn,
    pub vp8_v_loop_filter8uv: LfUvFn,
    pub vp8_h_loop_filter8uv: LfUvFn,

    pub vp8_v_loop_filter16y_inner: LfFn,
    pub vp8_h_loop_filter16y_inner: LfFn,
    pub vp8_v_loop_filter8uv_inner: LfUvFn,
    pub vp8_h_loop_filter8uv_inner: LfUvFn,

    pub vp8_h_loop_filter16y_mb: LfMbFn,
    pub vp8_h_loop_filter8uv_mb: LfUvMbFn,
    pub vp8_v_loop_filter16y_mb: LfMbFn,
    pub vp8_v_loop_filter8uv_mb: LfUvMbFn,

    pub vp8_v_loop_filter_simple: LfSimpleFn,
    pub vp8_h_loop_filter_simple: LfSimpleFn,

    pub vp8_h_loop_filter_simple_mb: LfSimpleMbFn,
    pub vp8_v_loop_filter_simple_mb: LfSimpleMbFn,

    pub vp8_loop_filter16y: LfAllFn,
    pub vp8_loop_filter8uv: LfUvAllFn,
}

unsafe fn lf_v<B: FilterOps, const SIZE: usize, const INNER: bool>(
    dst: *mut u8,
    stride: isize,
    flim_e: c_int,
    flim_i: c_int,
    hev: c_int,
) {
    let s = stride as usize;
    // SAFETY: callers pass `dst` with a positive `stride` inside one writable
    // buffer covering the edge's footprint, 4 rows above and 3 below:
    // `[dst - 4 * stride, dst + 3 * stride + SIZE)`.
    let buf =
        unsafe { slice::from_raw_parts_mut(dst.offset(-4 * stride), 7 * s + SIZE) };

    B::edge::<SIZE, true, INNER>(buf, s, flim_e, flim_i, hev);
}

unsafe fn lf_h<B: FilterOps, const SIZE: usize, const INNER: bool>(
    dst: *mut u8,
    stride: isize,
    flim_e: c_int,
    flim_i: c_int,
    hev: c_int,
) {
    let s = stride as usize;
    // SAFETY: callers pass `dst` with a positive `stride` inside one writable
    // buffer covering the edge's footprint, 4 columns either side over `SIZE`
    // rows: `[dst - 4, dst + (SIZE - 1) * stride + 4)`.
    let buf = unsafe { slice::from_raw_parts_mut(dst.sub(4), (SIZE - 1) * s + 8) };

    B::edge::<SIZE, false, INNER>(buf, s, flim_e, flim_i, hev);
}

macro_rules! lf_entry {
    ($name:ident, $driver:ident, $inner:literal) => {
        unsafe extern "C" fn $name<B: FilterOps>(
            dst: *mut u8,
            stride: isize,
            flim_e: c_int,
            flim_i: c_int,
            hev: c_int,
        ) {
            // SAFETY: the caller (checkasm) passes `dst` and `stride` covering
            // the 16-sample edge's footprint that `$driver` requires.
            unsafe { $driver::<B, 16, $inner>(dst, stride, flim_e, flim_i, hev) }
        }
    };
}

macro_rules! lf_uv_entry {
    ($name:ident, $driver:ident, $inner:literal) => {
        unsafe extern "C" fn $name<B: FilterOps>(
            dst_u: *mut u8,
            dst_v: *mut u8,
            stride: isize,
            flim_e: c_int,
            flim_i: c_int,
            hev: c_int,
        ) {
            // SAFETY: the caller (checkasm) passes `dst_u` and `dst_v`, sharing
            // `stride`, each covering the 8-sample edge's footprint that
            // `$driver` requires; the two calls never hold slices at once.
            unsafe {
                $driver::<B, 8, $inner>(dst_u, stride, flim_e, flim_i, hev);
                $driver::<B, 8, $inner>(dst_v, stride, flim_e, flim_i, hev);
            }
        }
    };
}

lf_entry!(v_loop_filter16y_c, lf_v, false);
lf_entry!(h_loop_filter16y_c, lf_h, false);
lf_entry!(v_loop_filter16y_inner_c, lf_v, true);
lf_entry!(h_loop_filter16y_inner_c, lf_h, true);
lf_uv_entry!(v_loop_filter8uv_c, lf_v, false);
lf_uv_entry!(h_loop_filter8uv_c, lf_h, false);
lf_uv_entry!(v_loop_filter8uv_inner_c, lf_v, true);
lf_uv_entry!(h_loop_filter8uv_inner_c, lf_h, true);

unsafe extern "C" fn v_loop_filter_simple_c<B: FilterOps>(
    dst: *mut u8,
    stride: isize,
    flim: c_int,
) {
    let s = stride as usize;
    // SAFETY: the caller (checkasm) passes `dst` with a positive `stride` inside
    // one writable buffer covering 2 rows above and 1 below the 16-wide edge:
    // `[dst - 2 * stride, dst + stride + 16)`.
    let buf = unsafe { slice::from_raw_parts_mut(dst.offset(-2 * stride), 3 * s + 16) };

    B::simple::<true>(buf, s, flim);
}

unsafe extern "C" fn h_loop_filter_simple_c<B: FilterOps>(
    dst: *mut u8,
    stride: isize,
    flim: c_int,
) {
    let s = stride as usize;
    // SAFETY: the caller (checkasm) passes `dst` with a positive `stride` inside
    // one writable buffer covering 2 columns either side over 16 rows:
    // `[dst - 2, dst + 15 * stride + 2)`.
    let buf = unsafe { slice::from_raw_parts_mut(dst.sub(2), 15 * s + 4) };

    B::simple::<false>(buf, s, flim);
}

wpd::composed_mb!(luma h_loop_filter16y_mb_c<B:FilterOps>, horiz,
    h_loop_filter16y_c::<B>, h_loop_filter16y_inner_c::<B>);
wpd::composed_mb!(luma v_loop_filter16y_mb_c<B:FilterOps>, vert,
    v_loop_filter16y_c::<B>, v_loop_filter16y_inner_c::<B>);
wpd::composed_mb!(chroma h_loop_filter8uv_mb_c<B:FilterOps>, horiz,
    h_loop_filter8uv_c::<B>, h_loop_filter8uv_inner_c::<B>);
wpd::composed_mb!(chroma v_loop_filter8uv_mb_c<B:FilterOps>, vert,
    v_loop_filter8uv_c::<B>, v_loop_filter8uv_inner_c::<B>);
unsafe extern "C" fn simple_four<B: FilterOps, const V: bool>(
    dst: *mut u8,
    stride: isize,
    e: c_int,
    be: c_int,
) {
    let stride = stride as usize;
    let back = if V { 2 * stride } else { 2 };
    // SAFETY: the caller supplies the 16x16 footprint from the first outer
    // edge's p1 through the last inner edge's q1, at the given stride.
    let buf = unsafe { slice::from_raw_parts_mut(dst.sub(back), 15 * stride + 16) };
    B::simple_four::<V>(buf, stride, e, be);
}

/* The spec's order: the left edge, the inner columns, the top edge, the inner
 * rows. */
unsafe extern "C" fn loop_filter16y_c<B: FilterOps>(
    dst: *mut u8,
    stride: isize,
    mbedge_e: c_int,
    bedge_e: c_int,
    flim_i: c_int,
    hev: c_int,
    edges: c_int,
) {
    // SAFETY: the caller (checkasm) passes `dst` at a 16x16 macroblock with 4
    // writable rows above and 4 columns left of it at `stride`, which covers
    // every edge filtered here and so each callee's footprint.
    unsafe {
        if edges & 1 != 0 {
            h_loop_filter16y_c::<B>(dst, stride, mbedge_e, flim_i, hev);
        }
        for k in [4, 8, 12] {
            h_loop_filter16y_inner_c::<B>(dst.add(k), stride, bedge_e, flim_i, hev);
        }
        if edges & 2 != 0 {
            v_loop_filter16y_c::<B>(dst, stride, mbedge_e, flim_i, hev);
        }
        for k in [4, 8, 12] {
            let row = dst.offset(k * stride);

            v_loop_filter16y_inner_c::<B>(row, stride, bedge_e, flim_i, hev);
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn loop_filter8uv_c<B: FilterOps>(
    dst_u: *mut u8,
    dst_v: *mut u8,
    stride: isize,
    mbedge_e: c_int,
    bedge_e: c_int,
    flim_i: c_int,
    hev: c_int,
    edges: c_int,
) {
    // SAFETY: the caller (checkasm) passes `dst_u` and `dst_v` each at an 8x8
    // block with 4 writable rows above and 4 columns left of it at `stride`,
    // which covers every edge filtered here and so each callee's footprint.
    unsafe {
        let (u4, v4) = (dst_u.add(4), dst_v.add(4));

        if edges & 1 != 0 {
            h_loop_filter8uv_c::<B>(dst_u, dst_v, stride, mbedge_e, flim_i, hev);
        }
        h_loop_filter8uv_inner_c::<B>(u4, v4, stride, bedge_e, flim_i, hev);
        if edges & 2 != 0 {
            v_loop_filter8uv_c::<B>(dst_u, dst_v, stride, mbedge_e, flim_i, hev);
        }

        let (u4, v4) = (dst_u.offset(4 * stride), dst_v.offset(4 * stride));

        v_loop_filter8uv_inner_c::<B>(u4, v4, stride, bedge_e, flim_i, hev);
    }
}

unsafe extern "C" fn luma_dc_wht_c<B: FilterOps>(
    block: *mut [[i16; 16]; 16],
    dc: *mut i16,
) {
    // SAFETY: the caller (checkasm) passes `block` valid for 16 blocks of 16
    // coefficients and `dc` for 16 more, aligned, writable and disjoint.
    unsafe { B::wht(&mut *block, &mut *dc.cast::<[i16; 16]>()) }
}

unsafe extern "C" fn luma_dc_wht_dc_c<B: FilterOps>(
    block: *mut [[i16; 16]; 16],
    dc: *mut i16,
) {
    // SAFETY: the caller (checkasm) passes `block` valid for 16 blocks of 16
    // coefficients and `dc` for 16 more, aligned, writable and disjoint.
    unsafe {
        B::run(
            #[inline(always)]
            || k::luma_dc_wht_dc(&mut *block, &mut *dc.cast::<[i16; 16]>()),
        )
    }
}

unsafe extern "C" fn idct_add_c<B: FilterOps>(
    dst: *mut u8,
    block: *mut i16,
    stride: isize,
) {
    let s = stride as usize;

    // SAFETY: the caller (checkasm) passes `dst` valid for 4 writable rows of
    // 4 bytes at a positive `stride`, and `block` for 16 aligned, writable
    // coefficients outside them.
    unsafe {
        B::transform(
            slice::from_raw_parts_mut(dst, 3 * s + 4),
            s,
            &mut *block.cast::<[i16; 16]>(),
        )
    }
}

unsafe extern "C" fn idct_dc_add_c<B: FilterOps>(
    dst: *mut u8,
    block: *mut i16,
    stride: isize,
) {
    let s = stride as usize;

    // SAFETY: the caller passes `dst` valid for 4 writable rows of 4 bytes at a
    // positive `stride`, and `block` for 16 aligned, writable coefficients
    // outside them.
    unsafe {
        B::dc(
            slice::from_raw_parts_mut(dst, 3 * s + 4),
            s,
            &mut *block.cast::<[i16; 16]>(),
        )
    }
}

unsafe extern "C" fn idct_dc_four<B: FilterOps, const UV: bool>(
    dst: *mut u8,
    block: *mut [i16; 16],
    stride: isize,
) {
    let s = stride as usize;
    let len = if UV { 7 * s + 8 } else { 3 * s + 16 };
    // SAFETY: the caller supplies four coefficient blocks disjoint from the
    // writable 8x8 chroma or 16x4 luma footprint.
    unsafe {
        B::dc_four::<UV>(
            slice::from_raw_parts_mut(dst, len),
            s,
            &mut *block.cast::<[[i16; 16]; 4]>(),
        );
    }
}

#[cfg(all(
    feature = "asm",
    any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
))]
unsafe fn tile_plane<'a, const N: usize>(
    dst: *mut u8,
    stride: usize,
    edges: c_int,
) -> (&'a mut [u8], usize) {
    let back = if edges & 2 != 0 {
        4 * stride
    } else if edges & 1 != 0 {
        4
    } else {
        0
    };
    // SAFETY: the caller supplies N writable rows and the selected top or left
    // halo in the same allocation. The last byte is at (N-1)*stride + N-1.
    (
        unsafe {
            slice::from_raw_parts_mut(dst.sub(back), back + (N - 1) * stride + N)
        },
        back,
    )
}
#[cfg(all(
    feature = "asm",
    any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
))]
unsafe extern "C" fn tiled<S: wpd::simd::Backend>(
    dst: *mut u8,
    stride: isize,
    e: c_int,
    be: c_int,
    i: c_int,
    h: c_int,
    edges: c_int,
) {
    // SAFETY: the caller supplies the writable 16x16 tile and selected halo.
    let (dst, o) = unsafe { tile_plane::<16>(dst, stride as usize, edges) };
    wpd::simd::vp8::luma::<S>(dst, o, stride as usize, e, be, i, h, edges as u32);
}
#[cfg(all(
    feature = "asm",
    any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
))]
unsafe extern "C" fn tiled_uv<S: wpd::simd::Backend>(
    u: *mut u8,
    v: *mut u8,
    stride: isize,
    e: c_int,
    be: c_int,
    i: c_int,
    h: c_int,
    edges: c_int,
) {
    // SAFETY: each plane supplies a disjoint 8x8 tile and selected halo.
    let ((u, ou), (v, ov)) = unsafe {
        (
            tile_plane::<8>(u, stride as usize, edges),
            tile_plane::<8>(v, stride as usize, edges),
        )
    };
    wpd::simd::vp8::chroma::<S>(
        u,
        ou,
        v,
        ov,
        stride as usize,
        e,
        be,
        i,
        h,
        edges as u32,
    );
}

#[cfg(all(feature = "asm", target_arch = "arm"))]
unsafe extern "C" fn arm_idct<const ARMV6: bool>(
    dst: *mut u8,
    block: *mut i16,
    stride: isize,
) {
    let s = stride as usize;
    // SAFETY: checkasm supplies the entire writable 4x4 footprint and a
    // disjoint writable array of sixteen coefficients.
    unsafe {
        wpd::simd::vp8::arm_idct::<ARMV6>(
            slice::from_raw_parts_mut(dst, 3 * s + 4),
            0,
            s,
            &mut *block.cast::<[i16; 16]>(),
        );
    }
}

/// Fills `*c` with the VP8 transform and loop filter kernels for the running
/// CPU.
///
/// # Safety
///
/// `c` must be non-null, aligned and valid for a write of one
/// `VP8DSPContext`. Its previous contents are overwritten without being read.
#[no_mangle]
pub unsafe extern "C" fn ff_vp8dsp_init(c: *mut VP8DSPContext) {
    fn table<B: FilterOps, T: FilterOps>() -> VP8DSPContext {
        VP8DSPContext {
            vp8_luma_dc_wht: luma_dc_wht_c::<T>,
            vp8_luma_dc_wht_dc: luma_dc_wht_dc_c::<T>,
            vp8_idct_add: idct_add_c::<T>,
            vp8_idct_dc_add: idct_dc_add_c::<T>,
            vp8_idct_dc_add4y: idct_dc_four::<T, false>,
            vp8_idct_dc_add4uv: idct_dc_four::<T, true>,

            vp8_v_loop_filter16y: v_loop_filter16y_c::<B>,
            vp8_h_loop_filter16y: h_loop_filter16y_c::<B>,
            vp8_v_loop_filter8uv: v_loop_filter8uv_c::<B>,
            vp8_h_loop_filter8uv: h_loop_filter8uv_c::<B>,

            vp8_v_loop_filter16y_inner: v_loop_filter16y_inner_c::<B>,
            vp8_h_loop_filter16y_inner: h_loop_filter16y_inner_c::<B>,
            vp8_v_loop_filter8uv_inner: v_loop_filter8uv_inner_c::<B>,
            vp8_h_loop_filter8uv_inner: h_loop_filter8uv_inner_c::<B>,

            vp8_h_loop_filter16y_mb: h_loop_filter16y_mb_c::<B>,
            vp8_h_loop_filter8uv_mb: h_loop_filter8uv_mb_c::<B>,
            vp8_v_loop_filter16y_mb: v_loop_filter16y_mb_c::<B>,
            vp8_v_loop_filter8uv_mb: v_loop_filter8uv_mb_c::<B>,

            vp8_v_loop_filter_simple: v_loop_filter_simple_c::<B>,
            vp8_h_loop_filter_simple: h_loop_filter_simple_c::<B>,

            vp8_h_loop_filter_simple_mb: simple_four::<B, false>,
            vp8_v_loop_filter_simple_mb: simple_four::<B, true>,

            vp8_loop_filter16y: loop_filter16y_c::<B>,
            vp8_loop_filter8uv: loop_filter8uv_c::<B>,
        }
    }
    #[cfg(feature = "asm")]
    let flags = wpd::cpu::flags();
    #[cfg(feature = "asm")]
    let table = wpd::with_simd_backend!(flags, |S| {
        let mut selected = table::<S, <S as wpd::simd::Backend>::Block>();
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if !flags.contains(wpd::cpu::CpuFlags::SSE2) {
            selected = table::<S, Scalar>();
        }
        selected.vp8_loop_filter16y = tiled::<S>;
        selected.vp8_loop_filter8uv = tiled_uv::<S>;
        selected
    })
    .unwrap_or_else(table::<Scalar, Scalar>);
    #[cfg(all(feature = "asm", any(target_arch = "x86", target_arch = "x86_64")))]
    let table = {
        use wpd::cpu::CpuFlags;
        if flags.contains(CpuFlags::SSE41) && !flags.contains(CpuFlags::SSE2) {
            VP8DSPContext {
                vp8_luma_dc_wht: luma_dc_wht_c::<wpd::simd::Sse2>,
                vp8_idct_dc_add: idct_dc_add_c::<wpd::simd::Sse2>,
                ..table
            }
        } else {
            table
        }
    };
    #[cfg(not(feature = "asm"))]
    let table = table::<Scalar, Scalar>();
    #[cfg(all(feature = "asm", target_arch = "arm"))]
    let table = {
        use wpd::cpu::CpuFlags;
        let mut table = table;
        if flags.contains(CpuFlags::NEON) || flags.contains(CpuFlags::ARMV6) {
            table.vp8_luma_dc_wht = luma_dc_wht_c::<wpd::simd::Fallback>;
            table.vp8_idct_add = if flags.contains(CpuFlags::NEON) {
                arm_idct::<false>
            } else {
                arm_idct::<true>
            };
        }
        table
    };
    // SAFETY: `c` is valid for a write of one `VP8DSPContext` per this
    // function's `# Safety` contract.
    unsafe { c.write(table) }
}
