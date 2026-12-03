use super::clip_uint8;

#[inline(always)]
fn clip_int8(v: i32) -> i32 {
    i32::from(clip_uint8(v + 0x80)) - 0x80
}

type Win = [i32; 8];

#[inline(always)]
fn load8<const VERT: bool>(buf: &[u8], q: usize, s: usize) -> Win {
    if !VERT {
        let r = &buf[q..q + 8];
        [
            r[0].into(),
            r[1].into(),
            r[2].into(),
            r[3].into(),
            r[4].into(),
            r[5].into(),
            r[6].into(),
            r[7].into(),
        ]
    } else {
        [
            buf[q].into(),
            buf[q + s].into(),
            buf[q + 2 * s].into(),
            buf[q + 3 * s].into(),
            buf[q + 4 * s].into(),
            buf[q + 5 * s].into(),
            buf[q + 6 * s].into(),
            buf[q + 7 * s].into(),
        ]
    }
}

#[inline(always)]
fn load4<const VERT: bool>(buf: &[u8], q: usize, s: usize) -> [i32; 4] {
    if !VERT {
        let r = &buf[q..q + 4];
        [r[0].into(), r[1].into(), r[2].into(), r[3].into()]
    } else {
        [
            buf[q].into(),
            buf[q + s].into(),
            buf[q + 2 * s].into(),
            buf[q + 3 * s].into(),
        ]
    }
}

#[inline(always)]
fn filter_common(buf: &mut [u8], w: [i32; 4], p1i: usize, s: usize, is4tap: bool) {
    let mut a = 3 * (w[2] - w[1]);

    if is4tap {
        a += clip_int8(w[0] - w[3]);
    }
    a = clip_int8(a);

    let f1 = (a + 4).min(127) >> 3;
    let f2 = (a + 3).min(127) >> 3;

    buf[p1i + s] = clip_uint8(w[1] + f2);
    buf[p1i + 2 * s] = clip_uint8(w[2] - f1);

    if !is4tap {
        let a = (f1 + 1) >> 1;
        buf[p1i] = clip_uint8(w[0] + a);
        buf[p1i + 3 * s] = clip_uint8(w[3] - a);
    }
}

#[inline(always)]
fn simple_limit(w: [i32; 4], flim: i32) -> bool {
    2 * (w[1] - w[2]).abs() + ((w[0] - w[3]).abs() >> 1) <= flim
}

#[inline(always)]
fn normal_limit(w: &Win, e: i32, i: i32) -> bool {
    let d = |a: usize, b: usize| (w[a] - w[b]).abs() <= i;

    simple_limit([w[2], w[3], w[4], w[5]], e)
        && d(0, 1)
        && d(1, 2)
        && d(2, 3)
        && d(7, 6)
        && d(6, 5)
        && d(5, 4)
}

#[inline(always)]
fn hev(w: &Win, thresh: i32) -> bool {
    (w[2] - w[3]).abs() > thresh || (w[5] - w[4]).abs() > thresh
}

#[inline(always)]
fn filter_mbedge(buf: &mut [u8], w: &Win, p2i: usize, s: usize) {
    let a = clip_int8(w[2] - w[5]);
    let a = clip_int8(a + 3 * (w[4] - w[3]));

    let a0 = (27 * a + 63) >> 7;
    let a1 = (18 * a + 63) >> 7;
    let a2 = (9 * a + 63) >> 7;

    buf[p2i] = clip_uint8(w[1] + a2);
    buf[p2i + s] = clip_uint8(w[2] + a1);
    buf[p2i + 2 * s] = clip_uint8(w[3] + a0);
    buf[p2i + 3 * s] = clip_uint8(w[4] - a0);
    buf[p2i + 4 * s] = clip_uint8(w[5] - a1);
    buf[p2i + 5 * s] = clip_uint8(w[6] - a2);
}

const fn strides<const VERT: bool>(stride: usize) -> (usize, usize) {
    if VERT {
        (1, stride)
    } else {
        (stride, 1)
    }
}

pub fn loop_filter<const SIZE: usize, const VERT: bool, const INNER: bool>(
    buf: &mut [u8],
    stride: usize,
    flim_e: i32,
    flim_i: i32,
    hev_thresh: i32,
) {
    let (sa, sb) = strides::<VERT>(stride);

    for j in 0..SIZE {
        let p3i = j * sa;
        let w = load8::<VERT>(buf, p3i, sb);

        if !normal_limit(&w, flim_e, flim_i) {
            continue;
        }
        let is4tap = hev(&w, hev_thresh);

        if is4tap || INNER {
            let taps = [w[2], w[3], w[4], w[5]];

            filter_common(buf, taps, p3i + 2 * sb, sb, is4tap);
        } else {
            filter_mbedge(buf, &w, p3i + sb, sb);
        }
    }
}

pub fn loop_filter_simple<const VERT: bool>(buf: &mut [u8], stride: usize, flim: i32) {
    let (sa, sb) = strides::<VERT>(stride);

    for j in 0..16 {
        let p1i = j * sa;
        let w = load4::<VERT>(buf, p1i, sb);

        if simple_limit(w, flim) {
            filter_common(buf, w, p1i, sb, true);
        }
    }
}

#[inline(always)]
pub fn luma_dc_wht(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
    for i in 0..4 {
        let d = |k: usize| i32::from(dc[k * 4 + i]);
        let (t0, t1) = (d(0) + d(3), d(1) + d(2));
        let (t2, t3) = (d(1) - d(2), d(0) - d(3));

        dc[i] = (t0 + t1) as i16;
        dc[4 + i] = (t3 + t2) as i16;
        dc[8 + i] = (t0 - t1) as i16;
        dc[12 + i] = (t3 - t2) as i16;
    }

    for i in 0..4 {
        let d = |k: usize| i32::from(dc[i * 4 + k]);
        let (t0, t1) = (d(0) + d(3) + 3, d(1) + d(2));
        let (t2, t3) = (d(1) - d(2), d(0) - d(3) + 3);

        dc[i * 4..i * 4 + 4].fill(0);

        block[i * 4][0] = ((t0 + t1) >> 3) as i16;
        block[i * 4 + 1][0] = ((t3 + t2) >> 3) as i16;
        block[i * 4 + 2][0] = ((t0 - t1) >> 3) as i16;
        block[i * 4 + 3][0] = ((t3 - t2) >> 3) as i16;
    }
}

#[inline(always)]
pub fn luma_dc_wht_dc(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
    let val = ((i32::from(dc[0]) + 3) >> 3) as i16;

    dc[0] = 0;
    for b in block.iter_mut() {
        b[0] = val;
    }
}

fn mul_20091(a: i32) -> i32 {
    ((a * 20091) >> 16) + a
}

fn mul_35468(a: i32) -> i32 {
    (a * 35468) >> 16
}

#[inline(always)]
pub fn idct_add(dst: &mut [u8], stride: usize, block: &mut [i16; 16]) {
    let mut tmp = [0i16; 16];

    for i in 0..4 {
        let b = |k: usize| i32::from(block[k * 4 + i]);
        let t0 = b(0) + b(2);
        let t1 = b(0) - b(2);
        let t2 = mul_35468(b(1)) - mul_20091(b(3));
        let t3 = mul_20091(b(1)) + mul_35468(b(3));

        for k in 0..4 {
            block[k * 4 + i] = 0;
        }

        tmp[i * 4] = (t0 + t3) as i16;
        tmp[i * 4 + 1] = (t1 + t2) as i16;
        tmp[i * 4 + 2] = (t1 - t2) as i16;
        tmp[i * 4 + 3] = (t0 - t3) as i16;
    }

    for i in 0..4 {
        let t = |k: usize| i32::from(tmp[k * 4 + i]);
        let t0 = t(0) + t(2);
        let t1 = t(0) - t(2);
        let t2 = mul_35468(t(1)) - mul_20091(t(3));
        let t3 = mul_20091(t(1)) + mul_35468(t(3));

        let row = &mut dst[i * stride..i * stride + 4];
        row[0] = clip_uint8(i32::from(row[0]) + ((t0 + t3 + 4) >> 3));
        row[1] = clip_uint8(i32::from(row[1]) + ((t1 + t2 + 4) >> 3));
        row[2] = clip_uint8(i32::from(row[2]) + ((t1 - t2 + 4) >> 3));
        row[3] = clip_uint8(i32::from(row[3]) + ((t0 - t3 + 4) >> 3));
    }
}

// LLVM 19 recognizes a saturating pack when the upper bound is clipped
// first, whereas i16::clamp produces extra vector clamps.
#[allow(clippy::manual_clamp)]
#[inline(always)]
pub fn idct_dc_add(dst: &mut [u8], stride: usize, block: &mut [i16; 16]) {
    let dc = ((i32::from(block[0]) + 4) >> 3) as i16;

    block[0] = 0;
    // The shifted DC lies in -4096..=4096; adding a byte fits in i16.
    for i in 0..4 {
        for p in &mut dst[i * stride..i * stride + 4] {
            *p = (i16::from(*p) + dc).min(255).max(0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(feature = "asm", any(target_arch = "x86", target_arch = "x86_64")))]
    #[test]
    fn x86_dc_rounding_wraps_before_the_shift() {
        if !std::arch::is_x86_feature_detected!("sse2") {
            return;
        }
        let dsp = Vp8Dsp::table::<crate::simd::Sse2, crate::simd::Sse2>();
        for dc in [32763, 32764, 32765, 32766, 32767] {
            let want = if dc == 32763 { 255 } else { 0 };
            let mut block = [0; 16];
            block[0] = dc;
            let mut blocks = [block; 4];
            let mut pixels = [128; 16];
            (dsp.idct_dc_add)(&mut pixels, 0, 4, &mut block);
            assert_eq!(pixels, [want; 16]);
            let mut chroma = [128; 64];
            (dsp.idct_dc_add4uv)(&mut chroma, 0, 8, &mut blocks);
            assert_eq!(chroma, [want; 64]);
        }
    }

    #[cfg(all(feature = "asm", target_arch = "x86_64"))]
    #[test]
    fn x86_full_wht_wraps_large_coefficients_before_the_shift() {
        let mut block = [[0; 16]; 16];
        let mut dc = [0; 16];
        dc[..2].fill(20000);
        let dsp = Vp8Dsp::table::<crate::simd::Sse2, crate::simd::Sse2>();
        (dsp.luma_dc_wht)(&mut block, &mut dc);
        assert_eq!(block[0][0], -3192);
        assert_eq!(dc, [0; 16]);
    }

    #[cfg(all(feature = "asm", target_arch = "x86_64"))]
    #[test]
    fn sparse_masks_select_each_x86_transform_independently() {
        use crate::cpu::CpuFlags as F;
        for (flags, wht, single, four) in [
            (F::AVX2, 5000, 255, 255),
            (F::SSE41, -3192, 0, 255),
            (F::SSE41.union(F::AVX2), -3192, 0, 255),
            (F::SSE2, -3192, 0, 0),
        ] {
            let dsp = Vp8Dsp::for_flags(flags);
            let mut dc = [0; 16];
            dc[..2].fill(20000);
            let mut blocks = [[0; 16]; 16];
            (dsp.luma_dc_wht)(&mut blocks, &mut dc);
            assert_eq!(blocks[0][0], wht);
            let mut coeff = [0; 16];
            coeff[0] = i16::MAX;
            let mut coeffs = [coeff; 4];
            let mut pixels = [128; 64];
            (dsp.idct_dc_add)(&mut pixels, 0, 4, &mut coeff);
            assert_eq!(pixels[0], single);
            (dsp.idct_dc_add4y)(&mut pixels, 0, 16, &mut coeffs);
            assert_eq!(pixels[0], four);
        }
    }

    #[test]
    fn dc_wht_preserves_ac_coefficients_for_every_dc_value() {
        for coefficient in i16::MIN..=i16::MAX {
            let mut blocks = [[123i16; 16]; 16];
            let mut dc = [77i16; 16];
            dc[0] = coefficient;
            luma_dc_wht_dc(&mut blocks, &mut dc);
            let expected = (i32::from(coefficient) + 3).div_euclid(8) as i16;
            for block in blocks {
                assert_eq!(block[0], expected);
                assert_eq!(&block[1..], &[123; 15]);
            }
            assert_eq!(dc[0], 0);
            assert_eq!(&dc[1..], &[77; 15]);
        }
    }

    #[test]
    fn dc_add_matches_clipping_for_every_coefficient() {
        const PIXELS: [u8; 16] = [
            0, 1, 2, 15, 16, 63, 64, 127, 128, 191, 192, 239, 240, 253, 254, 255,
        ];
        for dc in i16::MIN..=i16::MAX {
            let mut dst = [77u8; 4 * 9];
            let mut block = [123i16; 16];
            block[0] = dc;
            for y in 0..4 {
                dst[y * 9..y * 9 + 4].copy_from_slice(&PIXELS[y * 4..y * 4 + 4]);
            }
            idct_dc_add(&mut dst, 9, &mut block);
            for y in 0..4 {
                for x in 0..4 {
                    let want = (i32::from(PIXELS[y * 4 + x])
                        + ((i32::from(dc) + 4) >> 3))
                        .clamp(0, 255) as u8;
                    assert_eq!(dst[y * 9 + x], want);
                }
                assert_eq!(&dst[y * 9 + 4..(y + 1) * 9], &[77; 5]);
            }
            assert_eq!(block[0], 0);
            assert_eq!(&block[1..], &[123; 15]);
        }
    }

    #[test]
    fn a_flat_edge_is_left_alone() {
        let mut buf = [128u8; 8 * 4];
        let want = buf;

        loop_filter::<4, true, false>(&mut buf, 4, 20, 10, 7);
        assert_eq!(buf, want);
    }

    #[test]
    fn a_step_edge_is_smoothed() {
        let mut buf = [0u8; 8];

        buf[4..].fill(4);
        loop_filter::<1, true, false>(&mut buf, 1, 60, 10, 7);
        assert_eq!(buf, [0, 1, 1, 2, 2, 3, 3, 4]);
    }

    #[test]
    fn the_dc_only_transform_shifts_every_sample() {
        let mut block = [0i16; 16];
        let mut dst = [10u8; 16];

        block[0] = 16;
        idct_dc_add(&mut dst, 4, &mut block);
        assert_eq!(dst, [12u8; 16]);
        assert_eq!(block[0], 0);
    }

    #[test]
    fn the_transform_clears_its_coefficients() {
        let mut block = [7i16; 16];
        let mut dst = [128u8; 16];

        idct_add(&mut dst, 4, &mut block);
        assert_eq!(block, [0i16; 16]);
    }
}

pub type WhtFn = fn(&mut [[i16; 16]; 16], &mut [i16; 16]);
pub type IdctFn = fn(&mut [u8], usize, usize, &mut [i16; 16]);
pub type Idct4Fn = fn(&mut [u8], usize, usize, &mut [[i16; 16]; 4]);
pub type LfFn = fn(&mut [u8], usize, usize, i32, i32, i32);
pub type LfUvFn = fn(&mut [u8], usize, &mut [u8], usize, usize, i32, i32, i32);
pub type LfMbFn = fn(&mut [u8], usize, usize, i32, i32, i32, i32);
pub type LfUvMbFn = fn(&mut [u8], usize, &mut [u8], usize, usize, i32, i32, i32, i32);
pub type LfSimpleFn = fn(&mut [u8], usize, usize, i32);
pub type LfSimpleMbFn = fn(&mut [u8], usize, usize, i32, i32);
pub type LfAllFn = fn(&mut [u8], usize, usize, i32, i32, i32, i32, u32);
pub type LfUvAllFn =
    fn(&mut [u8], usize, &mut [u8], usize, usize, i32, i32, i32, i32, u32);

pub struct Vp8Dsp {
    pub luma_dc_wht: WhtFn,
    pub luma_dc_wht_dc: WhtFn,
    pub idct_add: IdctFn,
    pub idct_dc_add: IdctFn,
    pub idct_dc_add4y: Idct4Fn,
    pub idct_dc_add4uv: Idct4Fn,

    pub v_loop_filter16y: LfFn,
    pub h_loop_filter16y: LfFn,
    pub v_loop_filter8uv: LfUvFn,
    pub h_loop_filter8uv: LfUvFn,

    pub v_loop_filter16y_inner: LfFn,
    pub h_loop_filter16y_inner: LfFn,
    pub v_loop_filter8uv_inner: LfUvFn,
    pub h_loop_filter8uv_inner: LfUvFn,

    pub h_loop_filter16y_mb: LfMbFn,
    pub h_loop_filter8uv_mb: LfUvMbFn,
    pub v_loop_filter16y_mb: LfMbFn,
    pub v_loop_filter8uv_mb: LfUvMbFn,

    pub v_loop_filter_simple: LfSimpleFn,
    pub h_loop_filter_simple: LfSimpleFn,
    pub h_loop_filter_simple_mb: LfSimpleMbFn,
    pub v_loop_filter_simple_mb: LfSimpleMbFn,

    /* Every edge of a luma macroblock with inner edges, in the spec's order.
     * Bit 0 of the last argument asks for the left edge, bit 1 the top. Only
     * worth having where one kernel can keep the block in registers
     * throughout. */
    pub loop_filter16y: Option<LfAllFn>,
    pub loop_filter8uv: Option<LfUvAllFn>,
}

pub trait FilterOps: super::Platform {
    fn dc(dst: &mut [u8], stride: usize, block: &mut [i16; 16]) {
        idct_dc_add(dst, stride, block);
    }
    fn dc_four<const UV: bool>(p: &mut [u8], s: usize, block: &mut [[i16; 16]; 4]) {
        for (i, b) in block.iter_mut().enumerate() {
            let offset = if UV {
                4 * s * (i / 2) + 4 * (i % 2)
            } else {
                4 * i
            };
            Self::dc(&mut p[offset..], s, b);
        }
    }
    fn transform(dst: &mut [u8], stride: usize, block: &mut [i16; 16]) {
        idct_add(dst, stride, block);
    }
    fn wht(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
        luma_dc_wht(block, dc);
    }

    fn edge<const N: usize, const V: bool, const INNER: bool>(
        buf: &mut [u8],
        stride: usize,
        e: i32,
        i: i32,
        hev: i32,
    ) {
        loop_filter::<N, V, INNER>(buf, stride, e, i, hev);
    }
    fn simple_four<const V: bool>(buf: &mut [u8], stride: usize, e: i32, be: i32) {
        let step = if V { 4 * stride } else { 4 };
        for (k, t) in [e, be, be, be].into_iter().enumerate() {
            Self::simple::<V>(&mut buf[k * step..], stride, t);
        }
    }
    fn simple<const V: bool>(buf: &mut [u8], stride: usize, e: i32) {
        loop_filter_simple::<V>(buf, stride, e);
    }
}
impl FilterOps for super::Scalar {}

fn wht_c<B: FilterOps>(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
    B::wht(block, dc);
}

fn wht_dc_c<B: FilterOps>(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
    B::run(
        #[inline(always)]
        move || luma_dc_wht_dc(block, dc),
    );
}

fn idct_add_c<B: FilterOps>(p: &mut [u8], o: usize, s: usize, block: &mut [i16; 16]) {
    B::transform(&mut p[o..], s, block);
}

fn idct_dc_add_c<B: FilterOps>(
    p: &mut [u8],
    o: usize,
    s: usize,
    block: &mut [i16; 16],
) {
    B::dc(&mut p[o..], s, block);
}

fn idct_dc_add4y_c<B: FilterOps>(
    p: &mut [u8],
    o: usize,
    s: usize,
    block: &mut [[i16; 16]; 4],
) {
    B::dc_four::<false>(&mut p[o..], s, block);
}

fn idct_dc_add4uv_c<B: FilterOps>(
    p: &mut [u8],
    o: usize,
    s: usize,
    block: &mut [[i16; 16]; 4],
) {
    B::dc_four::<true>(&mut p[o..], s, block);
}

macro_rules! lf_c {
    ($name:ident, $size:literal, $vert:literal, $inner:literal, $back:expr) => {
        fn $name<B: FilterOps>(
            p: &mut [u8],
            o: usize,
            s: usize,
            e: i32,
            i: i32,
            hev: i32,
        ) {
            let back = $back(s);

            B::edge::<$size, $vert, $inner>(&mut p[o - back..], s, e, i, hev);
        }
    };
}

macro_rules! lf_uv_c {
    ($name:ident, $single:ident) => {
        #[allow(clippy::too_many_arguments)]
        fn $name<B: FilterOps>(
            u: &mut [u8],
            ou: usize,
            v: &mut [u8],
            ov: usize,
            s: usize,
            e: i32,
            i: i32,
            hev: i32,
        ) {
            $single::<B>(u, ou, s, e, i, hev);
            $single::<B>(v, ov, s, e, i, hev);
        }
    };
}

lf_c!(v16_c, 16, true, false, |s| 4 * s);
lf_c!(h16_c, 16, false, false, |_| 4);
lf_c!(v16_inner_c, 16, true, true, |s| 4 * s);
lf_c!(h16_inner_c, 16, false, true, |_| 4);
lf_c!(v8_c, 8, true, false, |s| 4 * s);
lf_c!(h8_c, 8, false, false, |_| 4);
lf_c!(v8_inner_c, 8, true, true, |s| 4 * s);
lf_c!(h8_inner_c, 8, false, true, |_| 4);

lf_uv_c!(v8uv_c, v8_c);
lf_uv_c!(h8uv_c, h8_c);
lf_uv_c!(v8uv_inner_c, v8_inner_c);
lf_uv_c!(h8uv_inner_c, h8_inner_c);

fn v_simple_c<B: FilterOps>(p: &mut [u8], o: usize, s: usize, flim: i32) {
    B::simple::<true>(&mut p[o - 2 * s..], s, flim);
}

fn h_simple_c<B: FilterOps>(p: &mut [u8], o: usize, s: usize, flim: i32) {
    B::simple::<false>(&mut p[o - 2..], s, flim);
}

macro_rules! mb_c {
    ($name:ident, $edge:ident, $inner:ident, $step:expr) => {
        fn $name<B: FilterOps>(
            p: &mut [u8],
            o: usize,
            s: usize,
            e: i32,
            be: i32,
            i: i32,
            hev: i32,
        ) {
            let step = $step(s);

            $edge::<B>(p, o, s, e, i, hev);
            $inner::<B>(p, o + step, s, be, i, hev);
            $inner::<B>(p, o + 2 * step, s, be, i, hev);
            $inner::<B>(p, o + 3 * step, s, be, i, hev);
        }
    };
}

macro_rules! uv_mb_c {
    ($name:ident, $edge:ident, $inner:ident, $step:expr) => {
        #[allow(clippy::too_many_arguments)]
        fn $name<B: FilterOps>(
            u: &mut [u8],
            ou: usize,
            v: &mut [u8],
            ov: usize,
            s: usize,
            e: i32,
            be: i32,
            i: i32,
            hev: i32,
        ) {
            let step = $step(s);

            $edge::<B>(u, ou, v, ov, s, e, i, hev);
            $inner::<B>(u, ou + step, v, ov + step, s, be, i, hev);
        }
    };
}

mb_c!(h16_mb_c, h16_c, h16_inner_c, |_| 4);
mb_c!(v16_mb_c, v16_c, v16_inner_c, |s: usize| 4 * s);
uv_mb_c!(h8uv_mb_c, h8uv_c, h8uv_inner_c, |_| 4);
uv_mb_c!(v8uv_mb_c, v8uv_c, v8uv_inner_c, |s: usize| 4 * s);

fn h_simple_mb_c<B: FilterOps>(p: &mut [u8], o: usize, s: usize, e: i32, be: i32) {
    B::simple_four::<false>(&mut p[o - 2..], s, e, be);
}

fn v_simple_mb_c<B: FilterOps>(p: &mut [u8], o: usize, s: usize, e: i32, be: i32) {
    B::simple_four::<true>(&mut p[o - 2 * s..], s, e, be);
}

impl Vp8Dsp {
    pub const fn scalar() -> Self {
        Self::table::<super::Scalar, super::Scalar>()
    }
    const fn table<B: FilterOps, T: FilterOps>() -> Self {
        Self {
            luma_dc_wht: wht_c::<T>,
            luma_dc_wht_dc: wht_dc_c::<T>,
            idct_add: idct_add_c::<T>,
            idct_dc_add: idct_dc_add_c::<T>,
            idct_dc_add4y: idct_dc_add4y_c::<T>,
            idct_dc_add4uv: idct_dc_add4uv_c::<T>,

            v_loop_filter16y: v16_c::<B>,
            h_loop_filter16y: h16_c::<B>,
            v_loop_filter8uv: v8uv_c::<B>,
            h_loop_filter8uv: h8uv_c::<B>,

            v_loop_filter16y_inner: v16_inner_c::<B>,
            h_loop_filter16y_inner: h16_inner_c::<B>,
            v_loop_filter8uv_inner: v8uv_inner_c::<B>,
            h_loop_filter8uv_inner: h8uv_inner_c::<B>,

            h_loop_filter16y_mb: h16_mb_c::<B>,
            h_loop_filter8uv_mb: h8uv_mb_c::<B>,
            v_loop_filter16y_mb: v16_mb_c::<B>,
            v_loop_filter8uv_mb: v8uv_mb_c::<B>,

            v_loop_filter_simple: v_simple_c::<B>,
            h_loop_filter_simple: h_simple_c::<B>,
            h_loop_filter_simple_mb: h_simple_mb_c::<B>,
            v_loop_filter_simple_mb: v_simple_mb_c::<B>,

            loop_filter16y: None,
            loop_filter8uv: None,
        }
    }

    pub fn new() -> Self {
        #[cfg(feature = "asm")]
        return Self::for_flags(crate::cpu::flags());
        #[cfg(not(feature = "asm"))]
        Self::scalar()
    }

    #[cfg(feature = "asm")]
    fn for_flags(flags: crate::cpu::CpuFlags) -> Self {
        #[cfg(target_arch = "arm")]
        {
            use crate::cpu::CpuFlags;
            if flags.contains(CpuFlags::ARMV6) || flags.contains(CpuFlags::NEON) {
                let mut dsp = Self::scalar();
                dsp.idct_add = if flags.contains(CpuFlags::NEON) {
                    crate::simd::vp8::arm_idct::<false>
                } else {
                    crate::simd::vp8::arm_idct::<true>
                };
                dsp.luma_dc_wht = <fearless_simd::Fallback as FilterOps>::wht;
                return dsp;
            }
        }
        let table = crate::with_simd_backend!(flags, |S| {
            let mut table = Self::table::<S, <S as crate::simd::Backend>::Block>();
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            if !flags.contains(crate::cpu::CpuFlags::SSE2) {
                table = Self::table::<S, super::Scalar>();
            }
            table.loop_filter16y = Some(crate::simd::vp8::luma::<S>);
            table.loop_filter8uv = Some(crate::simd::vp8::chroma::<S>);
            table
        })
        .unwrap_or_else(Self::scalar);
        // Numeric masks select each instruction set independently. SSE4.1
        // supplied just these two transforms when SSE2 was masked out.
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if flags.contains(crate::cpu::CpuFlags::SSE41)
            && !flags.contains(crate::cpu::CpuFlags::SSE2)
        {
            return Self {
                luma_dc_wht: wht_c::<crate::simd::Sse2>,
                idct_dc_add: idct_dc_add_c::<crate::simd::Sse2>,
                ..table
            };
        }
        table
    }
}

impl Default for Vp8Dsp {
    fn default() -> Self {
        Self::new()
    }
}
