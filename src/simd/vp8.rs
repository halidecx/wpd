//! VP8 transforms and deblocking for the selected SIMD backend.
use crate::dsp::vp8::FilterOps;
use crate::simd::Backend;
use fearless_simd::{i16x8, prelude::*, u16x8, u8x16};

#[cfg(target_arch = "aarch64")]
mod aarch64;

#[inline(always)]
fn simple_edge<S: Simd, const V: bool>(s: S, buf: &mut [u8], stride: usize, edge: i32) {
    // Outside the byte threshold range, preserve the full-width comparison.
    if !(0..255).contains(&edge) || stride < if V { 16 } else { 4 } {
        return crate::dsp::vp8::loop_filter_simple::<V>(buf, stride, edge);
    }
    let [p1, p0, q0, q1] = if V {
        [0, 1, 2, 3].map(|k| u8x16::from_slice(s, &buf[k * stride..][..16]))
    } else {
        let mut pixels = [0; 64];
        for (k, d) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            d.copy_from_slice(&buf[k * stride..][..4]);
        }
        u8x16::load_four_interleaved(s, &pixels)
    };
    let Some((p, q)) = simple_pixels(s, [p1, p0, q0, q1], u8x16::splat(s, edge as u8))
    else {
        return;
    };
    if V {
        p.store_slice(&mut buf[stride..][..16]);
        q.store_slice(&mut buf[2 * stride..][..16]);
    } else {
        let (lo, hi) = p.interleave(q);
        for (half, v) in [lo, hi].into_iter().enumerate() {
            for (k, px) in v.to_array().as_chunks::<2>().0.iter().enumerate() {
                buf[(half * 8 + k) * stride + 1..][..2].copy_from_slice(px);
            }
        }
    }
}

#[inline(always)]
fn simple_pixels<S: Simd>(
    s: S,
    [p1, p0, q0, q1]: [u8x16<S>; 4],
    edge: u8x16<S>,
) -> Option<(u8x16<S>, u8x16<S>)> {
    use fearless_simd::i8x16;
    let d = p0.max(q0) - p0.min(q0);
    let side = p1.max(q1) - p1.min(q1);
    let enabled = d.saturating_add(d).saturating_add(side >> 1).simd_le(edge);
    let signed = |v: u8x16<S>| (v ^ 128).bitcast::<i8x16<S>>();
    let diff = signed(q0).saturating_sub(signed(p0));
    let delta = signed(p1)
        .saturating_sub(signed(q1))
        .saturating_add(diff)
        .saturating_add(diff)
        .saturating_add(diff);
    let delta = enabled
        .select(delta.bitcast::<u8x16<S>>(), u8x16::splat(s, 0))
        .bitcast::<i8x16<S>>();
    if delta.simd_eq(0).all_true() {
        return None;
    }
    let p = signed(p0)
        .saturating_add(delta.saturating_add(3) >> 3)
        .bitcast::<u8x16<S>>()
        ^ 128;
    let q = signed(q0)
        .saturating_sub(delta.saturating_add(4) >> 3)
        .bitcast::<u8x16<S>>()
        ^ 128;
    Some((p, q))
}

#[inline(always)]
fn simple_tile<S: Backend, const V: bool>(
    s: S,
    buf: &mut [u8],
    stride: usize,
    e: i32,
    be: i32,
) {
    if V || stride < 16 || !(0..255).contains(&e) || !(0..255).contains(&be) {
        let step = if V { 4 * stride } else { 4 };
        for (n, t) in [e, be, be, be].into_iter().enumerate() {
            simple_edge::<S, V>(s, &mut buf[n * step..], stride, t);
        }
        return;
    }
    let limits = u8x16::load_array(
        s,
        core::array::from_fn(|k| if k % 4 == 0 { e as u8 } else { be as u8 }),
    );
    for y in (0..16).step_by(4) {
        let mut block = [0; 64];
        for (j, row) in block.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            row.copy_from_slice(&buf[(y + j) * stride..][..16]);
        }
        let pixels = if S::BYTE_SHUFFLE {
            u8x16::load_four_interleaved(s, &block)
        } else {
            let rows = block.as_chunks::<16>().0;
            let words: [_; 4] = core::array::from_fn(|j| {
                u8x16::load_array_ref(s, &rows[j]).bitcast::<fearless_simd::u32x4<S>>()
            });
            core::array::from_fn(|c| {
                let [r0, r1, r2, r3] = words.map(|v| {
                    ((v >> (8 * c) as u32) & 255).bitcast::<fearless_simd::i32x4<S>>()
                });
                r0.saturating_narrow(r1)
                    .bitcast::<u16x8<S>>()
                    .relaxed_narrow(r2.saturating_narrow(r3).bitcast())
            })
        };
        if let Some((p, q)) = simple_pixels(s, pixels, limits) {
            crate::simd::store_four([pixels[0], p, q, pixels[3]], &mut block);
            for (j, row) in block.as_chunks::<16>().0.iter().enumerate() {
                buf[(y + j) * stride..][..16].copy_from_slice(row);
            }
        }
    }
}

// Transpose the tile once per axis. For chroma each word holds one U and one V
// sample, keeping both planes in the same sixteen byte lanes.
#[inline(always)]
fn transpose_tile<S: Simd, const UV: bool>(mut rows: [u8x16<S>; 16]) -> [u8x16<S>; 16] {
    let n = if UV { 8 } else { 16 };
    for _ in 0..if UV { 3 } else { 4 } {
        let mut next = rows;
        for j in 0..n / 2 {
            let (a, b) = if UV {
                let (a, b) = rows[j]
                    .bitcast::<i16x8<S>>()
                    .interleave(rows[j + n / 2].bitcast::<i16x8<S>>());
                (a.bitcast(), b.bitcast())
            } else {
                rows[j].interleave(rows[j + n / 2])
            };
            next[2 * j] = a;
            next[2 * j + 1] = b;
        }
        rows = next;
    }
    rows
}

#[inline(always)]
fn tile_load<S: Simd, const UV: bool, const W: usize>(
    s: S,
    a: &[u8],
    b: &[u8],
) -> u8x16<S> {
    let mut lo = [0; 16];
    lo[..W].copy_from_slice(&a[..W]);
    let l = u8x16::load_array(s, lo);
    if !UV {
        return l;
    }
    let mut hi = [0; 16];
    hi[..W].copy_from_slice(&b[..W]);
    l.interleave(u8x16::load_array(s, hi)).0
}

#[inline(always)]
fn tile_store<S: Simd, const UV: bool, const W: usize>(
    a: &mut [u8],
    b: &mut [u8],
    v: u8x16<S>,
) {
    if UV {
        let (l, h) = v.deinterleave(v);
        a[..W].copy_from_slice(&l.to_array()[..W]);
        b[..W].copy_from_slice(&h.to_array()[..W]);
    } else {
        a[..W].copy_from_slice(&v.to_array()[..W]);
    }
}

#[inline(always)]
fn filtered_byte<S: Simd>(v: u8x16<S>, d: fearless_simd::i8x16<S>) -> u8x16<S> {
    ((v ^ 128)
        .bitcast::<fearless_simd::i8x16<S>>()
        .saturating_add(d))
    .bitcast::<u8x16<S>>()
        ^ 128
}

#[inline(always)]
fn weighted<S: Simd>(x: fearless_simd::i8x16<S>, k: i16) -> fearless_simd::i8x16<S> {
    let (lo, hi) = x.widen();
    (((lo * k) + 63) >> 7).narrow(((hi * k) + 63) >> 7)
}

#[inline(always)]
fn normal_bytes<S: Simd, const INNER: bool>(
    rows: &mut [u8x16<S>; 8],
    e: u8,
    i: u8,
    h: u8,
) -> bool {
    use fearless_simd::i8x16;
    let [p3, p2, p1, p0, q0, q1, q2, q3] = *rows;
    let s = p0.simd;
    let abs = |a: u8x16<S>, b: u8x16<S>| a.max(b) - a.min(b);
    let delta = abs(p0, q0);
    let spacing = delta.saturating_add(delta).saturating_add(abs(p1, q1) >> 1);
    let variance = abs(p1, p0).max(abs(q1, q0));
    let largest = variance
        .max(abs(p3, p2))
        .max(abs(p2, p1))
        .max(abs(q2, q1))
        .max(abs(q3, q2));
    let ok = spacing.simd_le(e) & largest.simd_le(i);
    if !ok.any_true() {
        return false;
    }
    let high = variance.simd_gt(h);
    let sign = |x: u8x16<S>| (x ^ 128).bitcast::<i8x16<S>>();
    let zero = u8x16::splat(s, 0);
    let mut side = sign(p1).saturating_sub(sign(q1));
    if INNER {
        side = high.select(side.bitcast::<u8x16<S>>(), zero).bitcast();
    }
    let diff = sign(q0).saturating_sub(sign(p0));
    let a = side
        .saturating_add(diff)
        .saturating_add(diff)
        .saturating_add(diff);
    let a = ok
        .select(a.bitcast::<u8x16<S>>(), zero)
        .bitcast::<i8x16<S>>();
    let f1 = a.saturating_add(4) >> 3;
    let f2 = a.saturating_add(3) >> 3;
    let exclude_high =
        |d: i8x16<S>| high.select(zero, d.bitcast()).bitcast::<i8x16<S>>();
    let (dp, dq, ds) = if INNER {
        (f2, f1, exclude_high((f1 + 1) >> 1))
    } else {
        let wide = weighted(a, 27).bitcast::<u8x16<S>>();
        let far = exclude_high(weighted(a, 9));
        rows[1] = filtered_byte(p2, far);
        rows[6] = filtered_byte(q2, -far);
        (
            high.select(f2.bitcast(), wide).bitcast(),
            high.select(f1.bitcast(), wide).bitcast(),
            exclude_high(weighted(a, 18)),
        )
    };
    rows[2] = filtered_byte(p1, ds);
    rows[3] = filtered_byte(p0, dp);
    rows[4] = filtered_byte(q0, -dq);
    rows[5] = filtered_byte(q1, -ds);
    true
}

#[inline(always)]
fn byte_edge<S: Simd, const INNER: bool, const BYTE_LIMITS: bool>(
    input: &mut [u8x16<S>],
    e: i32,
    i: i32,
    h: i32,
) -> bool {
    let bytes: &mut [u8x16<S>; 8] = input.first_chunk_mut().expect("eight edge rows");
    let [_, _, p1, p0, q0, q1, _, _] = *bytes;
    if ((p0 ^ q0) | (p1 ^ q1)).simd_eq(0).all_true() {
        return false;
    }
    if BYTE_LIMITS
        || ((0..255).contains(&e) && (0..=255).contains(&i) && (0..=255).contains(&h))
    {
        return normal_bytes::<S, INNER>(bytes, e as u8, i as u8, h as u8);
    }
    unrestricted_edge::<S, INNER>(bytes, e, i, h)
}

#[cold]
#[inline(never)]
fn unrestricted_edge<S: Simd, const INNER: bool>(
    bytes: &mut [u8x16<S>; 8],
    e: i32,
    i: i32,
    h: i32,
) -> bool {
    let s = bytes[0].simd;
    let mut rows = bytes.map(|row| row.to_array());
    crate::dsp::vp8::loop_filter::<16, true, INNER>(
        rows.as_flattened_mut(),
        16,
        e,
        i,
        h,
    );
    *bytes = rows.map(|row| u8x16::load_array(s, row));
    true
}

// Paired eight-byte rows transpose as words. The two bytes of a word belong
// to different scanlines and remain independent throughout the filter.
#[inline(always)]
fn normal_edge<S: Simd, const N: usize, const V: bool, const INNER: bool>(
    s: S,
    buf: &mut [u8],
    stride: usize,
    e: i32,
    i: i32,
    h: i32,
) {
    if stride < if V { N } else { 8 } {
        return crate::dsp::vp8::loop_filter::<N, V, INNER>(buf, stride, e, i, h);
    }
    let zero = u8x16::splat(s, 0);
    let mut rows = [zero; 16];
    if V {
        for (k, r) in rows[..8].iter_mut().enumerate() {
            *r = tile_load::<S, false, N>(s, &buf[k * stride..], &[]);
        }
    } else {
        for (k, r) in rows[..8].iter_mut().enumerate() {
            let hi = if N == 16 {
                &buf[(k + 8) * stride..]
            } else {
                &[0; 8][..]
            };
            *r = tile_load::<S, true, 8>(s, &buf[k * stride..], hi);
        }
        rows = transpose_tile::<S, true>(rows);
    }
    if !byte_edge::<S, INNER, false>(&mut rows, e, i, h) {
        return;
    }
    if V {
        let (first, last) = if INNER { (2, 6) } else { (1, 7) };
        for (k, r) in rows[first..last].iter().enumerate() {
            buf[(first + k) * stride..][..N].copy_from_slice(&r.to_array()[..N]);
        }
    } else {
        rows = transpose_tile::<S, true>(rows);
        for (k, &r) in rows[..8].iter().enumerate() {
            let (lo, hi) = r.deinterleave(r);
            buf[k * stride..][..8].copy_from_slice(&lo.to_array()[..8]);
            if N == 16 {
                buf[(k + 8) * stride..][..8].copy_from_slice(&hi.to_array()[..8]);
            }
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn tile<S: Simd, const UV: bool, const N: usize, const BYTE_LIMITS: bool>(
    s: S,
    a: &mut [u8],
    oa: usize,
    b: &mut [u8],
    ob: usize,
    stride: usize,
    limits: [i32; 4],
    edges: u32,
) {
    let [e, be, i, h] = limits;
    let zero = u8x16::splat(s, 0);
    let mut data = [zero; 20];
    let mut core = [zero; 16];
    for (y, r) in core[..N].iter_mut().enumerate() {
        let brow = if UV { &b[ob + y * stride..] } else { &[] };
        *r = tile_load::<S, UV, N>(s, &a[oa + y * stride..], brow);
    }
    let columns = transpose_tile::<S, UV>(core);
    data[4..4 + N].copy_from_slice(&columns[..N]);
    let mut changed = false;
    if edges & 1 != 0 {
        let mut left = [zero; 16];
        for (y, r) in left[..N].iter_mut().enumerate() {
            let brow = if UV { &b[ob + y * stride - 4..] } else { &[] };
            *r = tile_load::<S, UV, 4>(s, &a[oa + y * stride - 4..], brow);
        }
        let cols = transpose_tile::<S, UV>(left);
        data[..4].copy_from_slice(&cols[..4]);
        if byte_edge::<S, false, BYTE_LIMITS>(&mut data, e, i, h) {
            changed = true;
            left[..4].copy_from_slice(&data[..4]);
            let left = transpose_tile::<S, UV>(left);
            for (y, &r) in left[..N].iter().enumerate() {
                let brow = if UV {
                    &mut b[ob + y * stride - 4..]
                } else {
                    &mut [][..]
                };
                tile_store::<S, UV, 4>(&mut a[oa + y * stride - 4..], brow, r);
            }
        }
    }
    for k in (4..N).step_by(4) {
        changed |= byte_edge::<S, true, BYTE_LIMITS>(&mut data[k..], be, i, h);
    }
    if changed {
        core[..N].copy_from_slice(&data[4..4 + N]);
        core = transpose_tile::<S, UV>(core);
    }
    data[4..4 + N].copy_from_slice(&core[..N]);
    if edges & 2 != 0 {
        for (k, r) in data[..4].iter_mut().enumerate() {
            let back = (4 - k) * stride;
            let brow = if UV { &b[ob - back..] } else { &[] };
            *r = tile_load::<S, UV, N>(s, &a[oa - back..], brow);
        }
        if byte_edge::<S, false, BYTE_LIMITS>(&mut data, e, i, h) {
            changed = true;
            for (k, &row) in data[..4].iter().enumerate().skip(1) {
                let back = (4 - k) * stride;
                let brow = if UV { &mut b[ob - back..] } else { &mut [][..] };
                tile_store::<S, UV, N>(&mut a[oa - back..], brow, row);
            }
        }
    }
    for k in (4..N).step_by(4) {
        changed |= byte_edge::<S, true, BYTE_LIMITS>(&mut data[k..], be, i, h);
    }
    if !changed {
        return;
    }
    for (y, &r) in data[4..4 + N].iter().enumerate() {
        let brow = if UV {
            &mut b[ob + y * stride..]
        } else {
            &mut [][..]
        };
        tile_store::<S, UV, N>(&mut a[oa + y * stride..], brow, r);
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn filter_tile<S: Simd, const UV: bool, const N: usize>(
    s: S,
    a: &mut [u8],
    oa: usize,
    b: &mut [u8],
    ob: usize,
    stride: usize,
    limits: [i32; 4],
    edges: u32,
) {
    let [e, be, i, h] = limits;
    if (0..255).contains(&e)
        && (0..255).contains(&be)
        && (0..=255).contains(&i)
        && (0..=255).contains(&h)
    {
        tile::<S, UV, N, true>(s, a, oa, b, ob, stride, limits, edges);
    } else {
        tile::<S, UV, N, false>(s, a, oa, b, ob, stride, limits, edges);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn luma<S: Backend>(
    a: &mut [u8],
    o: usize,
    stride: usize,
    e: i32,
    be: i32,
    i: i32,
    h: i32,
    edges: u32,
) {
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            #[cfg(target_arch = "aarch64")]
            use aarch64::filter_tile;

            filter_tile::<S, false, 16>(
                s,
                a,
                o,
                &mut [],
                0,
                stride,
                [e, be, i, h],
                edges,
            )
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub fn chroma<S: Backend>(
    u: &mut [u8],
    ou: usize,
    v: &mut [u8],
    ov: usize,
    stride: usize,
    e: i32,
    be: i32,
    i: i32,
    h: i32,
    edges: u32,
) {
    let s = S::detected();
    s.vectorize(
        #[inline(always)]
        move || {
            #[cfg(target_arch = "aarch64")]
            use aarch64::filter_tile;

            filter_tile::<S, true, 8>(s, u, ou, v, ov, stride, [e, be, i, h], edges)
        },
    );
}

// Four columns share a transform in the low words of a 128-bit register.
#[inline(always)]
fn transpose<S: Simd>(r: [i16x8<S>; 4]) -> [i16x8<S>; 4] {
    use fearless_simd::{i32x4, i64x2};
    let a = r[0].interleave(r[1]).0.bitcast::<i32x4<S>>();
    let b = r[2].interleave(r[3]).0.bitcast::<i32x4<S>>();
    let (lo, hi) = a.interleave(b);
    let lo = lo.bitcast::<i64x2<S>>();
    let hi = hi.bitcast::<i64x2<S>>();
    // Only the low four words participate in the next pass.
    [
        lo.bitcast(),
        lo.interleave(lo).1.bitcast(),
        hi.bitcast(),
        hi.interleave(hi).1.bitcast(),
    ]
}

#[inline(always)]
fn transform_pass<S: Simd, const WHT: bool>(r: [i16x8<S>; 4]) -> [i16x8<S>; 4] {
    let [a, b, c, d] = r;
    if WHT {
        return [a + d + b + c, a - d + b - c, a + d - b - c, a - d - b + c];
    }
    let hi = |v: i16x8<S>, k: i16| {
        let (low, high) = v.widening_mul(k);
        (low >> 16).narrow(high >> 16)
    };
    // x86 used a wrapping double before the signed high multiply. This
    // matters when damaged bitstreams yield coefficients outside the VP8 range.
    let sine = |v: i16x8<S>| {
        if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
            hi(v + v, 17734)
        } else {
            let (lo, hi) = v.widening_mul(17734);
            (lo >> 15).narrow(hi >> 15)
        }
    };
    let t2 = sine(b) - (hi(d, 20091) + d);
    let t3 = hi(b, 20091) + b + sine(d);
    [a + c + t3, a - c + t2, a - c - t2, a + c - t3]
}

#[inline(always)]
fn transform<S: Simd, const WHT: bool, const ARMV6: bool>(
    s: S,
    input: &[i16; 16],
) -> [i16x8<S>; 4] {
    let first = i16x8::from_slice(s, &input[..8]).bitcast::<fearless_simd::i64x2<S>>();
    let last = i16x8::from_slice(s, &input[8..]).bitcast::<fearless_simd::i64x2<S>>();
    let rows = [
        first.bitcast(),
        first.interleave(first).1.bitcast(),
        last.bitcast(),
        last.interleave(last).1.bitcast(),
    ];
    let mut cols = transpose(transform_pass::<S, WHT>(rows));
    let round_first =
        WHT || ARMV6 || cfg!(any(target_arch = "x86", target_arch = "x86_64"));
    if round_first {
        cols[0] += if WHT { 3 } else { 4 };
    }
    transform_pass::<S, WHT>(cols).map(|x| {
        if round_first {
            x >> 3
        } else {
            (x >> 3) + ((x >> 2) & 1)
        }
    })
}
// The ARMv6 DSP rounded before the final butterfly; NEON rounded the
// wrapped result. Damaged VP8 streams can distinguish the two.
#[cfg(target_arch = "arm")]
pub fn arm_idct<const ARMV6: bool>(
    p: &mut [u8],
    o: usize,
    stride: usize,
    block: &mut [i16; 16],
) {
    let cols = transform::<fearless_simd::Fallback, false, ARMV6>(
        fearless_simd::Fallback::new(),
        block,
    );
    let rows = transpose(cols).map(|v| v.to_array());
    block.fill(0);
    for (i, row) in rows.iter().enumerate() {
        for (x, d) in p[o + i * stride..][..4].iter_mut().enumerate() {
            *d = (i16::from(*d) + row[x]).clamp(0, 255) as u8;
        }
    }
}

#[inline(always)]
fn dc_offset(value: i16) -> i16 {
    if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
        // The SSE2 transform rounded in signed 16-bit lanes before shifting.
        value.wrapping_add(4) >> 3
    } else {
        ((i32::from(value) + 4) >> 3) as i16
    }
}

impl<S: Backend> FilterOps for S {
    fn dc(dst: &mut [u8], stride: usize, block: &mut [i16; 16]) {
        let dc = dc_offset(core::mem::take(&mut block[0]));
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                for y in 0..4 {
                    for v in &mut dst[y * stride..][..4] {
                        *v = (i16::from(*v) + dc).clamp(0, 255) as u8;
                    }
                }
            },
        );
    }
    fn dc_four<const UV: bool>(
        dst: &mut [u8],
        stride: usize,
        block: &mut [[i16; 16]; 4],
    ) {
        if stride < if UV { 8 } else { 16 } {
            for (k, b) in block.iter_mut().enumerate() {
                let start = if UV {
                    4 * (k / 2) * stride + (k % 2) * 4
                } else {
                    4 * k
                };
                S::dc(&mut dst[start..], stride, b);
            }
            return;
        }
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                let mut d = [0; 8];
                for (i, b) in block.iter_mut().enumerate() {
                    d[i] = dc_offset(core::mem::take(&mut b[0]));
                }
                let d = i16x8::load_array(s, d);
                let repeat = |v: i16x8<S>| {
                    let v = v.max(0).min(255).bitcast::<u16x8<S>>();
                    let v = v.narrow(v);
                    let v = v.interleave(v).0;
                    v.interleave(v).0
                };
                let up = repeat(d);
                let down = repeat(-d);
                for y in 0..4 {
                    let start = y * stride;
                    if UV {
                        let bottom = start + 4 * stride;
                        let a = u64::from_ne_bytes(
                            *dst[start..].first_chunk().expect("eight chroma pixels"),
                        );
                        let b = u64::from_ne_bytes(
                            *dst[bottom..].first_chunk().expect("eight chroma pixels"),
                        );
                        let row = fearless_simd::u64x2::load_array(s, [a, b])
                            .bitcast::<u8x16<S>>();
                        let [a, b] = row
                            .saturating_add(up)
                            .saturating_sub(down)
                            .bitcast::<fearless_simd::u64x2<S>>()
                            .to_array();
                        dst[start..][..8].copy_from_slice(&a.to_ne_bytes());
                        dst[bottom..][..8].copy_from_slice(&b.to_ne_bytes());
                    } else {
                        let row = &mut dst[start..][..16];
                        u8x16::from_slice(s, row)
                            .saturating_add(up)
                            .saturating_sub(down)
                            .store_slice(row);
                    }
                }
            },
        );
    }
    fn transform(dst: &mut [u8], stride: usize, block: &mut [i16; 16]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                let [a, b, c, d] = transform::<S, false, false>(s, block);
                block.fill(0);
                let ab = a.interleave(b).0.bitcast::<fearless_simd::i32x4<S>>();
                let cd = c.interleave(d).0.bitcast::<fearless_simd::i32x4<S>>();
                let (top, bottom) = ab.interleave(cd);
                let prediction = fearless_simd::u32x4::load_array(
                    s,
                    core::array::from_fn(|y| {
                        u32::from_ne_bytes(
                            *dst[y * stride..]
                                .first_chunk()
                                .expect("four prediction pixels"),
                        )
                    }),
                )
                .bitcast::<u8x16<S>>();
                let (p, q) = prediction.widen();
                let add = |v: i16x8<S>, p: u16x8<S>| {
                    (v + p.bitcast::<i16x8<S>>())
                        .max(0)
                        .min(255)
                        .bitcast::<u16x8<S>>()
                };
                let pixels = add(top.bitcast(), p)
                    .narrow(add(bottom.bitcast(), q))
                    .bitcast::<fearless_simd::u32x4<S>>();
                for (y, row) in pixels.to_array().iter().enumerate() {
                    dst[y * stride..][..4].copy_from_slice(&row.to_ne_bytes());
                }
            },
        )
    }
    fn wht(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || {
                let out =
                    transpose(transform::<S, true, false>(s, dc)).map(|v| v.to_array());
                dc.fill(0);
                for i in 0..16 {
                    block[i][0] = out[i / 4][i % 4];
                }
            },
        )
    }
    fn edge<const N: usize, const V: bool, const INNER: bool>(
        buf: &mut [u8],
        stride: usize,
        e: i32,
        i: i32,
        hev: i32,
    ) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || normal_edge::<S, N, V, INNER>(s, buf, stride, e, i, hev),
        )
    }
    fn simple_four<const V: bool>(buf: &mut [u8], stride: usize, e: i32, be: i32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || simple_tile::<S, V>(s, buf, stride, e, be),
        );
    }
    fn simple<const V: bool>(buf: &mut [u8], stride: usize, e: i32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            move || simple_edge::<S, V>(s, buf, stride, e),
        )
    }
}
