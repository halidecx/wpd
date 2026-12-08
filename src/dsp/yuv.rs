use crate::image::Format;

pub const LAYOUT_ARGB: usize = 0;
pub const LAYOUT_RGBA: usize = 1;
pub const LAYOUT_BGRA: usize = 2;
pub const LAYOUT_RGB: usize = 3;
pub const LAYOUT_BGR: usize = 4;
pub const LAYOUT_NB: usize = 5;

pub const UPSAMPLE_BLOCK: usize = 32;

/// Normalized sinc(x) * sinc(x / 5) at the quarter-sample phase, Q14.
/// The opposite phase reverses these ten coefficients. Their exact sum
/// preserves constant chroma; negative lobes must survive the first pass.
pub const LANCZOS5: [i16; 10] =
    [148, -495, 1146, -2658, 14699, 4740, -1709, 767, -295, 41];

pub type ChromaHorizontalFn = fn(&mut [i16], &[u8]);
pub type ChromaRowFn<const N: usize = 10> =
    fn(&mut [u8], &[u8], &[&[i16]; N], &[&[i16]; N], bool);

/// Each pair reads eleven samples, including the caller's replicated edges.
/// Q6 intermediates keep sub-byte precision and overshoot without clipping.
#[inline(always)]
pub fn chroma_horizontal(dst: &mut [i16], src: &[u8]) {
    for (i, pair) in dst.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let mut even = 128;
        let mut odd = 128;

        for t in 0..10 {
            even += i32::from(src[i + t]) * i32::from(LANCZOS5[9 - t]);
            odd += i32::from(src[i + t + 1]) * i32::from(LANCZOS5[t]);
        }
        pair[0] = (even >> 8) as i16;
        pair[1] = (odd >> 8) as i16;
    }
}

#[inline(always)]
pub fn chroma_row<const L: usize>(
    dst: &mut [u8],
    y: &[u8],
    u: &[&[i16]; 10],
    v: &[&[i16]; 10],
    odd: bool,
) {
    let coeffs = if odd {
        LANCZOS5
    } else {
        std::array::from_fn(|t| LANCZOS5[9 - t])
    };
    let c = channels(L);

    for (x, (d, &y)) in dst.chunks_exact_mut(bpp(L)).zip(y).enumerate() {
        let mut us = 1 << 13;
        let mut vs = 1 << 13;

        for t in 0..10 {
            us += i32::from(u[t][x]) * i32::from(coeffs[t]);
            vs += i32::from(v[t][x]) * i32::from(coeffs[t]);
        }
        // Keep Q6 and signed overshoot through the matrix; clipping chroma
        // first would change colors that still fit the RGB gamut.
        let u = (us >> 14) - 128 * 64;
        let v = (vs >> 14) - 128 * 64;
        let y = (i32::from(y) - 16) * (19077 * 64);
        let clip = |n: i32| ((n + (1 << 19)) >> 20).clamp(0, 255) as u8;

        if bpp(L) == 4 {
            d[c[0]] = 255;
        }
        d[c[1]] = clip(y + v * 26149);
        d[c[2]] = clip(y - u * 6419 - v * 13320);
        d[c[3]] = clip(y + u * 33050);
    }
}

/// Tuned three-tap interpolation in Q6, padded for the two reversed phases.
/// The coefficients sum to 64; the horizontal result fits signed 16 bits.
pub const FAST_CHROMA: [i16; 4] = [-10, 59, 15, 0];
pub type FastChromaRowFn = ChromaRowFn<4>;

// Center chroma once per source row. The normalized vertical filter preserves
// the offset exactly, avoiding a subtraction for every output pixel.
#[inline(always)]
pub fn fast_chroma_horizontal(dst: &mut [i16], src: &[u8]) {
    for (i, pair) in dst.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let mut even = -128 * 64;
        let mut odd = -128 * 64;

        for t in 0..4 {
            even += i32::from(src[i + t]) * i32::from(FAST_CHROMA[3 - t]);
            odd += i32::from(src[i + t + 1]) * i32::from(FAST_CHROMA[t]);
        }
        pair[0] = even as i16;
        pair[1] = odd as i16;
    }
}

#[inline(always)]
pub fn fast_chroma_row<const L: usize>(
    dst: &mut [u8],
    y: &[u8],
    u: &[&[i16]; 4],
    v: &[&[i16]; 4],
    odd: bool,
) {
    let coeffs = if odd {
        FAST_CHROMA
    } else {
        std::array::from_fn(|t| FAST_CHROMA[3 - t])
    };
    let c = channels(L);

    for (x, (d, &y)) in dst.chunks_exact_mut(bpp(L)).zip(y).enumerate() {
        let mut us = 1 << 5;
        let mut vs = 1 << 5;

        for t in 0..4 {
            us += i32::from(u[t][x]) * i32::from(coeffs[t]);
            vs += i32::from(v[t][x]) * i32::from(coeffs[t]);
        }
        // Keep Q6 and signed overshoot through the matrix; clipping chroma
        // first would change colors that still fit the RGB gamut.
        let u = us >> 6;
        let v = vs >> 6;
        let y = (i32::from(y) - 16) * (19077 * 64);
        let clip = |n: i32| ((n + (1 << 19)) >> 20).clamp(0, 255) as u8;

        if bpp(L) == 4 {
            d[c[0]] = 255;
        }
        d[c[1]] = clip(y + v * 26149);
        d[c[2]] = clip(y - u * 6419 - v * 13320);
        d[c[3]] = clip(y + u * 33050);
    }
}

pub const fn bpp(layout: usize) -> usize {
    if layout == LAYOUT_RGB || layout == LAYOUT_BGR {
        3
    } else {
        4
    }
}

const fn channels(layout: usize) -> [usize; 4] {
    match layout {
        LAYOUT_RGBA => [3, 0, 1, 2],
        LAYOUT_BGRA => [3, 2, 1, 0],
        LAYOUT_RGB => [0, 0, 1, 2],
        LAYOUT_BGR => [0, 2, 1, 0],
        _ => [0, 1, 2, 3],
    }
}

const YUV_FIX2: u32 = 6;
const YUV_MASK2: i32 = (256 << YUV_FIX2) - 1;

#[inline(always)]
const fn yuv_mult_hi(v: i32, coeff: i32) -> i32 {
    (v * coeff) >> 8
}

#[inline(always)]
const fn yuv_clip8(v: i32) -> i32 {
    if v & !YUV_MASK2 == 0 {
        v >> YUV_FIX2
    } else if v < 0 {
        0
    } else {
        255
    }
}

#[inline(always)]
const fn yuv_to_r(y: i32, v: i32) -> i32 {
    yuv_clip8(yuv_mult_hi(y, 19077) + yuv_mult_hi(v, 26149) - 14234)
}

#[inline(always)]
const fn yuv_to_g(y: i32, u: i32, v: i32) -> i32 {
    yuv_clip8(
        yuv_mult_hi(y, 19077) - yuv_mult_hi(u, 6419) - yuv_mult_hi(v, 13320) + 8708,
    )
}

#[inline(always)]
const fn yuv_to_b(y: i32, u: i32) -> i32 {
    yuv_clip8(yuv_mult_hi(y, 19077) + yuv_mult_hi(u, 33050) - 17685)
}

#[inline(always)]
pub fn yuv_to_out<const L: usize>(y: i32, u: i32, v: i32, out: &mut [u8]) {
    let c = channels(L);
    let out = &mut out[..bpp(L)];

    if bpp(L) == 4 {
        out[c[0]] = 0xff;
    }
    out[c[1]] = yuv_to_r(y, v) as u8;
    out[c[2]] = yuv_to_g(y, u, v) as u8;
    out[c[3]] = yuv_to_b(y, u) as u8;
}

#[inline(always)]
const fn load_uv(u: u8, v: u8) -> u32 {
    u as u32 | ((v as u32) << 16)
}

#[inline(always)]
fn corner<const L: usize>(y: u8, near: u32, far: u32, out: &mut [u8]) {
    let uv = (3 * near + far + 0x0002_0002) >> 2;

    yuv_to_out::<L>(y.into(), (uv & 0xff) as i32, (uv >> 16) as i32, out);
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
pub fn upsample_pairs<const L: usize>(
    top_y: &[u8],
    bottom_y: Option<&[u8]>,
    top_u: &[u8],
    top_v: &[u8],
    cur_u: &[u8],
    cur_v: &[u8],
    top_dst: &mut [u8],
    mut bottom_dst: Option<&mut [u8]>,
    first: usize,
    last: usize,
    pix: usize,
) {
    let bpp = bpp(L);
    let mut tl_uv = load_uv(top_u[first - 1], top_v[first - 1]);
    let mut l_uv = load_uv(cur_u[first - 1], cur_v[first - 1]);
    let mut p = pix;

    for x in first..=last {
        let t_uv = load_uv(top_u[x], top_v[x]);
        let uv = load_uv(cur_u[x], cur_v[x]);
        let avg = tl_uv + t_uv + l_uv + uv + 0x0008_0008;
        let diag_12 = (avg + 2 * (t_uv + l_uv)) >> 3;
        let diag_03 = (avg + 2 * (tl_uv + uv)) >> 3;
        let uv0 = (diag_12 + tl_uv) >> 1;
        let uv1 = (diag_03 + t_uv) >> 1;

        yuv_to_out::<L>(
            top_y[p].into(),
            (uv0 & 0xff) as i32,
            (uv0 >> 16) as i32,
            &mut top_dst[bpp * p..],
        );
        yuv_to_out::<L>(
            top_y[p + 1].into(),
            (uv1 & 0xff) as i32,
            (uv1 >> 16) as i32,
            &mut top_dst[bpp * (p + 1)..],
        );
        if let (Some(by), Some(bd)) = (bottom_y, bottom_dst.as_deref_mut()) {
            let b0 = (diag_03 + l_uv) >> 1;
            let b1 = (diag_12 + uv) >> 1;

            yuv_to_out::<L>(
                by[p].into(),
                (b0 & 0xff) as i32,
                (b0 >> 16) as i32,
                &mut bd[bpp * p..],
            );
            yuv_to_out::<L>(
                by[p + 1].into(),
                (b1 & 0xff) as i32,
                (b1 >> 16) as i32,
                &mut bd[bpp * (p + 1)..],
            );
        }
        tl_uv = t_uv;
        l_uv = uv;
        p += 2;
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
pub fn upsample_edge<const L: usize>(
    top_y: u8,
    bottom_y: Option<u8>,
    top_u: u8,
    top_v: u8,
    cur_u: u8,
    cur_v: u8,
    top_dst: &mut [u8],
    bottom_dst: Option<&mut [u8]>,
) {
    let t_uv = load_uv(top_u, top_v);
    let c_uv = load_uv(cur_u, cur_v);

    corner::<L>(top_y, t_uv, c_uv, top_dst);
    if let (Some(y), Some(dst)) = (bottom_y, bottom_dst) {
        corner::<L>(y, c_uv, t_uv, dst);
    }
}

#[inline(always)]
pub fn dispatch_alpha_first(dst: &mut [u8], src: &[u8]) {
    for (d, &a) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src) {
        d[0] = a;
    }
}

#[inline(always)]
pub fn dispatch_alpha_last(dst: &mut [u8], src: &[u8]) {
    for (d, &a) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src) {
        d[3] = a;
    }
}

#[inline(always)]
pub fn pack_rgba(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let pixel = u32::from_le_bytes(*s).rotate_right(8);
        d.copy_from_slice(&pixel.to_le_bytes());
    }
}

#[inline(always)]
pub fn pack_bgra(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let pixel = u32::from_le_bytes(*s).swap_bytes();
        d.copy_from_slice(&pixel.to_le_bytes());
    }
}

#[inline(always)]
pub fn pack_rgb(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        d[0] = s[1];
        d[1] = s[2];
        d[2] = s[3];
    }
}

#[inline(always)]
pub fn pack_bgr(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        d[0] = s[3];
        d[1] = s[2];
        d[2] = s[1];
    }
}

#[inline(always)]
pub fn pack_rgb565(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        d[0] = (s[1] & 0xf8) | (s[2] >> 5);
        d[1] = (s[2] << 3 & 0xe0) | (s[3] >> 3);
    }
}

#[inline(always)]
pub fn pack_bgr565(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        d[0] = (s[2] << 3 & 0xe0) | (s[3] >> 3);
        d[1] = (s[1] & 0xf8) | (s[2] >> 5);
    }
}

#[inline(always)]
pub fn pack_rgba4444(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        d[0] = (s[1] & 0xf0) | (s[2] >> 4);
        d[1] = (s[3] & 0xf0) | (s[0] >> 4);
    }
}

#[inline(always)]
pub fn pack_bgra4444(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        d[0] = (s[3] & 0xf0) | (s[0] >> 4);
        d[1] = (s[1] & 0xf0) | (s[2] >> 4);
    }
}

#[inline(always)]
const fn premultiply(x: u8, m: u32) -> u8 {
    ((x as u32 * m) >> 23) as u8
}

#[inline(always)]
pub fn premultiply_row(rgba: &mut [u8], alpha_first: bool) {
    let (ai, r) = if alpha_first { (0, 1) } else { (3, 0) };

    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[ai] as u32;

        if a != 0xff {
            let m = a * 32897;

            px[r] = premultiply(px[r], m);
            px[r + 1] = premultiply(px[r + 1], m);
            px[r + 2] = premultiply(px[r + 2], m);
        }
    }
}

#[inline(always)]
pub fn premultiply_row_4444(rgba4444: &mut [u8], swap: bool) {
    let (i_rg, i_ba) = if swap { (1, 0) } else { (0, 1) };

    for px in rgba4444.as_chunks_mut::<2>().0 {
        let rg = px[i_rg] as u32;
        let ba = px[i_ba] as u32;
        let a = ba & 0x0f;
        let mult = a * 0x1111;
        let r = (((rg & 0xf0) | (rg >> 4)) * mult) >> 16;
        let g = (((rg & 0x0f) | (rg << 4 & 0xf0)) * mult) >> 16;
        let b = (((ba & 0xf0) | (ba >> 4)) * mult) >> 16;

        px[i_rg] = ((r & 0xf0) | (g >> 4 & 0x0f)) as u8;
        px[i_ba] = ((b & 0xf0) | a) as u8;
    }
}

/* libwebp's WebPMultRow and WebPMultARGBRow: multiply a plane row by its
 * alpha row, or an ARGB row's colour channels by its own alpha. The inverse
 * undoes it with a division per pixel, which no lane arithmetic reaches. */
const MFIX: u32 = 24;
const MHALF: u32 = 1 << (MFIX - 1);
const KINV_255: u32 = (1 << MFIX) / 255;
const INVERSE_ALPHA: [u32; 256] = {
    let mut scales = [0; 256];
    let mut a = 1;
    while a < 256 {
        scales[a] = (255 << MFIX) / a as u32;
        a += 1;
    }
    scales
};

fn alpha_mult(x: u8, scale: u32) -> u8 {
    ((u32::from(x).wrapping_mul(scale).wrapping_add(MHALF)) >> MFIX) as u8
}

fn alpha_scale(a: u8, inverse: bool) -> u32 {
    if inverse {
        INVERSE_ALPHA[usize::from(a)]
    } else {
        u32::from(a) * KINV_255
    }
}

#[inline(always)]
pub fn premultiply_argb_row(argb: &mut [u8], inverse: bool) {
    for p in argb.as_chunks_mut::<4>().0 {
        let a = p[0];

        if a == 0xFF {
            continue;
        }
        if a == 0 {
            p[1..4].fill(0);
            continue;
        }

        let scale = alpha_scale(a, inverse);

        for v in &mut p[1..4] {
            *v = alpha_mult(*v, scale);
        }
    }
}

#[inline(always)]
pub fn multiply_row(plane: &mut [u8], alpha: &[u8], inverse: bool) {
    for (p, &a) in plane.iter_mut().zip(alpha) {
        if a == 255 {
            continue;
        }
        *p = if a != 0 {
            alpha_mult(*p, alpha_scale(a, inverse))
        } else {
            0
        };
    }
}

const GAMMA_FIX: u32 = 12;
const GAMMA_TAB_FIX: u32 = 7;
const GAMMA_TAB_SIZE: usize = 1 << (GAMMA_FIX - GAMMA_TAB_FIX);
const GAMMA_TAB_SCALE: i32 = 1 << GAMMA_TAB_FIX;
const GAMMA_TAB_ROUNDER: i32 = GAMMA_TAB_SCALE >> 1;
const ALPHA_FIX: u32 = 19;

pub static GAMMA_TO_LINEAR: [u16; 257] = [
    0, 49, 85, 117, 147, 176, 204, 231, 257, 282, 307, 331, 355, 379, 402, 425, 447,
    469, 491, 513, 534, 556, 577, 598, 618, 639, 659, 679, 699, 719, 739, 759, 778,
    798, 817, 836, 855, 874, 893, 912, 930, 949, 967, 986, 1004, 1022, 1040, 1059,
    1077, 1094, 1112, 1130, 1148, 1165, 1183, 1200, 1218, 1235, 1252, 1270, 1287, 1304,
    1321, 1338, 1355, 1372, 1389, 1406, 1422, 1439, 1456, 1472, 1489, 1505, 1522, 1538,
    1555, 1571, 1587, 1604, 1620, 1636, 1652, 1668, 1684, 1700, 1716, 1732, 1748, 1764,
    1780, 1796, 1812, 1827, 1843, 1859, 1874, 1890, 1905, 1921, 1937, 1952, 1967, 1983,
    1998, 2014, 2029, 2044, 2059, 2075, 2090, 2105, 2120, 2135, 2151, 2166, 2181, 2196,
    2211, 2226, 2241, 2256, 2270, 2285, 2300, 2315, 2330, 2345, 2359, 2374, 2389, 2403,
    2418, 2433, 2447, 2462, 2477, 2491, 2506, 2520, 2535, 2549, 2564, 2578, 2592, 2607,
    2621, 2636, 2650, 2664, 2679, 2693, 2707, 2721, 2736, 2750, 2764, 2778, 2792, 2806,
    2820, 2835, 2849, 2863, 2877, 2891, 2905, 2919, 2933, 2947, 2961, 2975, 2988, 3002,
    3016, 3030, 3044, 3058, 3072, 3085, 3099, 3113, 3127, 3140, 3154, 3168, 3182, 3195,
    3209, 3222, 3236, 3250, 3263, 3277, 3291, 3304, 3318, 3331, 3345, 3358, 3372, 3385,
    3399, 3412, 3426, 3439, 3452, 3466, 3479, 3493, 3506, 3519, 3533, 3546, 3559, 3573,
    3586, 3599, 3612, 3626, 3639, 3652, 3665, 3678, 3692, 3705, 3718, 3731, 3744, 3757,
    3771, 3784, 3797, 3810, 3823, 3836, 3849, 3862, 3875, 3888, 3901, 3914, 3927, 3940,
    3953, 3966, 3979, 3992, 4005, 4018, 4031, 4044, 4056, 4069, 4082, 4095, 0,
];

pub static LINEAR_TO_GAMMA: [u16; GAMMA_TAB_SIZE + 1] = [
    0, 3, 8, 13, 19, 25, 31, 38, 45, 52, 60, 67, 75, 83, 91, 99, 107, 116, 124, 133,
    142, 151, 160, 169, 178, 187, 197, 206, 216, 226, 235, 245, 255,
];

#[inline(always)]
fn gamma_to_linear(v: u8) -> u32 {
    GAMMA_TO_LINEAR[v as usize] as u32
}

// The converter sums four 12-bit linear samples (two for an odd column).
// Cache the exact interpolated result for each possible sum.
static GAMMA_SUM: [u16; 4 * 4095 + 1] = {
    let mut out = [0; 4 * 4095 + 1];
    let mut i = 0;
    while i < out.len() {
        let pos = i >> (GAMMA_TAB_FIX + 2);
        let x = i as i32 & ((GAMMA_TAB_SCALE << 2) - 1);
        let y = LINEAR_TO_GAMMA[pos + 1] as i32 * x
            + LINEAR_TO_GAMMA[pos] as i32 * ((GAMMA_TAB_SCALE << 2) - x);
        out[i] = ((y + GAMMA_TAB_ROUNDER) >> GAMMA_TAB_FIX) as u16;
        i += 1;
    }
    out
};

// Reuse the alpha-weighted gamma value for all three components.
static WEIGHTED_GAMMA: [[u32; 256]; 256] = {
    let mut rows = [[0; 256]; 256];
    let mut a = 0;
    while a < 256 {
        let mut c = 0;
        while c < 256 {
            rows[a][c] = a as u32 * GAMMA_TO_LINEAR[c] as u32;
            c += 1;
        }
        a += 1;
    }
    rows
};
const CHROMA_ALPHA_RECIP: [u32; 1021] = {
    let mut out = [0; 1021];
    let mut i = 1;
    while i < out.len() {
        out[i] = (1 << ALPHA_FIX) / i as u32;
        i += 1;
    }
    out
};

#[inline(always)]
fn linear_to_gamma(base_value: u32, shift: u32) -> i32 {
    GAMMA_SUM[(base_value << shift) as usize] as i32
}

const YUV_FIX: u32 = 16;
const YUV_HALF: i32 = 1 << (YUV_FIX - 1);

#[inline(always)]
const fn rgb_to_y(r: i32, g: i32, b: i32) -> i32 {
    (16839 * r + 33059 * g + 6420 * b + YUV_HALF + (16 << YUV_FIX)) >> YUV_FIX
}

#[inline(always)]
const fn clip_uv(uv: i32) -> i32 {
    let uv = (uv + (YUV_HALF << 2) + (128 << (YUV_FIX + 2))) >> (YUV_FIX + 2);

    if uv & !0xff == 0 {
        uv
    } else if uv < 0 {
        0
    } else {
        255
    }
}

#[inline(always)]
const fn rgb_to_u(r: i32, g: i32, b: i32) -> i32 {
    clip_uv(-9719 * r - 19081 * g + 28800 * b)
}

#[inline(always)]
const fn rgb_to_v(r: i32, g: i32, b: i32) -> i32 {
    clip_uv(28800 * r - 24116 * g - 4684 * b)
}

#[inline(always)]
pub fn argb_to_y(y: &mut [u8], argb: &[u8]) {
    for (o, px) in y.iter_mut().zip(argb.as_chunks::<4>().0) {
        *o = rgb_to_y(px[1].into(), px[2].into(), px[3].into()) as u8;
    }
}

#[inline(always)]
pub fn argb_to_yuv444(y: &mut [u8], u: &mut [u8], v: &mut [u8], argb: &[u8]) {
    let planes = y.iter_mut().zip(u).zip(v);

    for (((oy, ou), ov), px) in planes.zip(argb.as_chunks::<4>().0) {
        let (r, g, b) = (px[1] as i32, px[2] as i32, px[3] as i32);

        *oy = rgb_to_y(r, g, b) as u8;
        *ou = rgb_to_u(4 * r, 4 * g, 4 * b) as u8;
        *ov = rgb_to_v(4 * r, 4 * g, 4 * b) as u8;
    }
}

#[inline(always)]
fn sum2(argb: &[u8], c: usize, j: usize, stride: usize) -> i32 {
    linear_to_gamma(
        gamma_to_linear(argb[j + c]) + gamma_to_linear(argb[j + c + stride]),
        1,
    )
}

#[inline(always)]
fn sum_weighted(
    argb: &[u8],
    c: usize,
    j: usize,
    total_a: u32,
    step: usize,
    stride: usize,
) -> i32 {
    let sum = argb[j] as u32 * gamma_to_linear(argb[j + c])
        + argb[j + step] as u32 * gamma_to_linear(argb[j + c + step])
        + argb[j + stride] as u32 * gamma_to_linear(argb[j + c + stride])
        + argb[j + stride + step] as u32 * gamma_to_linear(argb[j + c + stride + step]);
    let inv = CHROMA_ALPHA_RECIP[total_a as usize];

    linear_to_gamma(sum.wrapping_mul(inv) >> (ALPHA_FIX - 2), 0)
}

#[inline(always)]
pub fn argb_to_uv(
    u: &mut [u8],
    v: &mut [u8],
    argb: &[u8],
    stride: usize,
    num_pixels: usize,
    weight_alpha: bool,
) {
    let pairs = num_pixels >> 1;

    if num_pixels == 0 {
        return;
    }
    let top = &argb[..pairs * 8];
    let bottom = &argb[stride..stride + pairs * 8];
    for ((up, vp), (top, bot)) in u[..pairs]
        .iter_mut()
        .zip(&mut v[..pairs])
        .zip(top.as_chunks::<8>().0.iter().zip(bottom.as_chunks::<8>().0))
    {
        let weights = [top[0], top[4], bot[0], bot[4]].map(u32::from);
        let total = weights.iter().sum::<u32>();
        let [r, g, b] = if weight_alpha && total != 0 && total != 1020 {
            let [a, b, c, d] = weights.map(|a| &WEIGHTED_GAMMA[a as usize]);
            let inv = CHROMA_ALPHA_RECIP[total as usize];
            [1, 2, 3].map(|i| {
                let linear = a[top[i] as usize]
                    + b[top[4 + i] as usize]
                    + c[bot[i] as usize]
                    + d[bot[4 + i] as usize];
                linear_to_gamma((linear * inv) >> 17, 0)
            })
        } else {
            [1, 2, 3].map(|i| {
                linear_to_gamma(
                    [top[i], top[4 + i], bot[i], bot[4 + i]]
                        .map(gamma_to_linear)
                        .iter()
                        .sum(),
                    0,
                )
            })
        };
        // The rounding bias makes the low word positive for every RGB input,
        // so the two fixed-point chroma sums can share one multiply per channel.
        const fn uv(u: i64, v: i64) -> i64 {
            (v << 32) + u
        }
        let bias = (1 << 17) + (128 << 18);
        let both = uv(bias, bias)
            + i64::from(r) * uv(-9719, 28800)
            + i64::from(g) * uv(-19081, -24116)
            + i64::from(b) * uv(28800, -4684);
        *up = (both >> 18) as u8;
        *vp = (both >> 50) as u8;
    }
    if num_pixels & 1 != 0 {
        let j = 8 * pairs;
        let total_a = 2 * (argb[j] as u32 + argb[j + stride] as u32);
        let (r, g, b) = if !weight_alpha || total_a == 4 * 0xff || total_a == 0 {
            (
                sum2(argb, 1, j, stride),
                sum2(argb, 2, j, stride),
                sum2(argb, 3, j, stride),
            )
        } else {
            (
                sum_weighted(argb, 1, j, total_a, 0, stride),
                sum_weighted(argb, 2, j, total_a, 0, stride),
                sum_weighted(argb, 3, j, total_a, 0, stride),
            )
        };

        u[pairs] = rgb_to_u(r, g, b) as u8;
        v[pairs] = rgb_to_v(r, g, b) as u8;
    }
}

pub fn extract_alpha(dst: &mut [u8], argb: &[u8]) {
    for (d, px) in dst.iter_mut().zip(argb.as_chunks::<4>().0) {
        *d = px[0];
    }
}

#[inline(always)]
pub fn yuv444_row<const L: usize>(dst: &mut [u8], y: &[u8], u: &[u8], v: &[u8]) {
    let src = y.iter().zip(u).zip(v);

    for (out, ((&yy, &uu), &vv)) in dst.chunks_exact_mut(bpp(L)).zip(src) {
        yuv_to_out::<L>(yy.into(), uu.into(), vv.into(), out);
    }
}

#[inline(always)]
pub fn yuv420_row<const L: usize>(dst: &mut [u8], y: &[u8], u: &[u8], v: &[u8]) {
    let count = u.len().min(v.len()).saturating_mul(2);
    for (i, (out, &yy)) in dst.chunks_exact_mut(bpp(L)).zip(y).take(count).enumerate() {
        yuv_to_out::<L>(yy.into(), u[i >> 1].into(), v[i >> 1].into(), out);
    }
}

pub struct UpsampleSrc<'a> {
    pub top_y: &'a [u8],
    pub bottom_y: Option<&'a [u8]>,
    pub top_u: &'a [u8],
    pub top_v: &'a [u8],
    pub cur_u: &'a [u8],
    pub cur_v: &'a [u8],
}

pub struct UpsampleDst<'a> {
    pub top: &'a mut [u8],
    pub bottom: Option<&'a mut [u8]>,
}

pub type UpsampleBlockFn = fn(&UpsampleSrc<'_>, &mut UpsampleDst<'_>, usize);

pub type RowFn = fn(&mut [u8], &[u8]);
pub type YuvRowFn = fn(&mut [u8], &[u8], &[u8], &[u8]);
pub type ArgbToYuv444Fn = fn(&mut [u8], &mut [u8], &mut [u8], &[u8]);
pub type ArgbToUvFn = fn(&mut [u8], &mut [u8], &[u8], usize, usize, bool);

#[inline(always)]
pub fn upsample_block<const L: usize>(
    src: &UpsampleSrc<'_>,
    dst: &mut UpsampleDst<'_>,
    blocks: usize,
) {
    upsample_pairs::<L>(
        src.top_y,
        src.bottom_y,
        src.top_u,
        src.top_v,
        src.cur_u,
        src.cur_v,
        dst.top,
        dst.bottom.as_deref_mut(),
        1,
        blocks * (UPSAMPLE_BLOCK / 2),
        0,
    );
}

#[derive(Clone)]
pub struct YuvDsp {
    pub fast_chroma_horizontal: ChromaHorizontalFn,
    pub fast_chroma_row: [FastChromaRowFn; LAYOUT_NB],
    pub chroma_horizontal: ChromaHorizontalFn,
    pub chroma_row: [ChromaRowFn; LAYOUT_NB],
    pub upsample_block: [UpsampleBlockFn; LAYOUT_NB],
    /// Whether a layout's block is fast enough that a row's last few pairs
    /// are better redone as a whole block than finished one pair at a time.
    pub upsample_overlap: [bool; LAYOUT_NB],
    pub yuv444_row: [YuvRowFn; LAYOUT_NB],
    pub yuv420_row: [YuvRowFn; LAYOUT_NB],
    pub dispatch_alpha_first: RowFn,
    pub dispatch_alpha_last: RowFn,
    pub pack_rgba: RowFn,
    pub pack_bgra: RowFn,
    pub pack_rgb: RowFn,
    pub pack_bgr: RowFn,
    pub pack_rgb565: RowFn,
    pub pack_rgba4444: RowFn,
    pub pack_bgr565: RowFn,
    pub pack_bgra4444: RowFn,
    pub premultiply_row: fn(&mut [u8], bool),
    pub premultiply_row_4444: fn(&mut [u8]),
    pub premultiply_row_4444_swap: fn(&mut [u8]),
    pub multiply_row: fn(&mut [u8], &[u8], bool),
    pub premultiply_argb_row: fn(&mut [u8], bool),
    pub argb_to_y: RowFn,
    pub argb_to_yuv444: ArgbToYuv444Fn,
    pub argb_to_uv: ArgbToUvFn,
}

pub trait YuvOps: super::Platform {
    const BLOCK_OVERLAP: bool = false;
    fn argb_to_uv(
        u: &mut [u8],
        v: &mut [u8],
        argb: &[u8],
        stride: usize,
        n: usize,
        weight_alpha: bool,
    ) {
        argb_to_uv(u, v, argb, stride, n, weight_alpha);
    }
    fn multiply_plane(plane: &mut [u8], alpha: &[u8], inverse: bool) {
        multiply_row(plane, alpha, inverse);
    }
    #[inline(always)]
    fn pack_24<const BGR: bool>(dst: &mut [u8], src: &[u8]) {
        if BGR {
            pack_bgr(dst, src);
        } else {
            pack_rgb(dst, src);
        }
    }
    fn pack_565<const SWAP: bool>(dst: &mut [u8], src: &[u8]) {
        if SWAP {
            pack_bgr565(dst, src);
        } else {
            pack_rgb565(dst, src);
        }
    }
    fn pack_4444<const SWAP: bool>(dst: &mut [u8], src: &[u8]) {
        if SWAP {
            pack_bgra4444(dst, src);
        } else {
            pack_rgba4444(dst, src);
        }
    }
    fn premultiply_packed(row: &mut [u8], first: bool) {
        premultiply_row(row, first);
    }
    fn premultiply_4444<const SWAP: bool>(row: &mut [u8]) {
        premultiply_row_4444(row, SWAP);
    }
    fn premultiply_argb(row: &mut [u8], inverse: bool) {
        premultiply_argb_row(row, inverse);
    }
    fn horizontal<const N: usize>(
        dst: &mut [i16],
        src: &[u8],
        _: &[i16; N],
        scalar: ChromaHorizontalFn,
    ) {
        scalar(dst, src)
    }
    fn convolution<const N: usize, const L: usize>(
        dst: &mut [u8],
        y: &[u8],
        u: &[&[i16]; N],
        v: &[&[i16]; N],
        odd: bool,
        _: &[i16; N],
        scalar: ChromaRowFn<N>,
    ) {
        scalar(dst, y, u, v, odd)
    }

    fn fast<const L: usize>(
        dst: &mut [u8],
        y: &[u8],
        u: &[&[i16]; 4],
        v: &[&[i16]; 4],
        odd: bool,
    ) {
        Self::convolution::<4, L>(
            dst,
            y,
            u,
            v,
            odd,
            &FAST_CHROMA,
            fast_chroma_row::<L>,
        );
    }
    fn lanczos<const L: usize>(
        dst: &mut [u8],
        y: &[u8],
        u: &[&[i16]; 10],
        v: &[&[i16]; 10],
        odd: bool,
    ) {
        Self::convolution::<10, L>(dst, y, u, v, odd, &LANCZOS5, chroma_row::<L>);
    }
    fn point<const L: usize, const SUB: usize>(
        dst: &mut [u8],
        y: &[u8],
        u: &[u8],
        v: &[u8],
    ) {
        if SUB == 2 {
            yuv420_row::<L>(dst, y, u, v)
        } else {
            yuv444_row::<L>(dst, y, u, v)
        }
    }
    fn upsample<const L: usize>(
        src: &UpsampleSrc<'_>,
        dst: &mut UpsampleDst<'_>,
        blocks: usize,
    );
}
impl YuvOps for super::Scalar {
    fn upsample<const L: usize>(
        src: &UpsampleSrc<'_>,
        dst: &mut UpsampleDst<'_>,
        blocks: usize,
    ) {
        upsample_block::<L>(src, dst, blocks);
    }
}
#[cfg(feature = "asm")]
impl<S: crate::simd::Backend> YuvOps for S {
    const BLOCK_OVERLAP: bool = true;
    fn argb_to_uv(
        u: &mut [u8],
        v: &mut [u8],
        argb: &[u8],
        stride: usize,
        n: usize,
        weight_alpha: bool,
    ) {
        crate::simd::yuv::argb_to_uv::<S>(u, v, argb, stride, n, weight_alpha);
    }
    fn multiply_plane(plane: &mut [u8], alpha: &[u8], inverse: bool) {
        if inverse {
            <S as super::Platform>::run(
                #[inline(always)]
                || multiply_row(plane, alpha, true),
            );
        } else {
            crate::simd::yuv::multiply_plane::<S>(plane, alpha);
        }
    }
    fn pack_24<const BGR: bool>(dst: &mut [u8], src: &[u8]) {
        crate::simd::yuv::pack_24::<S, BGR>(dst, src);
    }
    fn pack_565<const SWAP: bool>(dst: &mut [u8], src: &[u8]) {
        crate::simd::yuv::pack_565::<S, SWAP>(dst, src);
    }
    fn pack_4444<const SWAP: bool>(dst: &mut [u8], src: &[u8]) {
        crate::simd::yuv::pack_4444::<S, SWAP>(dst, src);
    }
    fn premultiply_packed(row: &mut [u8], first: bool) {
        if first {
            crate::simd::yuv::premultiply_packed::<S, true>(row);
        } else {
            crate::simd::yuv::premultiply_packed::<S, false>(row);
        }
    }
    fn premultiply_4444<const SWAP: bool>(row: &mut [u8]) {
        crate::simd::yuv::premultiply_4444::<S, SWAP>(row);
    }
    fn premultiply_argb(row: &mut [u8], inverse: bool) {
        crate::simd::yuv::premultiply_argb::<S>(row, inverse);
    }
    fn horizontal<const N: usize>(
        dst: &mut [i16],
        src: &[u8],
        c: &[i16; N],
        scalar: ChromaHorizontalFn,
    ) {
        crate::simd::yuv::horizontal::<S, N>(dst, src, c, scalar)
    }
    fn convolution<const N: usize, const L: usize>(
        dst: &mut [u8],
        y: &[u8],
        u: &[&[i16]; N],
        v: &[&[i16]; N],
        odd: bool,
        c: &[i16; N],
        scalar: ChromaRowFn<N>,
    ) {
        crate::simd::yuv::convolution::<S, N, L>(dst, y, u, v, odd, c, scalar)
    }
    fn point<const L: usize, const SUB: usize>(
        dst: &mut [u8],
        y: &[u8],
        u: &[u8],
        v: &[u8],
    ) {
        crate::simd::yuv::point::<S, L, SUB>(dst, y, u, v)
    }
    fn upsample<const L: usize>(
        src: &UpsampleSrc<'_>,
        dst: &mut UpsampleDst<'_>,
        blocks: usize,
    ) {
        crate::simd::yuv::upsample::<S, L>(src, dst, blocks);
    }
}

macro_rules! kernel {
    ($function:path, $($arg:ident),+) => {
        |$($arg),+| B::run(#[inline(always)] || $function($($arg),+))
    };
}

impl YuvDsp {
    pub const fn scalar() -> Self {
        Self::table::<super::Scalar>()
    }

    const fn table<B: YuvOps>() -> Self {
        YuvDsp {
            fast_chroma_horizontal: |dst, src| {
                B::horizontal(dst, src, &FAST_CHROMA, fast_chroma_horizontal)
            },
            fast_chroma_row: [
                B::fast::<LAYOUT_ARGB>,
                B::fast::<LAYOUT_RGBA>,
                B::fast::<LAYOUT_BGRA>,
                B::fast::<LAYOUT_RGB>,
                B::fast::<LAYOUT_BGR>,
            ],
            chroma_horizontal: |dst, src| {
                B::horizontal(dst, src, &LANCZOS5, chroma_horizontal)
            },
            chroma_row: [
                B::lanczos::<LAYOUT_ARGB>,
                B::lanczos::<LAYOUT_RGBA>,
                B::lanczos::<LAYOUT_BGRA>,
                B::lanczos::<LAYOUT_RGB>,
                B::lanczos::<LAYOUT_BGR>,
            ],
            upsample_block: [
                B::upsample::<LAYOUT_ARGB>,
                B::upsample::<LAYOUT_RGBA>,
                B::upsample::<LAYOUT_BGRA>,
                B::upsample::<LAYOUT_RGB>,
                B::upsample::<LAYOUT_BGR>,
            ],
            upsample_overlap: [B::BLOCK_OVERLAP; LAYOUT_NB],
            yuv444_row: [
                B::point::<LAYOUT_ARGB, 1>,
                B::point::<LAYOUT_RGBA, 1>,
                B::point::<LAYOUT_BGRA, 1>,
                B::point::<LAYOUT_RGB, 1>,
                B::point::<LAYOUT_BGR, 1>,
            ],
            yuv420_row: [
                B::point::<LAYOUT_ARGB, 2>,
                B::point::<LAYOUT_RGBA, 2>,
                B::point::<LAYOUT_BGRA, 2>,
                B::point::<LAYOUT_RGB, 2>,
                B::point::<LAYOUT_BGR, 2>,
            ],
            dispatch_alpha_first: kernel!(dispatch_alpha_first, dst, src),
            dispatch_alpha_last: kernel!(dispatch_alpha_last, dst, src),
            pack_rgba: kernel!(pack_rgba, dst, src),
            pack_bgra: kernel!(pack_bgra, dst, src),
            pack_rgb: B::pack_24::<false>,
            pack_bgr: B::pack_24::<true>,
            pack_rgb565: B::pack_565::<false>,
            pack_rgba4444: B::pack_4444::<false>,
            pack_bgr565: B::pack_565::<true>,
            pack_bgra4444: B::pack_4444::<true>,
            premultiply_row: B::premultiply_packed,
            premultiply_row_4444: B::premultiply_4444::<false>,
            premultiply_row_4444_swap: B::premultiply_4444::<true>,
            multiply_row: B::multiply_plane,
            premultiply_argb_row: B::premultiply_argb,
            argb_to_y: kernel!(argb_to_y, y, argb),
            argb_to_yuv444: kernel!(argb_to_yuv444, y, u, v, argb),
            argb_to_uv: B::argb_to_uv,
        }
    }

    pub fn new() -> Self {
        #[cfg(feature = "asm")]
        if let Some(table) =
            crate::with_simd_backend!(crate::cpu::flags(), |S| Self::table::<S>())
        {
            return table;
        }
        Self::scalar()
    }

    pub fn packer(&self, format: Format) -> Option<RowFn> {
        Some(match format {
            Format::Rgba | Format::RgbaPre => self.pack_rgba,
            Format::Bgra | Format::BgraPre => self.pack_bgra,
            Format::Rgb => self.pack_rgb,
            Format::Bgr => self.pack_bgr,
            Format::Rgb565 => self.pack_rgb565,
            Format::Rgba4444 | Format::Rgba4444Pre => self.pack_rgba4444,
            Format::Bgr565 => self.pack_bgr565,
            Format::Bgra4444 | Format::Bgra4444Pre => self.pack_bgra4444,
            _ => return None,
        })
    }

    pub fn premultiplier_4444(&self, format: Format) -> fn(&mut [u8]) {
        if format == Format::Bgra4444Pre {
            self.premultiply_row_4444_swap
        } else {
            self.premultiply_row_4444
        }
    }

    pub fn alpha_dispatcher(&self, layout: usize) -> Option<RowFn> {
        match layout {
            LAYOUT_ARGB => Some(self.dispatch_alpha_first),
            LAYOUT_RGBA | LAYOUT_BGRA => Some(self.dispatch_alpha_last),
            _ => None,
        }
    }
}

impl Default for YuvDsp {
    fn default() -> Self {
        Self::new()
    }
}

/// Runs `blocks` blocks from chroma pair `first`, which writes pixels
/// `2 * first - 1` onwards.
fn upsample_blocks<const L: usize>(
    dsp: &YuvDsp,
    src: &UpsampleSrc<'_>,
    dst: &mut UpsampleDst<'_>,
    first: usize,
    blocks: usize,
) {
    let (c, p) = (first - 1, 2 * first - 1);
    let bpp = bpp(L);
    let shifted = UpsampleSrc {
        top_y: &src.top_y[p..],
        bottom_y: src.bottom_y.map(|b| &b[p..]),
        top_u: &src.top_u[c..],
        top_v: &src.top_v[c..],
        cur_u: &src.cur_u[c..],
        cur_v: &src.cur_v[c..],
    };
    let mut shifted_dst = UpsampleDst {
        top: &mut dst.top[bpp * p..],
        bottom: dst.bottom.as_deref_mut().map(|b| &mut b[bpp * p..]),
    };

    (dsp.upsample_block[L])(&shifted, &mut shifted_dst, blocks);
}

pub fn upsample_row<const L: usize>(
    dsp: &YuvDsp,
    src: &UpsampleSrc<'_>,
    dst: &mut UpsampleDst<'_>,
    len: usize,
) {
    if len == 0 {
        return;
    }
    let bpp = bpp(L);
    let last_pair = (len - 1) >> 1;
    let blocks = if len >= UPSAMPLE_BLOCK + 2 {
        (len - 2) / UPSAMPLE_BLOCK
    } else {
        0
    };
    let mut done = blocks * (UPSAMPLE_BLOCK / 2);

    upsample_edge::<L>(
        src.top_y[0],
        src.bottom_y.map(|b| b[0]),
        src.top_u[0],
        src.top_v[0],
        src.cur_u[0],
        src.cur_v[0],
        &mut dst.top[..bpp],
        dst.bottom.as_deref_mut().map(|b| &mut b[..bpp]),
    );

    if blocks != 0 {
        upsample_blocks::<L>(dsp, src, dst, 1, blocks);

        /* A block that ends on the last pair recomputes up to fifteen pairs
         * the ones before it already wrote, and writes the same values. */
        if done < last_pair && dsp.upsample_overlap[L] {
            upsample_blocks::<L>(dsp, src, dst, last_pair + 1 - UPSAMPLE_BLOCK / 2, 1);
            done = last_pair;
        }
    }

    upsample_pairs::<L>(
        src.top_y,
        src.bottom_y,
        src.top_u,
        src.top_v,
        src.cur_u,
        src.cur_v,
        dst.top,
        dst.bottom.as_deref_mut(),
        done + 1,
        last_pair,
        2 * done + 1,
    );

    if len.is_multiple_of(2) {
        let tail = bpp * (len - 1);

        upsample_edge::<L>(
            src.top_y[len - 1],
            src.bottom_y.map(|b| b[len - 1]),
            src.top_u[last_pair],
            src.top_v[last_pair],
            src.cur_u[last_pair],
            src.cur_v[last_pair],
            &mut dst.top[tail..tail + bpp],
            dst.bottom.as_deref_mut().map(|b| &mut b[tail..tail + bpp]),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_rows_stop_at_the_shortest_chroma_plane() {
        crate::cpu::init();
        let dsp = YuvDsp::new();
        let samples = [128; 40];
        for (row, sub) in [
            (dsp.yuv444_row[LAYOUT_RGBA], 1),
            (dsp.yuv420_row[LAYOUT_RGBA], 2),
        ] {
            for short in [0, 7, 8, 15, 16, 17] {
                for (u, v) in [
                    (&samples[..short], &samples[..]),
                    (&samples[..], &samples[..short]),
                ] {
                    let mut out = [0x55; 160];
                    let mut expect = out;
                    let count = short * sub;
                    yuv444_row::<LAYOUT_RGBA>(
                        &mut expect[..4 * count],
                        &samples,
                        &samples,
                        &samples,
                    );
                    row(&mut out, &samples, u, v);
                    assert_eq!(out, expect);
                }
            }
        }
    }

    #[test]
    fn lanczos_phases_match_the_normalized_sinc_kernel() {
        use std::f64::consts::PI;

        let weights: [f64; 10] = std::array::from_fn(|t| {
            let x = t as f64 - 4.25;

            (PI * x).sin() * (PI * x / 5.0).sin() / (PI * PI * x * x / 5.0)
        });
        let sum: f64 = weights.iter().sum();

        assert_eq!(LANCZOS5.iter().map(|&c| i32::from(c)).sum::<i32>(), 16384);
        for (fixed, float) in LANCZOS5.into_iter().zip(weights) {
            assert!((f64::from(fixed) / 16384.0 - float / sum).abs() < 1.0 / 16384.0);
        }
    }

    #[test]
    fn lanczos_keeps_fractional_chroma_until_rgb_and_preserves_grey() {
        let y = vec![128u8; 8];
        let neutral = vec![128 * 64; 8];
        let fractional = vec![128 * 64 + 16; 8];
        let u = [neutral.as_slice(); 10];
        let v = [fractional.as_slice(); 10];
        let mut plain = vec![0u8; 32];
        let mut sharp = plain.clone();

        chroma_row::<LAYOUT_ARGB>(&mut plain, &y, &u, &u, false);
        chroma_row::<LAYOUT_ARGB>(&mut sharp, &y, &u, &v, false);
        assert_ne!(plain, sharp, "a quarter-byte of chroma must survive");
        for px in plain.as_chunks::<4>().0 {
            assert_eq!(px[0], 255);
            assert_eq!(px[1], px[2]);
            assert_eq!(px[2], px[3]);
        }
    }

    #[test]
    fn lanczos_preserves_constants_and_simd_matches_signed_scalar_tails() {
        let dsp = YuvDsp::new();

        for n in [0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 64, 129] {
            for mode in 0..4 {
                let src: Vec<u8> = (0..n + 10)
                    .map(|x| match mode {
                        0 => 255,
                        1 => 0,
                        2 => ((x & 1) * 255) as u8,
                        _ => (x as u8).wrapping_mul(73),
                    })
                    .collect();
                let mut want = vec![0i16; 2 * n];
                let mut got = want.clone();

                chroma_horizontal(&mut want, &src);
                (dsp.chroma_horizontal)(&mut got, &src);
                assert_eq!(want, got, "horizontal {n} mode {mode}");
                if mode <= 1 {
                    assert!(got.iter().all(|&v| v == i16::from(src[0]) * 64));
                }
                let data: [Vec<i16>; 10] = std::array::from_fn(|t| {
                    got.iter()
                        .map(|&v| v.wrapping_add(t as i16 * 997 - 4000))
                        .collect()
                });
                let rows = data.each_ref().map(Vec::as_slice);
                let mut want = vec![0u8; 8 * n];
                let mut got = want.clone();

                for odd in [false, true] {
                    let y = vec![127; 2 * n];

                    chroma_row::<LAYOUT_ARGB>(&mut want, &y, &rows, &rows, odd);
                    (dsp.chroma_row[LAYOUT_ARGB])(&mut got, &y, &rows, &rows, odd);
                    assert_eq!(want, got, "vertical {n} mode {mode} phase {odd}");
                }
            }
        }
    }

    #[test]
    fn fast_filter_coefficients_are_normalized() {
        assert_eq!(FAST_CHROMA.map(i32::from).iter().sum::<i32>(), 64);
        assert_eq!(FAST_CHROMA[3], 0);
    }

    #[test]
    fn fast_filter_preserves_constants_and_simd_matches_signed_scalar_tails() {
        let dsp = YuvDsp::new();

        for n in [0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 64, 129] {
            for mode in 0..4 {
                let src: Vec<u8> = (0..n + 4)
                    .map(|x| match mode {
                        0 => 255,
                        1 => 0,
                        2 => ((x & 1) * 255) as u8,
                        _ => (x as u8).wrapping_mul(73),
                    })
                    .collect();
                let mut want = vec![0i16; 2 * n];
                let mut got = want.clone();

                fast_chroma_horizontal(&mut want, &src);
                (dsp.fast_chroma_horizontal)(&mut got, &src);
                assert_eq!(want, got, "horizontal {n} mode {mode}");
                if mode <= 1 {
                    assert!(got.iter().all(|&v| v == (i16::from(src[0]) - 128) * 64));
                }
                let data: [Vec<i16>; 4] = std::array::from_fn(|t| {
                    got.iter()
                        .map(|&v| v.wrapping_add(t as i16 * 997 - 4000))
                        .collect()
                });
                let rows = data.each_ref().map(Vec::as_slice);
                let mut want = vec![0u8; 8 * n];
                let mut got = want.clone();

                for odd in [false, true] {
                    let y = vec![127; 2 * n];

                    fast_chroma_row::<LAYOUT_ARGB>(&mut want, &y, &rows, &rows, odd);
                    (dsp.fast_chroma_row[LAYOUT_ARGB])(&mut got, &y, &rows, &rows, odd);
                    assert_eq!(want, got, "vertical {n} mode {mode} phase {odd}");
                }
            }
        }
    }

    #[test]
    fn a_grey_pixel_stays_grey_in_every_layout() {
        let mut out = [0u8; 4];

        yuv_to_out::<LAYOUT_ARGB>(128, 128, 128, &mut out);
        assert_eq!(out[0], 0xff);
        assert!(out[1].abs_diff(out[2]) <= 1 && out[2].abs_diff(out[3]) <= 1);

        let argb = out;
        let mut rgba = [0u8; 4];

        yuv_to_out::<LAYOUT_RGBA>(128, 128, 128, &mut rgba);
        assert_eq!(rgba, [argb[1], argb[2], argb[3], 0xff]);

        let mut bgra = [0u8; 4];

        yuv_to_out::<LAYOUT_BGRA>(128, 128, 128, &mut bgra);
        assert_eq!(bgra, [argb[3], argb[2], argb[1], 0xff]);
    }

    #[test]
    fn the_three_byte_layouts_leave_the_fourth_byte_alone() {
        let mut rgb = [0xa5u8; 4];
        let mut bgr = [0xa5u8; 4];

        yuv_to_out::<LAYOUT_RGB>(200, 40, 90, &mut rgb);
        yuv_to_out::<LAYOUT_BGR>(200, 40, 90, &mut bgr);
        assert_eq!(rgb[3], 0xa5);
        assert_eq!(bgr[3], 0xa5);
        assert_eq!([rgb[0], rgb[1], rgb[2]], [bgr[2], bgr[1], bgr[0]]);
    }

    #[test]
    fn a_flat_chroma_plane_upsamples_flat() {
        let y = [90u8; 8];
        let u = [70u8; 4];
        let v = [190u8; 4];
        let mut dst = [0u8; 32];

        upsample_edge::<LAYOUT_ARGB>(
            y[0], None, u[0], v[0], u[0], v[0], &mut dst, None,
        );
        upsample_pairs::<LAYOUT_ARGB>(
            &y, None, &u, &v, &u, &v, &mut dst, None, 1, 3, 1,
        );

        let first = &dst[0..4];

        for px in dst[..28].as_chunks::<4>().0 {
            assert_eq!(px, first);
        }
    }

    fn upsampled<const L: usize>(
        dsp: &YuvDsp,
        planes: &[Vec<u8>; 6],
        len: usize,
    ) -> Vec<u8> {
        let [top_y, bottom_y, top_u, top_v, cur_u, cur_v] = planes;
        let mut top = vec![0u8; bpp(L) * len];
        let mut bottom = vec![0u8; bpp(L) * len];
        let src = UpsampleSrc {
            top_y: &top_y[..len],
            bottom_y: Some(&bottom_y[..len]),
            top_u: &top_u[..len.div_ceil(2)],
            top_v: &top_v[..len.div_ceil(2)],
            cur_u: &cur_u[..len.div_ceil(2)],
            cur_v: &cur_v[..len.div_ceil(2)],
        };

        upsample_row::<L>(
            dsp,
            &src,
            &mut UpsampleDst {
                top: &mut top,
                bottom: Some(&mut bottom),
            },
            len,
        );
        top.extend(bottom);
        top
    }

    #[test]
    fn a_row_ending_mid_block_upsamples_as_the_scalar_row_does() {
        let mut seed = 0x1234_5678u32;
        let planes = [(); 6].map(|_| {
            (0..160)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect::<Vec<u8>>()
        });
        crate::cpu::init();
        let (dsp, scalar) = (YuvDsp::new(), YuvDsp::scalar());

        for len in 1..160 {
            assert_eq!(
                upsampled::<LAYOUT_RGBA>(&dsp, &planes, len),
                upsampled::<LAYOUT_RGBA>(&scalar, &planes, len),
                "{len}"
            );
            assert_eq!(
                upsampled::<LAYOUT_BGR>(&dsp, &planes, len),
                upsampled::<LAYOUT_BGR>(&scalar, &planes, len),
                "{len}"
            );
        }
    }

    #[test]
    fn premultiplying_by_opaque_alpha_changes_nothing() {
        let mut row = [0xff, 10, 20, 30, 0xff, 200, 210, 220];
        let before = row;

        premultiply_row(&mut row, true);
        assert_eq!(row, before);
    }

    #[test]
    fn packing_round_trips_through_rgba() {
        let src = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut rgba = [0u8; 8];
        let mut back = [0u8; 8];

        pack_rgba(&mut rgba, &src);
        pack_bgra(&mut back, &src);
        assert_eq!(rgba, [2, 3, 4, 1, 6, 7, 8, 5]);
        assert_eq!(back, [4, 3, 2, 1, 8, 7, 6, 5]);
    }

    #[test]
    fn grey_survives_the_round_trip_to_chroma() {
        let argb = [0xffu8, 128, 128, 128, 0xff, 128, 128, 128];
        let mut u = [0u8; 1];
        let mut v = [0u8; 1];

        argb_to_uv(&mut u, &mut v, &argb, 0, 2, false);
        assert!(u[0].abs_diff(128) <= 1);
        assert!(v[0].abs_diff(128) <= 1);
    }
}
