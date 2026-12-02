//! VP8 deblocking processes eight adjacent edge samples in parallel.
use crate::dsp::vp8::FilterOps;
use crate::simd::Backend;
use fearless_simd::{i16x16, i16x8, prelude::*, u8x16};

#[inline(always)]
fn limit(x: i32) -> i16 {
    x.clamp(-1, 1024) as i16
}

#[inline(always)]
fn filter<
    S: Simd,
    const N: usize,
    const V: bool,
    const INNER: bool,
    const SIMPLE: bool,
>(
    s: S,
    buf: &mut [u8],
    stride: usize,
    edge: i32,
    inner: i32,
    hev: i32,
) {
    let width = if SIMPLE { 4 } else { 8 };
    // An artificial stride can place a later lane inside an earlier lane's
    // output. Preserve the scalar update order in that case.
    if stride < if V { N } else { width } {
        if SIMPLE {
            crate::dsp::vp8::loop_filter_simple::<V>(buf, stride, edge);
        } else {
            crate::dsp::vp8::loop_filter::<N, V, INNER>(buf, stride, edge, inner, hev);
        }
        return;
    }
    for j in (0..N).step_by(8) {
        let mut rows = [i16x8::splat(s, 0); 8];
        let offset = if SIMPLE { 2 } else { 0 };
        if V {
            for k in 0..width {
                rows[offset + k] = load_row(s, &buf[k * stride + j..], 8);
            }
        } else {
            for (k, row) in rows.iter_mut().enumerate() {
                *row = load_row(s, &buf[(j + k) * stride..], width);
            }
            rows = transpose8(rows);
            if SIMPLE {
                rows.copy_within(0..4, 2);
            }
        }
        if !filter_rows::<S, INNER, SIMPLE>(&mut rows, edge, inner, hev) {
            continue;
        }
        if V {
            let changed = if SIMPLE {
                3..5
            } else if INNER {
                2..6
            } else {
                1..7
            };
            for k in changed {
                store_row(&mut buf[(k - offset) * stride + j..], 8, rows[k]);
            }
        } else {
            if SIMPLE {
                rows.copy_within(2..6, 0);
            }
            rows = transpose8(rows);
            for (k, row) in rows.into_iter().enumerate() {
                store_row(&mut buf[(j + k) * stride..], width, row);
            }
        }
    }
}

#[inline(always)]
fn simple_edge<S: Simd, const V: bool>(s: S, buf: &mut [u8], stride: usize, edge: i32) {
    // Outside the byte threshold range, preserve the full-width comparison.
    if !(0..255).contains(&edge) || stride < if V { 16 } else { 4 } {
        return filter::<S, 16, V, false, true>(s, buf, stride, edge, 0, 0);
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
fn simple_tile<S: Simd, const V: bool>(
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
        let pixels = u8x16::load_four_interleaved(s, &block);
        if let Some((p, q)) = simple_pixels(s, pixels, limits) {
            u8x16::store_four_interleaved([pixels[0], p, q, pixels[3]], &mut block);
            for (j, row) in block.as_chunks::<16>().0.iter().enumerate() {
                buf[(y + j) * stride..][..16].copy_from_slice(row);
            }
        }
    }
}

#[inline(always)]
fn load_row<S: Simd>(s: S, buf: &[u8], width: usize) -> i16x8<S> {
    let mut bytes = [0; 8];
    bytes[..width].copy_from_slice(&buf[..width]);
    fearless_simd::u64x2::load_array(s, [u64::from_ne_bytes(bytes), 0])
        .bitcast::<u8x16<S>>()
        .widen()
        .0
        .bitcast()
}

#[inline(always)]
fn store_row<S: Simd>(buf: &mut [u8], width: usize, row: i16x8<S>) {
    let words = row.max(0).min(255).bitcast::<fearless_simd::u16x8<S>>();
    let bytes = words.narrow(words).to_array();
    buf[..width].copy_from_slice(&bytes[..width]);
}

#[inline(always)]
fn transpose8<S: Simd>(mut r: [i16x8<S>; 8]) -> [i16x8<S>; 8] {
    for _ in 0..3 {
        let (a, b) = r[0].interleave(r[4]);
        let (c, d) = r[1].interleave(r[5]);
        let (e, f) = r[2].interleave(r[6]);
        let (g, h) = r[3].interleave(r[7]);
        r = [a, b, c, d, e, f, g, h];
    }
    r
}

macro_rules! word_filter {
    ($name:ident, $clip:ident, $ty:ident) => {
        #[inline(always)]
        fn $clip<S: Simd>(x: $ty<S>) -> $ty<S> {
            x.max(-128).min(127)
        }

        #[inline(always)]
        fn $name<S: Simd, const INNER: bool, const SIMPLE: bool>(
            rows: &mut [$ty<S>; 8],
            edge: i32,
            inner: i32,
            hev: i32,
        ) -> bool {
            let [p3, p2, p1, p0, q0, q1, q2, q3] = *rows;
            if ((p0 ^ q0) | (p1 ^ q1)).simd_eq(0).all_true() {
                return false;
            }
            let edge_ok =
                ((p0 - q0).abs() * 2 + ((p1 - q1).abs() >> 1)).simd_le(limit(edge));
            if !edge_ok.any_true() {
                return false;
            }
            let delta = (q0 - p0) * 3;
            let a = $clip(delta + $clip(p1 - q1));
            if SIMPLE {
                rows[3] = edge_ok.select(p0 + ((a + 3).min(127) >> 3), p0);
                rows[4] = edge_ok.select(q0 - ((a + 4).min(127) >> 3), q0);
                return true;
            }
            let variance = (p1 - p0).abs().max((q1 - q0).abs());
            let max_step = variance
                .max((p3 - p2).abs())
                .max((p2 - p1).abs())
                .max((q3 - q2).abs())
                .max((q2 - q1).abs());
            let ok = edge_ok & max_step.simd_le(limit(inner));
            if !ok.any_true() {
                return false;
            }
            let high = variance.simd_gt(limit(hev));
            let short = if INNER {
                high.select(a, $clip(delta))
            } else {
                a
            };
            let f1 = (short + 4).min(127) >> 3;
            let f2 = (short + 3).min(127) >> 3;
            let outer = ok & !high;
            let (dp, dq, side) = if INNER {
                (f2, f1, (f1 + 1) >> 1)
            } else {
                let wide = (a * 27 + 63) >> 7;
                let far = (a * 9 + 63) >> 7;
                rows[1] = outer.select(p2 + far, p2);
                rows[6] = outer.select(q2 - far, q2);
                (
                    high.select(f2, wide),
                    high.select(f1, wide),
                    (a * 18 + 63) >> 7,
                )
            };
            rows[2] = outer.select(p1 + side, p1);
            rows[3] = ok.select(p0 + dp, p0);
            rows[4] = ok.select(q0 - dq, q0);
            rows[5] = outer.select(q1 - side, q1);
            true
        }
    };
}
word_filter!(filter_rows, signed_byte, i16x8);
word_filter!(filter_wide, signed_wide, i16x16);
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
fn byte_edge<S: Simd, const INNER: bool>(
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
    let mut words = bytes.map(|x| {
        let (l, h) = x.widen();
        l.combine(h).bitcast::<i16x16<S>>()
    });
    if !filter_wide::<S, INNER, false>(&mut words, e, i, h) {
        return false;
    }
    for k in if INNER { 2..6 } else { 1..7 } {
        let (l, h) = words[k]
            .max(0)
            .min(255)
            .bitcast::<fearless_simd::u16x16<S>>()
            .split();
        bytes[k] = l.narrow(h);
    }
    true
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn tile<S: Simd, const UV: bool, const N: usize>(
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
    core = transpose_tile::<S, UV>(core);
    data[4..4 + N].copy_from_slice(&core[..N]);
    if edges & 1 != 0 {
        let mut left = [zero; 16];
        for (y, r) in left[..N].iter_mut().enumerate() {
            let brow = if UV { &b[ob + y * stride - 4..] } else { &[] };
            *r = tile_load::<S, UV, 4>(s, &a[oa + y * stride - 4..], brow);
        }
        let cols = transpose_tile::<S, UV>(left);
        data[..4].copy_from_slice(&cols[..4]);
        if byte_edge::<S, false>(&mut data, e, i, h) {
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
        byte_edge::<S, true>(&mut data[k..], be, i, h);
    }
    core[..N].copy_from_slice(&data[4..4 + N]);
    let core = transpose_tile::<S, UV>(core);
    data[4..4 + N].copy_from_slice(&core[..N]);
    if edges & 2 != 0 {
        for (k, r) in data[..4].iter_mut().enumerate() {
            let back = (4 - k) * stride;
            let brow = if UV { &b[ob - back..] } else { &[] };
            *r = tile_load::<S, UV, N>(s, &a[oa - back..], brow);
        }
        if byte_edge::<S, false>(&mut data, e, i, h) {
            for (k, &row) in data[..4].iter().enumerate().skip(1) {
                let back = (4 - k) * stride;
                let brow = if UV { &mut b[ob - back..] } else { &mut [][..] };
                tile_store::<S, UV, N>(&mut a[oa - back..], brow, row);
            }
        }
    }
    for k in (4..N).step_by(4) {
        byte_edge::<S, true>(&mut data[k..], be, i, h);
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
        || tile::<S, false, 16>(s, a, o, &mut [], 0, stride, [e, be, i, h], edges),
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
        || tile::<S, true, 8>(s, u, ou, v, ov, stride, [e, be, i, h], edges),
    );
}

// Four columns share a transform. The upper lanes duplicate the low half
// so the transpose and multiply can stay in 128-bit registers.
#[inline(always)]
fn transpose<S: Simd>(s: S, rows: [i16x8<S>; 4]) -> [i16x8<S>; 4] {
    let a = rows.map(|x| x.to_array());
    core::array::from_fn(|i| {
        i16x8::load_array(s, core::array::from_fn(|j| a[j % 4][i]))
    })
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
fn transform<S: Simd, const WHT: bool>(s: S, input: &[i16; 16]) -> [[i16; 8]; 4] {
    let rows = core::array::from_fn(|i| {
        i16x8::load_array(s, core::array::from_fn(|j| input[i * 4 + j % 4]))
    });
    let mut cols = transpose(s, transform_pass::<S, WHT>(rows));
    let round_first = WHT || cfg!(any(target_arch = "x86", target_arch = "x86_64"));
    if round_first {
        cols[0] += if WHT { 3 } else { 4 };
    }
    let out = transform_pass::<S, WHT>(cols).map(|x| {
        if round_first {
            x >> 3
        } else {
            (x >> 3) + ((x >> 2) & 1)
        }
    });
    transpose(s, out).map(|x| x.to_array())
}
impl<S: Backend> FilterOps for S {
    fn dc_four<const UV: bool>(
        dst: &mut [u8],
        stride: usize,
        block: &mut [[i16; 16]; 4],
    ) {
        if stride < if UV { 8 } else { 16 } {
            return crate::dsp::Scalar::dc_four::<UV>(dst, stride, block);
        }
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || {
                let mut up = [0; 4];
                let mut down = [0; 4];
                for k in 0..4 {
                    let d = (i32::from(block[k][0]) + 4) >> 3;
                    up[k] = u32::from_ne_bytes([d.clamp(0, 255) as u8; 4]);
                    down[k] = u32::from_ne_bytes([(-d).clamp(0, 255) as u8; 4]);
                    block[k][0] = 0;
                }
                let up = fearless_simd::u32x4::load_array(s, up).bitcast::<u8x16<S>>();
                let down =
                    fearless_simd::u32x4::load_array(s, down).bitcast::<u8x16<S>>();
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
            || {
                let out = transform::<S, false>(s, block);
                block.fill(0);
                for (i, row) in out.iter().enumerate() {
                    for (x, d) in dst[i * stride..][..4].iter_mut().enumerate() {
                        *d = (i16::from(*d) + row[x]).clamp(0, 255) as u8;
                    }
                }
            },
        )
    }
    fn wht(block: &mut [[i16; 16]; 16], dc: &mut [i16; 16]) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || {
                let out = transform::<S, true>(s, dc);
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
            || filter::<S, N, V, INNER, false>(s, buf, stride, e, i, hev),
        )
    }
    fn simple_four<const V: bool>(buf: &mut [u8], stride: usize, e: i32, be: i32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || simple_tile::<S, V>(s, buf, stride, e, be),
        );
    }
    fn simple<const V: bool>(buf: &mut [u8], stride: usize, e: i32) {
        let s = S::detected();
        s.vectorize(
            #[inline(always)]
            || simple_edge::<S, V>(s, buf, stride, e),
        )
    }
}
