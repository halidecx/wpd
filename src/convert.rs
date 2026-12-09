use crate::dsp::yuv::{
    bpp, upsample_row, UpsampleDst, UpsampleSrc, YuvDsp, LAYOUT_ARGB, LAYOUT_BGR,
    LAYOUT_BGRA, LAYOUT_RGB, LAYOUT_RGBA,
};
use crate::dsp::yuv::{extract_alpha, RowFn};
use crate::picture::{PlaneMut, PlaneRef};

pub struct YuvPlanes<'a> {
    pub y: PlaneRef<'a>,
    pub u: PlaneRef<'a>,
    pub v: PlaneRef<'a>,
    pub a: Option<PlaneRef<'a>>,
}

const fn first_pair(row_start: usize) -> usize {
    if row_start != 0 {
        row_start.div_ceil(2)
    } else {
        1
    }
}

const fn first_row(row_start: usize) -> usize {
    if row_start != 0 {
        2 * first_pair(row_start) - 1
    } else {
        0
    }
}

fn lone_row<'a, const L: usize>(
    dsp: &YuvDsp,
    dst: &mut PlaneMut<'_>,
    y: &'a [u8],
    u: &'a [u8],
    v: &'a [u8],
    row: i32,
    width: usize,
) {
    let src = UpsampleSrc {
        top_y: y,
        bottom_y: None,
        top_u: u,
        top_v: v,
        cur_u: u,
        cur_v: v,
    };
    let mut out = UpsampleDst {
        top: dst.row_mut(row, 0, bpp(L) * width),
        bottom: None,
    };

    upsample_row::<L>(dsp, &src, &mut out, width);
}

fn upsample_rows<const L: usize>(
    dsp: &YuvDsp,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
) {
    let chroma = width.div_ceil(2);

    fn row<'a>(p: &PlaneRef<'a>, y: usize, len: usize) -> &'a [u8] {
        p.row(y as i32, 0, len)
    }

    if row_start == 0 {
        lone_row::<L>(
            dsp,
            dst,
            row(&src.y, 0, width),
            row(&src.u, 0, chroma),
            row(&src.v, 0, chroma),
            0,
            width,
        );
    }

    let mut j = first_pair(row_start);

    while 2 * j < row_end {
        let up = UpsampleSrc {
            top_y: row(&src.y, 2 * j - 1, width),
            bottom_y: Some(row(&src.y, 2 * j, width)),
            top_u: row(&src.u, j - 1, chroma),
            top_v: row(&src.v, j - 1, chroma),
            cur_u: row(&src.u, j, chroma),
            cur_v: row(&src.v, j, chroma),
        };
        let (top, bottom) =
            dst.row_pair_mut((2 * j - 1) as i32, 2 * j as i32, 0, bpp(L) * width);
        let mut out = UpsampleDst {
            top,
            bottom: Some(bottom),
        };

        upsample_row::<L>(dsp, &up, &mut out, width);
        j += 1;
    }

    if height.is_multiple_of(2) && row_end == height {
        let last = height.div_ceil(2) - 1;

        lone_row::<L>(
            dsp,
            dst,
            row(&src.y, height - 1, width),
            row(&src.u, last, chroma),
            row(&src.v, last, chroma),
            (height - 1) as i32,
            width,
        );
    }
}

macro_rules! by_layout {
    ($layout:expr, $run:ident) => {
        match $layout {
            LAYOUT_RGBA => $run!(LAYOUT_RGBA),
            LAYOUT_BGRA => $run!(LAYOUT_BGRA),
            LAYOUT_RGB => $run!(LAYOUT_RGB),
            LAYOUT_BGR => $run!(LAYOUT_BGR),
            _ => $run!(LAYOUT_ARGB),
        }
    };
}

fn dispatch_alpha_rows(
    dispatch: RowFn,
    dst: &mut PlaneMut<'_>,
    alpha: &PlaneRef<'_>,
    width: usize,
    from: usize,
    to: usize,
) {
    for y in from..to {
        let pixels = dst.row_mut(y as i32, 0, 4 * width);
        let weights = alpha.row(y as i32, 0, width);
        // Colour conversion already wrote 255 to alpha. Dispatch the spans
        // between opaque runs while these rows are still in the cache.
        let mut start = 0;
        for (i, group) in weights.as_chunks::<32>().0.iter().enumerate() {
            if *group == [255; 32] {
                let end = i * 32;
                if start < end {
                    dispatch(&mut pixels[4 * start..4 * end], &weights[start..end]);
                }
                start = end + 32;
            }
        }
        if start < width {
            dispatch(&mut pixels[4 * start..], &weights[start..]);
        }
    }
}

/// The least work worth putting on a thread of its own, in pixels. A spawn
/// costs about 17us and the conversion runs at roughly 0.37ns a pixel, so a
/// band has to be about this big before taking it off the caller returns more
/// than it costs. Counting pixels rather than rows is what keeps a narrow
/// image, such as an animation's sub-frame, off the queue: its rows are cheap
/// however many of them there are.
const MIN_BAND_PIXELS: usize = 96 * 1024;

/// However wide the image, a band below this many rows is not worth cutting.
const MIN_BAND_ROWS: usize = 64;

/// The conversion reads three planes and writes up to four bytes a pixel, so
/// it is limited by memory rather than by arithmetic and stops getting faster
/// well before it runs out of threads. Past this many bands the spawns cost
/// more than the rows they take away, and a decode asked for ten threads is
/// slower than one asked for three.
const MAX_BANDS: usize = 3;

/// The fewest rows a band may hold at this width.
fn min_band_rows(width: usize) -> usize {
    MIN_BAND_ROWS.max(MIN_BAND_PIXELS / width.max(1))
}

/// Cuts `[row_start, row_end)` into one band per thread.
///
/// **Every band but the first has to begin on an odd row.** The fancy
/// upsampler emits an (odd, even) row pair at a time, so a band beginning on
/// an even row also rewrites the row before it, which belongs to the band
/// ahead. With odd starts the bands are disjoint, `first_row()` of a band's
/// start is that start, and the alpha pass over each band covers its own rows
/// and no others, so a split conversion writes exactly what one call would.
fn split_bands<'p>(
    dst: &'p mut PlaneMut<'_>,
    row_start: usize,
    row_end: usize,
    n: usize,
) -> Vec<(PlaneMut<'p>, usize, usize)> {
    let total = row_end - row_start;
    let mut cuts = Vec::with_capacity(n + 1);

    cuts.push(row_start);
    for i in 1..n {
        /* Every raw band is at least MIN_BAND_ROWS deep, so rounding a cut up
         * to the next odd row cannot make one overtake the next. */
        cuts.push((row_start + i * total / n) | 1);
    }
    cuts.push(row_end);

    let mut bands = Vec::with_capacity(n);
    let mut rest = dst.reborrow();

    for i in 0..n - 1 {
        let (head, tail) = rest.split_rows_at(cuts[i + 1] as i32);

        bands.push((head, cuts[i], cuts[i + 1]));
        rest = tail;
    }
    // The final row may end at its last pixel, before a full stride.
    bands.push((rest, cuts[n - 1], row_end));
    bands
}

/// Runs `span` over `[row_start, row_end)`: cut into one band per thread where
/// the rows are worth the spawns, and whole on this thread where they are not.
fn in_bands(
    dst: &mut PlaneMut<'_>,
    width: usize,
    row_start: usize,
    row_end: usize,
    threads: usize,
    span: impl Fn(&mut PlaneMut<'_>, usize, usize) + Sync,
) {
    let n = crate::task::pieces(
        row_end - row_start,
        min_band_rows(width),
        threads.min(MAX_BANDS),
    );

    if n < 2 {
        span(dst, row_start, row_end);
        return;
    }

    let mut bands = split_bands(dst, row_start, row_end, n);

    crate::task::for_each(n, &mut bands, |(dst, from, to)| span(dst, *from, *to));
}

#[allow(clippy::too_many_arguments)]
pub fn yuv420_to_packed_rows(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    threads: usize,
) -> usize {
    if width == 0 || height == 0 || row_start >= row_end {
        return row_start;
    }

    in_bands(dst, width, row_start, row_end, threads, |dst, from, to| {
        packed_rows_span(dsp, layout, dst, src, width, height, from, to);
    });
    first_row(row_start)
}

#[allow(clippy::too_many_arguments)]
fn packed_rows_span(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
) {
    let first = first_row(row_start);

    macro_rules! run {
        ($l:expr) => {
            upsample_rows::<$l>(dsp, dst, src, width, height, row_start, row_end)
        };
    }

    by_layout!(layout, run);

    if let (Some(alpha), Some(dispatch)) = (&src.a, dsp.alpha_dispatcher(layout)) {
        // At an even partial end, the last row has alpha but its bilinear
        // colour still needs the next chroma row. Write even its opaque spans.
        let deferred = row_end < height && row_end.is_multiple_of(2);
        let ready = row_end - usize::from(deferred);
        dispatch_alpha_rows(dispatch, dst, alpha, width, first, ready);
        if deferred {
            dispatch(
                dst.row_mut(ready as i32, 0, 4 * width),
                alpha.row(ready as i32, 0, width),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn yuv420_to_packed_simple(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    row_start: usize,
    row_end: usize,
    threads: usize,
) {
    if width == 0 || row_start >= row_end {
        return;
    }

    in_bands(dst, width, row_start, row_end, threads, |dst, from, to| {
        packed_simple_span(dsp, layout, dst, src, width, from, to);
    });
}

fn packed_simple_span(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    row_start: usize,
    row_end: usize,
) {
    let chroma = width.div_ceil(2);
    let convert = dsp.yuv420_row[layout];

    for j in row_start..row_end {
        convert(
            dst.row_mut(j as i32, 0, bpp(layout) * width),
            src.y.row(j as i32, 0, width),
            src.u.row((j >> 1) as i32, 0, chroma),
            src.v.row((j >> 1) as i32, 0, chroma),
        );
    }

    if let (Some(alpha), Some(dispatch)) = (&src.a, dsp.alpha_dispatcher(layout)) {
        dispatch_alpha_rows(dispatch, dst, alpha, width, row_start, row_end);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn yuv420_to_packed_extra(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    threads: usize,
) {
    if width == 0 || height == 0 || row_start >= row_end {
        return;
    }
    in_bands(dst, width, row_start, row_end, threads, |dst, from, to| {
        packed_filtered_span(
            dsp,
            layout,
            dst,
            src,
            width,
            height,
            from,
            to,
            dsp.chroma_horizontal,
            dsp.chroma_row[layout],
        );
    });
}

#[allow(clippy::too_many_arguments)]
pub fn yuv420_to_packed_fast(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    threads: usize,
) {
    if width == 0 || height == 0 || row_start >= row_end {
        return;
    }
    in_bands(dst, width, row_start, row_end, threads, |dst, from, to| {
        packed_filtered_span(
            dsp,
            layout,
            dst,
            src,
            width,
            height,
            from,
            to,
            dsp.fast_chroma_horizontal,
            dsp.fast_chroma_row[layout],
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn packed_filtered_span<const N: usize>(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    horizontal: crate::dsp::yuv::ChromaHorizontalFn,
    row: crate::dsp::yuv::ChromaRowFn<N>,
) {
    filtered_rows(
        horizontal,
        src,
        width,
        height,
        row_start,
        row_end,
        |y, u, v, odd| {
            row(
                dst.row_mut(y as i32, 0, bpp(layout) * width),
                src.y.row(y as i32, 0, width),
                u,
                v,
                odd,
            );
        },
    );
    if let (Some(alpha), Some(dispatch)) = (&src.a, dsp.alpha_dispatcher(layout)) {
        dispatch_alpha_rows(dispatch, dst, alpha, width, row_start, row_end);
    }
}

fn filtered_rows<const N: usize>(
    horizontal: crate::dsp::yuv::ChromaHorizontalFn,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    mut emit: impl FnMut(usize, &[&[i16]; N], &[&[i16]; N], bool),
) {
    let chroma = width.div_ceil(2);
    let stride = 2 * chroma;
    let last = height.div_ceil(2) as i32 - 1;
    // Adjacent output rows share their horizontal support. Each band owns
    // its ring, so cache reuse never creates cross-thread writes.
    let slots = height.div_ceil(2).min(N);
    let mut tags = [usize::MAX; N];
    let mut cache = vec![0i16; 2 * slots * stride];
    let mut padded = vec![0u8; chroma + N];

    for y in row_start..row_end {
        let odd = y & 1 != 0;
        let base = (y / 2) as i32 - (N / 2 - usize::from(odd)) as i32;
        let indices: [usize; N] =
            std::array::from_fn(|t| (base + t as i32).clamp(0, last) as usize);

        // The support advances monotonically by at most one row. After
        // filling the first window, only its last row can be new.
        let missing = if y == row_start {
            &indices[..]
        } else {
            &indices[N - 1..]
        };

        for &j in missing {
            // With fewer than N rows, j is already below slots.
            // A fixed modulus avoids division in every ring lookup.
            let slot = j % N;

            if tags[slot] == j {
                continue;
            }
            for (p, plane) in [&src.u, &src.v].into_iter().enumerate() {
                let row = plane.row(j as i32, 0, chroma);

                padded[..N / 2].fill(row[0]);
                padded[N / 2..N / 2 + chroma].copy_from_slice(row);
                padded[N / 2 + chroma..].fill(row[chroma - 1]);
                let start = (2 * slot + p) * stride;

                horizontal(&mut cache[start..start + stride], &padded);
            }
            tags[slot] = j;
        }
        let rows = |p| {
            std::array::from_fn(|t| {
                let start = (2 * (indices[t] % N) + p) * stride;

                &cache[start..start + width]
            })
        };

        emit(y, &rows(0), &rows(1), odd);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn yuv444_to_packed(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    row_start: usize,
    row_end: usize,
    threads: usize,
) {
    if width == 0 || row_start >= row_end {
        return;
    }

    in_bands(dst, width, row_start, row_end, threads, |dst, from, to| {
        yuv444_span(dsp, layout, dst, src, width, from, to);
    });
}

fn yuv444_span(
    dsp: &YuvDsp,
    layout: usize,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    row_start: usize,
    row_end: usize,
) {
    let convert = dsp.yuv444_row[layout];

    for j in row_start..row_end {
        convert(
            dst.row_mut(j as i32, 0, bpp(layout) * width),
            src.y.row(j as i32, 0, width),
            src.u.row(j as i32, 0, width),
            src.v.row(j as i32, 0, width),
        );
    }

    if let (Some(alpha), Some(dispatch)) = (&src.a, dsp.alpha_dispatcher(layout)) {
        dispatch_alpha_rows(dispatch, dst, alpha, width, row_start, row_end);
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Sampling {
    Full,
    Simple,
    #[default]
    Fancy,
    ExtraFancy,
    FastFancy,
}

const STRIP_BYTES: usize = 64 * 1024;

fn strip_rows(width: usize) -> usize {
    (STRIP_BYTES / (4 * width.max(1))).clamp(2, 64) & !1
}

#[allow(clippy::too_many_arguments)]
pub fn yuv_to_packed_2byte(
    dsp: &YuvDsp,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    sampling: Sampling,
    pack: RowFn,
    premultiply: Option<fn(&mut [u8])>,
    threads: usize,
) -> usize {
    if width == 0 || height == 0 || row_start >= row_end {
        return row_start;
    }

    in_bands(dst, width, row_start, row_end, threads, |dst, from, to| {
        strip_2byte_span(
            dsp,
            dst,
            src,
            width,
            height,
            from,
            to,
            sampling,
            pack,
            premultiply,
        );
    });
    if sampling == Sampling::Fancy {
        first_row(row_start)
    } else {
        row_start
    }
}

#[allow(clippy::too_many_arguments)]
fn filtered_2byte_span<const N: usize>(
    dsp: &YuvDsp,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    pack: RowFn,
    premultiply: Option<fn(&mut [u8])>,
    horizontal: crate::dsp::yuv::ChromaHorizontalFn,
    row: crate::dsp::yuv::ChromaRowFn<N>,
) {
    let mut argb = vec![0u8; 4 * width];

    filtered_rows(
        horizontal,
        src,
        width,
        height,
        row_start,
        row_end,
        |y, u, v, odd| {
            row(&mut argb, src.y.row(y as i32, 0, width), u, v, odd);
            if let Some(alpha) = &src.a {
                (dsp.dispatch_alpha_first)(&mut argb, alpha.row(y as i32, 0, width));
            }
            let out = dst.row_mut(y as i32, 0, 2 * width);

            pack(out, &argb);
            if let Some(premultiply) = premultiply {
                premultiply(out);
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn strip_2byte_span(
    dsp: &YuvDsp,
    dst: &mut PlaneMut<'_>,
    src: &YuvPlanes<'_>,
    width: usize,
    height: usize,
    row_start: usize,
    row_end: usize,
    sampling: Sampling,
    pack: RowFn,
    premultiply: Option<fn(&mut [u8])>,
) {
    if sampling == Sampling::ExtraFancy {
        filtered_2byte_span(
            dsp,
            dst,
            src,
            width,
            height,
            row_start,
            row_end,
            pack,
            premultiply,
            dsp.chroma_horizontal,
            dsp.chroma_row[LAYOUT_ARGB],
        );
        return;
    }
    if sampling == Sampling::FastFancy {
        filtered_2byte_span(
            dsp,
            dst,
            src,
            width,
            height,
            row_start,
            row_end,
            pack,
            premultiply,
            dsp.fast_chroma_horizontal,
            dsp.fast_chroma_row[LAYOUT_ARGB],
        );
        return;
    }
    let stride = 4 * width;
    let rows = strip_rows(width);
    let mut strip = vec![0u8; stride * rows];
    let mut from = if sampling == Sampling::Fancy {
        first_row(row_start)
    } else {
        row_start
    };

    while from < row_end {
        let to = row_end.min((from + rows - 1) | 1);
        let mut argb = PlaneMut::borrowed_at(
            &mut strip[..(to - from) * stride],
            stride,
            from as i32,
        );

        match sampling {
            Sampling::Full => {
                yuv444_span(dsp, LAYOUT_ARGB, &mut argb, src, width, from, to);
            }
            Sampling::Simple => {
                packed_simple_span(dsp, LAYOUT_ARGB, &mut argb, src, width, from, to);
            }
            Sampling::Fancy => {
                packed_rows_span(
                    dsp,
                    LAYOUT_ARGB,
                    &mut argb,
                    src,
                    width,
                    height,
                    from,
                    to,
                );
            }
            Sampling::ExtraFancy | Sampling::FastFancy => unreachable!(),
        }
        for row in from..to {
            let out = dst.row_mut(row as i32, 0, 2 * width);

            pack(out, argb.row(row as i32, 0, stride));
            if let Some(premultiply) = premultiply {
                premultiply(out);
            }
        }
        from = to;
    }
}

/// Tests the decoded alpha bytes, including pixels from a padded or cropped row.
pub(crate) fn argb_rows_opaque(
    src: &PlaneRef<'_>,
    width: usize,
    first: i32,
    end: i32,
) -> bool {
    (first..end).all(|y| {
        let row = src.row(y, 0, width * 4);
        let (blocks, tail) = row.as_chunks::<64>();
        blocks.iter().all(|block| {
            let common = block
                .as_chunks::<4>()
                .0
                .iter()
                .fold(u32::MAX, |bits, p| bits & u32::from_ne_bytes(*p));
            common.to_ne_bytes()[0] == 255
        }) && tail.as_chunks::<4>().0.iter().all(|p| p[0] == 255)
    })
}

pub fn argb_to_yuva(
    dsp: &YuvDsp,
    dst: &mut [PlaneMut<'_>; 4],
    argb: &PlaneRef<'_>,
    want_alpha: bool,
    width: usize,
    row_start: i32,
    row_end: i32,
) {
    let chroma = width.div_ceil(2);
    let stride = argb.stride();
    let mut row = row_start;
    // A repeated band in a lossless image can reuse all four converted planes.
    // Keep an early row for each sampled pixel hash, then follow the distance
    // of the last match. The hash only proposes a row; compare both full rows.
    let mut anchors = [-1; 64];
    let mut distance = 2;

    while row < row_end {
        let pair = row + 1 < row_end;
        let span = if pair { 4 * width + stride } else { 4 * width };
        let src = argb.row(row, 0, span);
        let [y, u, v, a] = dst;

        if pair && width >= 64 && row_end - row_start >= 8 {
            let sample = u32::from_ne_bytes(src.as_chunks::<4>().0[0]);
            let anchor =
                &mut anchors[(sample.wrapping_mul(0x9e37_79b9) >> 26) as usize];
            let known = *anchor;
            if known < 0 {
                *anchor = row;
            }
            let matches = |&prior: &i32| {
                if prior < row_start {
                    return false;
                }
                let other = argb.row(prior, 0, span);
                src[..4 * width] == other[..4 * width]
                    && src[stride..] == other[stride..]
            };
            if let Some(prior) = [row - distance, known].into_iter().find(matches) {
                let copy = |plane: &mut PlaneMut<'_>, from, to, len| {
                    let (source, dest) = plane.row_pair_mut(from, to, 0, len);
                    dest.copy_from_slice(source);
                };
                for dy in 0..2 {
                    copy(y, prior + dy, row + dy, width);
                    if want_alpha {
                        copy(a, prior + dy, row + dy, width);
                    }
                }
                copy(u, prior >> 1, row >> 1, chroma);
                copy(v, prior >> 1, row >> 1, chroma);
                distance = row - prior;
                row += 2;
                continue;
            }
        }
        (dsp.argb_to_y)(y.row_mut(row, 0, width), &src[..4 * width]);
        if want_alpha {
            extract_alpha(a.row_mut(row, 0, width), &src[..4 * width]);
        }
        if pair {
            if want_alpha {
                extract_alpha(a.row_mut(row + 1, 0, width), &src[stride..]);
            }
            (dsp.argb_to_y)(y.row_mut(row + 1, 0, width), &src[stride..]);
        }
        (dsp.argb_to_uv)(
            u.row_mut(row >> 1, 0, chroma),
            v.row_mut(row >> 1, 0, chroma),
            src,
            if pair { stride } else { 0 },
            width,
            want_alpha,
        );
        row += 2;
    }
}

pub fn argb_to_yuv444(
    dsp: &YuvDsp,
    dst: &mut [PlaneMut<'_>; 4],
    argb: &PlaneRef<'_>,
    width: usize,
    height: i32,
) {
    for row in 0..height {
        let [y, u, v, _] = dst;

        (dsp.argb_to_yuv444)(
            y.row_mut(row, 0, width),
            u.row_mut(row, 0, width),
            v.row_mut(row, 0, width),
            argb.row(row, 0, 4 * width),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Format;
    use crate::picture::Buffer;

    #[test]
    fn opacity_checks_only_visible_argb_pixels_in_the_requested_rows() {
        let width = 33;
        let stride = (width + 2) * 4;
        let mut data = vec![0; stride * 3];
        for y in 1..3 {
            for x in 0..width {
                data[y * stride + 4 * x] = 255;
            }
        }
        let plane = PlaneRef::borrowed(&data, stride);
        assert!(argb_rows_opaque(&plane, width, 1, 3));
        assert!(!argb_rows_opaque(&plane, width, 0, 3));
        for x in [0, 15, 16, 31, 32] {
            data[2 * stride + 4 * x] = 254;
            assert!(!argb_rows_opaque(
                &PlaneRef::borrowed(&data, stride),
                width,
                1,
                3
            ));
            data[2 * stride + 4 * x] = 255;
        }
    }

    #[test]
    fn repeated_planar_bands_match_individual_row_pairs() {
        let (width, height) = (65usize, 23i32);
        let stride = width * 4 + 9;
        let mut pixels = vec![0u8; height as usize * stride];
        for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
            for (x, value) in row[..4 * width].iter_mut().enumerate() {
                *value = (x * 17 + (y % 6) * 31) as u8;
            }
            row[4 * width..].fill(y as u8);
        }
        // One band shares its lead pixel and top row with the cached band.
        pixels[15 * stride + 4 * width - 1] ^= 255;
        let src = PlaneRef::borrowed(&pixels, stride);
        let dsp = YuvDsp::new();
        for alpha in [true, false] {
            let mut full = Buffer::default();
            let mut pairs = Buffer::default();
            for buf in [&mut full, &mut pairs] {
                buf.alloc_planar(width as i32, height, true).unwrap();
            }
            argb_to_yuva(
                &dsp,
                full.frame_mut().planes_mut(),
                &src,
                alpha,
                width,
                2,
                height,
            );
            for row in (2..height).step_by(2) {
                argb_to_yuva(
                    &dsp,
                    pairs.frame_mut().planes_mut(),
                    &src,
                    alpha,
                    width,
                    row,
                    (row + 2).min(height),
                );
            }
            for p in 0..4 {
                let actual = full.frame();
                let expected = pairs.frame();
                for y in 0..actual.rows(p) {
                    assert_eq!(actual.row(p, y), expected.row(p, y));
                }
            }
        }
    }

    #[test]
    fn filtered_chroma_handles_edges_layouts_and_disjoint_bands() {
        for fast in [false, true] {
            let convert = if fast {
                yuv420_to_packed_fast
            } else {
                yuv420_to_packed_extra
            };

            let dsp = YuvDsp::new();
            let scalar = YuvDsp::scalar();

            for (w, h) in [
                (1usize, 1usize),
                (2, 1),
                (1, 2),
                (3, 3),
                (17, 19),
                (1025, 201),
            ] {
                let mut src = Buffer::default();

                src.alloc_planar(w as i32, h as i32, true).unwrap();
                for p in 0..4 {
                    let rows = if p == 1 || p == 2 { h.div_ceil(2) } else { h };

                    for y in 0..rows {
                        for (x, d) in
                            src.frame_mut().row(p, y as i32).iter_mut().enumerate()
                        {
                            *d = (x as u8)
                                .wrapping_mul(73)
                                .wrapping_add((y * 17 + p * 61) as u8);
                        }
                    }
                }
                let f = src.frame();
                let planes = YuvPlanes {
                    y: f.plane[0],
                    u: f.plane[1],
                    v: f.plane[2],
                    a: Some(f.plane[3]),
                };

                for (layout, format) in [
                    LAYOUT_ARGB,
                    LAYOUT_RGBA,
                    LAYOUT_BGRA,
                    LAYOUT_RGB,
                    LAYOUT_BGR,
                ]
                .into_iter()
                .zip([
                    Format::Argb,
                    Format::Rgba,
                    Format::Bgra,
                    Format::Rgb,
                    Format::Bgr,
                ]) {
                    let mut want = Buffer::default();
                    let mut got = Buffer::default();

                    want.alloc_packed(w as i32, h as i32, bpp(layout), format)
                        .unwrap();
                    got.alloc_packed(w as i32, h as i32, bpp(layout), format)
                        .unwrap();
                    convert(
                        &scalar,
                        layout,
                        &mut want.frame_mut().planes_mut()[0],
                        &planes,
                        w,
                        h,
                        0,
                        h,
                        1,
                    );
                    convert(
                        &dsp,
                        layout,
                        &mut got.frame_mut().planes_mut()[0],
                        &planes,
                        w,
                        h,
                        0,
                        h,
                        3,
                    );
                    for y in 0..h as i32 {
                        assert_eq!(
                            want.frame().row(0, y),
                            got.frame().row(0, y),
                            "{w}x{h} layout {layout} row {y}"
                        );
                    }
                    let step = if h < 20 { 1 } else { 53 };

                    for from in (0..h).step_by(step) {
                        convert(
                            &dsp,
                            layout,
                            &mut got.frame_mut().planes_mut()[0],
                            &planes,
                            w,
                            h,
                            from,
                            (from + step).min(h),
                            1,
                        );
                    }
                    for y in 0..h as i32 {
                        assert_eq!(
                            want.frame().row(0, y),
                            got.frame().row(0, y),
                            "split {w}x{h} layout {layout} row {y}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn splitting_the_row_range_gives_the_same_picture() {
        let dsp = YuvDsp::new();
        let (w, h) = (37usize, 11usize);
        let mut src = Buffer::default();

        src.alloc_planar(w as i32, h as i32, true).unwrap();
        for y in 0..h as i32 {
            src.frame_mut().row(3, y).fill(255);
            for (x, p) in src.frame_mut().row(0, y).iter_mut().enumerate() {
                *p = (x as u8).wrapping_mul(7).wrapping_add(y as u8);
            }
        }
        for y in 0..h.div_ceil(2) as i32 {
            src.frame_mut().row(1, y).fill(90);
            src.frame_mut().row(2, y).fill(200);
        }

        fn planes(b: &Buffer) -> YuvPlanes<'_> {
            let f = b.frame();

            YuvPlanes {
                y: f.plane[0],
                u: f.plane[1],
                v: f.plane[2],
                a: Some(f.plane[3]),
            }
        }

        let mut whole = Buffer::default();
        let mut split = Buffer::default();

        whole.alloc_argb(w as i32, h as i32).unwrap();
        split.alloc_argb(w as i32, h as i32).unwrap();

        let f = src.frame();

        yuv420_to_packed_rows(
            &dsp,
            LAYOUT_ARGB,
            &mut whole.frame_mut().planes_mut()[0],
            &planes(&src),
            w,
            h,
            0,
            h,
            1,
        );
        let _ = f;

        let mut at = 0;

        while at < h {
            let end = (at + 3).min(h);

            yuv420_to_packed_rows(
                &dsp,
                LAYOUT_ARGB,
                &mut split.frame_mut().planes_mut()[0],
                &planes(&src),
                w,
                h,
                at,
                end,
                1,
            );
            if end < h && end.is_multiple_of(2) {
                // Bilinear colour waits for the next row, but this row's alpha is ready.
                assert!(split
                    .frame()
                    .row(0, end as i32 - 1)
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[0] == 255));
            }
            at = end;
        }

        for y in 0..h as i32 {
            assert_eq!(whole.frame().row(0, y), split.frame().row(0, y), "row {y}");
        }
    }

    #[test]
    fn bands_write_exactly_what_one_pass_writes() {
        let dsp = YuvDsp::new();
        /* Wide enough that the width-aware floor actually cuts bands; the
         * assertion below fails loudly rather than quietly testing nothing if
         * that stops being true. */
        let (w, h) = (1024usize, 400usize);

        assert!(
            crate::task::pieces(h, min_band_rows(w), MAX_BANDS) > 1,
            "this size no longer splits, so the test proves nothing"
        );
        let mut src = Buffer::default();

        src.alloc_planar(w as i32, h as i32, true).unwrap();
        for y in 0..h as i32 {
            for (x, p) in src.frame_mut().row(0, y).iter_mut().enumerate() {
                *p = (x as u8).wrapping_mul(13).wrapping_add(y as u8);
            }
        }
        for y in 0..h.div_ceil(2) as i32 {
            for (x, p) in src.frame_mut().row(1, y).iter_mut().enumerate() {
                *p = (x as u8).wrapping_mul(3).wrapping_add(y as u8);
            }
            src.frame_mut().row(2, y).fill(200);
        }

        fn planes(b: &Buffer) -> YuvPlanes<'_> {
            let f = b.frame();

            YuvPlanes {
                y: f.plane[0],
                u: f.plane[1],
                v: f.plane[2],
                a: None,
            }
        }

        /* Every start parity, so a band that has to move to the next odd row
         * is covered alongside one that does not. */
        for start in [0usize, 1, 2, 99, 100] {
            let mut whole = Buffer::default();

            whole.alloc_argb(w as i32, h as i32).unwrap();
            yuv420_to_packed_rows(
                &dsp,
                LAYOUT_ARGB,
                &mut whole.frame_mut().planes_mut()[0],
                &planes(&src),
                w,
                h,
                start,
                h,
                1,
            );

            for threads in [2usize, 3, 5, 8] {
                let mut banded = Buffer::default();

                banded.alloc_argb(w as i32, h as i32).unwrap();
                yuv420_to_packed_rows(
                    &dsp,
                    LAYOUT_ARGB,
                    &mut banded.frame_mut().planes_mut()[0],
                    &planes(&src),
                    w,
                    h,
                    start,
                    h,
                    threads,
                );
                for y in first_row(start) as i32..h as i32 {
                    assert_eq!(
                        whole.frame().row(0, y),
                        banded.frame().row(0, y),
                        "row {y} from {start} at {threads} threads"
                    );
                }
            }
        }
    }

    #[test]
    fn a_band_is_measured_in_pixels_rather_than_rows() {
        /* An animation's sub-frame is narrow, so its rows are cheap however
         * many of them there are; splitting it costs a spawn and returns less
         * than the spawn. A wide frame of the same height is worth cutting. */
        assert_eq!(crate::task::pieces(364, min_band_rows(219), MAX_BANDS), 1);
        assert_eq!(crate::task::pieces(400, min_band_rows(1024), MAX_BANDS), 3);
        assert_eq!(crate::task::pieces(2048, min_band_rows(2048), MAX_BANDS), 3);
        assert_eq!(crate::task::pieces(600, min_band_rows(600), MAX_BANDS), 3);
        /* Never below the row floor, however wide. */
        assert!(min_band_rows(usize::MAX) >= MIN_BAND_ROWS);
    }

    #[test]
    fn a_flat_picture_survives_the_round_trip_to_planar() {
        let dsp = YuvDsp::new();
        let mut argb = Buffer::default();

        argb.alloc_argb(8, 4).unwrap();
        for y in 0..4 {
            for px in argb.frame_mut().row(0, y).as_chunks_mut::<4>().0 {
                px.copy_from_slice(&[255, 128, 128, 128]);
            }
        }

        let mut planar = Buffer::default();

        planar.alloc_planar(8, 4, true).unwrap();

        let src = argb.frame().plane[0];

        argb_to_yuva(&dsp, planar.frame_mut().planes_mut(), &src, true, 8, 0, 4);
        assert_eq!(planar.frame().row(3, 0), [255; 8]);
        for &u in planar.frame().row(1, 0) {
            assert!(u.abs_diff(128) <= 1);
        }

        let mut back = Buffer::default();

        back.alloc_packed(8, 4, 4, Format::Argb).unwrap();

        let f = planar.frame();
        let planes = YuvPlanes {
            y: f.plane[0],
            u: f.plane[1],
            v: f.plane[2],
            a: Some(f.plane[3]),
        };

        yuv420_to_packed_rows(
            &dsp,
            LAYOUT_ARGB,
            &mut back.frame_mut().planes_mut()[0],
            &planes,
            8,
            4,
            0,
            4,
            1,
        );
        for px in back.frame().row(0, 0).as_chunks::<4>().0 {
            assert_eq!(px[0], 255);
            for &c in &px[1..] {
                assert!(c.abs_diff(128) <= 2, "{c}");
            }
        }
    }

    #[test]
    fn a_two_byte_conversion_through_strips_packs_what_the_whole_argb_would() {
        let dsp = YuvDsp::new();
        let (w, h) = (1024usize, 200usize);

        assert!(
            crate::task::pieces(h, min_band_rows(w), MAX_BANDS) > 1,
            "this size no longer splits, so the test proves nothing"
        );

        for sampling in [
            Sampling::Full,
            Sampling::Simple,
            Sampling::Fancy,
            Sampling::ExtraFancy,
            Sampling::FastFancy,
        ] {
            let mut src = Buffer::default();

            src.alloc_planar(w as i32, h as i32, sampling != Sampling::Full)
                .unwrap();
            for p in 0..4 {
                let rows = if p == 1 || p == 2 {
                    if sampling == Sampling::Full {
                        h
                    } else {
                        h.div_ceil(2)
                    }
                } else {
                    h
                };

                for y in 0..rows as i32 {
                    for (x, v) in src.frame_mut().row(p, y).iter_mut().enumerate() {
                        *v = (x as u8)
                            .wrapping_mul(7 + p as u8)
                            .wrapping_add((y as u8).wrapping_mul(3));
                    }
                }
            }

            let f = src.frame();
            let planes = YuvPlanes {
                y: f.plane[0],
                u: f.plane[1],
                v: f.plane[2],
                a: Some(f.plane[3]),
            };
            let pack = dsp.pack_rgba4444;
            let premultiply = Some(dsp.premultiply_row_4444);

            let mut argb = Buffer::default();
            let mut want = Buffer::default();

            argb.alloc_argb(w as i32, h as i32).unwrap();
            want.alloc_packed(w as i32, h as i32, 2, Format::Rgba4444Pre)
                .unwrap();
            {
                let mut view = argb.frame_mut();
                let plane = &mut view.planes_mut()[0];

                match sampling {
                    Sampling::ExtraFancy => {
                        yuv420_to_packed_extra(
                            &dsp,
                            LAYOUT_ARGB,
                            plane,
                            &planes,
                            w,
                            h,
                            0,
                            h,
                            1,
                        );
                    }
                    Sampling::FastFancy => {
                        yuv420_to_packed_fast(
                            &dsp,
                            LAYOUT_ARGB,
                            plane,
                            &planes,
                            w,
                            h,
                            0,
                            h,
                            1,
                        );
                    }
                    Sampling::Full => {
                        yuv444_to_packed(&dsp, LAYOUT_ARGB, plane, &planes, w, 0, h, 1);
                    }
                    Sampling::Simple => yuv420_to_packed_simple(
                        &dsp,
                        LAYOUT_ARGB,
                        plane,
                        &planes,
                        w,
                        0,
                        h,
                        1,
                    ),
                    Sampling::Fancy => {
                        yuv420_to_packed_rows(
                            &dsp,
                            LAYOUT_ARGB,
                            plane,
                            &planes,
                            w,
                            h,
                            0,
                            h,
                            1,
                        );
                    }
                }
            }
            for y in 0..h as i32 {
                let mut view = want.frame_mut();
                let row = view.row(0, y);

                pack(row, argb.frame().row(0, y));
                (dsp.premultiply_row_4444)(row);
            }

            for (threads, step) in [(1usize, h), (3, h), (1, 3), (3, 7), (2, 1)] {
                let mut got = Buffer::default();

                got.alloc_packed(w as i32, h as i32, 2, Format::Rgba4444Pre)
                    .unwrap();

                let mut at = 0;

                while at < h {
                    let end = (at + step).min(h);
                    let from = yuv_to_packed_2byte(
                        &dsp,
                        &mut got.frame_mut().planes_mut()[0],
                        &planes,
                        w,
                        h,
                        at,
                        end,
                        sampling,
                        pack,
                        premultiply,
                        threads,
                    );

                    assert!(from <= at && at <= from + 1, "row {at} reported {from}");
                    at = end;
                }
                for y in 0..h as i32 {
                    assert_eq!(
                        want.frame().row(0, y),
                        got.frame().row(0, y),
                        "row {y}, {threads} threads, step {step}"
                    );
                }
            }
        }
    }
}
