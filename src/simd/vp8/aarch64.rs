//! Macroblock deblocking with signed NEON lanes.

use super::tile_store;
use fearless_simd::{i16x8, i8x16, prelude::*, u16x8, u8x16};

#[inline(always)]
fn tile_load<S: Simd, const UV: bool, const W: usize>(
    s: S,
    a: &[u8],
    b: &[u8],
) -> u8x16<S> {
    if !UV && W == 16 {
        return u8x16::load_array_ref(s, a.first_chunk().expect("sixteen luma pixels"));
    }
    super::tile_load::<S, UV, W>(s, a, b)
}

#[inline(always)]
fn weighted<S: Simd>(x: i8x16<S>, k: i8) -> i8x16<S> {
    let (lo, hi) = x.widening_mul(2 * k);
    // Doubling the product and its bias exposes the high-byte narrowing.
    let shifted = |v: i16x8<S>| (v + 126).bitcast::<u16x8<S>>() >> 8;
    shifted(lo).narrow(shifted(hi)).bitcast()
}

#[inline(always)]
fn filter<S: Simd, const INNER: bool>(rows: &mut [u8x16<S>], e: u8, i: u8, h: u8) {
    let [p3, p2, p1, p0, q0, q1, q2, q3] =
        *rows.first_chunk::<8>().expect("eight edge samples");
    let [p3, p2, p1, p0, q0, q1, q2, q3] =
        [p3, p2, p1, p0, q0, q1, q2, q3].map(|v| v.bitcast::<i8x16<S>>());
    let s = p0.simd;
    let abs = |a: i8x16<S>, b: i8x16<S>| (a.max(b) - a.min(b)).bitcast::<u8x16<S>>();
    let delta = abs(p0, q0);
    let spacing = delta.saturating_add(delta).saturating_add(abs(p1, q1) >> 1);
    let variance = abs(p1, p0).max(abs(q1, q0));
    let largest = variance
        .max(abs(p3, p2))
        .max(abs(p2, p1))
        .max(abs(q2, q1))
        .max(abs(q3, q2));
    let ok = spacing.simd_le(e) & largest.simd_le(i);
    let high = variance.simd_gt(h);
    let zero = u8x16::splat(s, 0);
    let mut side = p1.saturating_sub(q1);
    if INNER {
        side = high.select(side.bitcast::<u8x16<S>>(), zero).bitcast();
    }
    let diff = q0.saturating_sub(p0);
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
        rows[1] = p2.saturating_add(far).bitcast();
        rows[6] = q2.saturating_sub(far).bitcast();
        (
            high.select(f2.bitcast(), wide).bitcast(),
            high.select(f1.bitcast(), wide).bitcast(),
            exclude_high(weighted(a, 18)),
        )
    };
    rows[2] = p1.saturating_add(ds).bitcast();
    rows[3] = p0.saturating_add(dp).bitcast();
    rows[4] = q0.saturating_sub(dq).bitcast();
    rows[5] = q1.saturating_sub(ds).bitcast();
}

#[inline(always)]
fn transpose_tile<S: Simd, const UV: bool>(mut rows: [u8x16<S>; 16]) -> [u8x16<S>; 16] {
    use fearless_simd::{u32x4, u64x2};

    // Interleave adjacent row groups with progressively wider lanes. Each
    // stage has fixed indices so the transpose can stay in NEON registers.
    macro_rules! zip_rows {
        ($rows:expr, $lane:ident, $half:literal, $n:literal) => {{
            let rows = $rows;
            let pairs: [[u8x16<S>; 2]; $n / 2] = core::array::from_fn(|k| {
                let a = k + k / $half * $half;
                let (lo, hi) = rows[a]
                    .bitcast::<$lane<S>>()
                    .interleave(rows[a + $half].bitcast::<$lane<S>>());
                [lo.bitcast(), hi.bitcast()]
            });
            *pairs
                .as_flattened()
                .first_chunk::<$n>()
                .expect("fixed transpose stage")
        }};
    }

    if UV {
        let cells = zip_rows!(rows, u16x8, 1, 8);
        let cells = zip_rows!(cells, u32x4, 2, 8);
        rows[..8].copy_from_slice(&zip_rows!(cells, u64x2, 4, 8));
        rows
    } else {
        let cells = zip_rows!(rows, u8x16, 1, 16);
        let cells = zip_rows!(cells, u16x8, 2, 16);
        let cells = zip_rows!(cells, u32x4, 4, 16);
        zip_rows!(cells, u64x2, 8, 16)
    }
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
    // NEON filters both axes in the signed domain, biasing pixels only as
    // they enter or leave the tile.
    const BIAS: u8 = 128;
    let [e, be, i, h] = limits.map(|v| v as u8);
    let zero = u8x16::splat(s, 0);
    let mut data = [zero; 20];
    let mut core = [zero; 16];
    for (y, r) in core[..N].iter_mut().enumerate() {
        let brow = if UV { &b[ob + y * stride..] } else { &[] };
        *r = tile_load::<S, UV, N>(s, &a[oa + y * stride..], brow) ^ BIAS;
    }
    let columns = transpose_tile::<S, UV>(core);
    data[4..4 + N].copy_from_slice(&columns[..N]);
    if edges & 1 != 0 {
        // Only four halo columns cross the macroblock boundary. Gather them
        // directly in the same lane order as the transposed core.
        let mut halo: [[u8; 4]; 16] = core::array::from_fn(|y| {
            let (row, offset) = if UV && y & 1 != 0 {
                (&*b, ob)
            } else {
                (&*a, oa)
            };
            let end = offset + (if UV { y / 2 } else { y }) * stride;
            row[end - 4..end].try_into().expect("four halo pixels")
        });
        let bytes: &mut [u8; 64] = zerocopy::transmute_mut!(&mut halo);
        let cols = u8x16::load_four_interleaved(s, bytes).map(|r| r ^ BIAS);
        data[..4].copy_from_slice(&cols);
        filter::<S, false>(&mut data, e, i, h);
        let cols = data
            .first_chunk::<4>()
            .expect("four halo columns")
            .map(|r| r ^ BIAS);
        u8x16::store_four_interleaved(cols, bytes);
        for (y, val) in halo.iter().enumerate() {
            let (row, offset) = if UV && y & 1 != 0 {
                (&mut *b, ob)
            } else {
                (&mut *a, oa)
            };
            let end = offset + (if UV { y / 2 } else { y }) * stride;
            row[end - 4..end].copy_from_slice(val);
        }
    }
    for k in (4..N).step_by(4) {
        filter::<S, true>(&mut data[k..], be, i, h);
    }
    core[..N].copy_from_slice(&data[4..4 + N]);
    core = transpose_tile::<S, UV>(core);
    data[4..4 + N].copy_from_slice(&core[..N]);
    if edges & 2 != 0 {
        for (k, r) in data[..4].iter_mut().enumerate() {
            let back = (4 - k) * stride;
            let brow = if UV { &b[ob - back..] } else { &[] };
            *r = tile_load::<S, UV, N>(s, &a[oa - back..], brow) ^ BIAS;
        }
        filter::<S, false>(&mut data, e, i, h);
        for (k, &row) in data[..4].iter().enumerate().skip(1) {
            let back = (4 - k) * stride;
            let brow = if UV { &mut b[ob - back..] } else { &mut [][..] };
            tile_store::<S, UV, N>(&mut a[oa - back..], brow, row ^ BIAS);
        }
    }
    for k in (4..N).step_by(4) {
        filter::<S, true>(&mut data[k..], be, i, h);
    }
    for (y, &r) in data[4..4 + N].iter().enumerate() {
        let brow = if UV {
            &mut b[ob + y * stride..]
        } else {
            &mut [][..]
        };
        tile_store::<S, UV, N>(&mut a[oa + y * stride..], brow, r ^ BIAS);
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) fn filter_tile<S: Simd, const UV: bool, const N: usize>(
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
        tile::<S, UV, N>(s, a, oa, b, ob, stride, limits, edges);
    } else {
        wide_limits::<S, UV, N>(s, a, oa, b, ob, stride, limits, edges);
    }
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn wide_limits<S: Simd, const UV: bool, const N: usize>(
    s: S,
    a: &mut [u8],
    oa: usize,
    b: &mut [u8],
    ob: usize,
    stride: usize,
    limits: [i32; 4],
    edges: u32,
) {
    super::filter_tile::<S, UV, N>(s, a, oa, b, ob, stride, limits, edges);
}
