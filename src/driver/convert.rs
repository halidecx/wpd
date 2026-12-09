use super::ANIM_SUBFRAME;
use crate::convert::{Sampling, YuvPlanes};
use crate::dsp::rescale::RescaleDsp;
use crate::dsp::yuv::{RowFn, YuvDsp, LAYOUT_ARGB};
use crate::error::{Error, Result};
use crate::image::{self, ceil_rshift, Crop, Format};
use crate::options::Options;
use crate::picture::{Buffer, Frame, PlaneMut, PlaneRef};
use crate::rescale::{
    rescale_plane, rescale_plane_weighted, PlaneRows, Scratch, Scratches,
};

pub fn format_is_packed(format: i32) -> bool {
    Format::from_raw(format).is_some_and(Format::is_packed)
}

pub fn format_bpp(format: i32) -> usize {
    Format::from_raw(format).map_or(4, Format::bpp)
}

pub fn format_is_premultiplied(format: i32) -> bool {
    Format::from_raw(format).is_some_and(Format::is_premultiplied)
}

pub fn format_valid(format: i32) -> bool {
    Format::from_raw(format).is_some()
}

pub fn format_planes(format: i32) -> usize {
    Format::from_raw(format).map_or(1, Format::nb_components)
}

pub fn format_plane_dims(format: i32, p: usize, w: i32, h: i32) -> (usize, usize) {
    if format_planes(format) == 1 {
        return (w.max(0) as usize * format_bpp(format), h.max(0) as usize);
    }
    let shift = image::plane_shift(p);

    (
        ceil_rshift(w, shift).max(0) as usize,
        ceil_rshift(h, shift).max(0) as usize,
    )
}

pub fn format_layout(format: i32) -> usize {
    Format::from_raw(format).map_or(LAYOUT_ARGB, Format::layout)
}

pub fn format_packer(dsp: &YuvDsp, format: i32) -> Option<RowFn> {
    dsp.packer(Format::from_raw(format)?)
}

pub fn format_premultiplier_4444(dsp: &YuvDsp, format: i32) -> fn(&mut [u8]) {
    dsp.premultiplier_4444(Format::from_raw(format).unwrap_or(Format::Argb))
}

pub fn premultiply_after_pack(animation: bool, anim_mode: i32) -> bool {
    !animation || anim_mode == ANIM_SUBFRAME
}

pub fn scaled_size(
    options: &Options,
    src_width: i32,
    src_height: i32,
) -> Result<(i32, i32)> {
    let (w, h) = options.scale.unwrap_or((0, 0));

    let (w, h) =
        image::scaled_size(w, h, src_width, src_height).map_err(|_| Error::TooLarge)?;

    if !options.fits(w, h) {
        return Err(Error::TooLarge);
    }
    Ok((w, h))
}

pub(super) fn crop_rect(
    options: &Options,
    w: i32,
    h: i32,
    packed: bool,
) -> Result<Crop> {
    let (left, top, width, height) = options.crop_or(w, h);
    let mut crop = Crop {
        left,
        top,
        width,
        height,
    };
    (crop.left, crop.top) =
        image::crop_origin(&crop, w, h, packed).map_err(|_| Error::InvalidArgument)?;
    Ok(crop)
}

pub fn crop_image<'a>(options: &Options, src: Frame<'a>) -> Result<Frame<'a>> {
    if options.crop.is_none() {
        return Ok(src);
    }
    let crop = crop_rect(options, src.width, src.height, src.format.is_packed())?;
    src.window(crop.left, crop.top, crop.width, crop.height)
}

/// One plane's share of a rescale. The rescaler accumulates down the rows and
/// along x, so neither axis can be cut without reproducing that state; planes
/// carry nothing between them, so they are the axis that is free.
struct PlaneScale<'p, 'f> {
    dst: &'p mut PlaneMut<'f>,
    scratch: &'p mut Scratch,
    src: PlaneRef<'f>,
    alpha: Option<PlaneRef<'f>>,
    dst_size: (i32, i32),
    src_size: (i32, i32),
    weighted: bool,
    bpp: usize,
}

fn scale_plane(dsp: &YuvDsp, rdsp: &RescaleDsp, p: &mut PlaneScale<'_, '_>) {
    let (dw, dh) = p.dst_size;
    let (sw, sh) = p.src_size;

    if p.weighted {
        rescale_plane_weighted(
            dsp,
            rdsp,
            p.scratch,
            p.dst,
            dw,
            dh,
            &p.src,
            p.alpha.as_ref(),
            sw,
            sh,
            p.bpp,
        );
    } else {
        rescale_plane(
            rdsp,
            p.scratch.work_mut(),
            p.dst,
            dw,
            dh,
            &p.src,
            sw,
            sh,
            p.bpp,
        );
    }
}

/// The least rescaling worth putting on a thread of its own, in source pixels.
/// The rescaler walks every source row at roughly 0.2ns a pixel, so below this
/// the spawns cost more than the planes they take away: a 35x67 frame scaled
/// down measures 1.69x faster for not splitting, and 480x310 upwards is
/// unchanged. Counting the source rather than the target is what keeps a large
/// image taken down to a thumbnail on threads of its own.
const MIN_RESCALE_PIXELS: usize = 96 * 1024;

#[allow(clippy::too_many_arguments)]
fn scale_image(
    dsp: &YuvDsp,
    rdsp: &RescaleDsp,
    scratch: &mut Scratches,
    dst: &mut Buffer,
    src: &Frame<'_>,
    width: i32,
    height: i32,
    chroma_full: bool,
    weight_luma: bool,
    threads: usize,
) -> Result<()> {
    let format = src.format;
    let packed = format.is_packed();
    let bpp = if packed { format.bpp() } else { 1 };
    let premult = packed && format == Format::Argb && !src.premultiplied;
    let alloc = if packed {
        dst.alloc_packed(width, height, bpp, format)
    } else {
        dst.alloc_planar(width, height, !chroma_full)
    };

    alloc?;
    dst.format = Some(format);
    dst.chroma_full = !packed && chroma_full;

    let nb = format.nb_components();
    let mut out = dst.frame_mut();
    let mut work = Vec::with_capacity(nb);

    for (p, (plane, one)) in out.planes_mut()[..nb]
        .iter_mut()
        .zip(scratch[..nb].iter_mut())
        .enumerate()
    {
        let chroma = p == 1 || p == 2;
        let shift = u32::from(chroma && !chroma_full);
        let (sw, sh) = if packed {
            (src.width, src.height)
        } else {
            (
                ceil_rshift(src.width, u32::from(chroma && !src.chroma_full)),
                ceil_rshift(src.height, u32::from(chroma && !src.chroma_full)),
            )
        };
        let weighted = premult || (weight_luma && p == 0);
        let dst_size = (ceil_rshift(width, shift), ceil_rshift(height, shift));

        /* Each plane accumulates over its own width, so a subsampled one asks
         * for half of what the luma does rather than being grown to match it.
         */
        one.grow(dst_size.0, sw, bpp).map_err(|_| Error::TooLarge)?;

        work.push(PlaneScale {
            dst: plane,
            scratch: one,
            src: src.plane[p],
            alpha: (!premult).then_some(src.plane[3]),
            dst_size,
            src_size: (sw, sh),
            weighted,
            bpp,
        });
    }

    /* A packed image is one plane, so it is done here rather than paying for
     * a scope it cannot fill, and a small one is scaled here whatever its
     * plane count. */
    let threads = crate::task::pieces(
        (src.width as usize).saturating_mul(src.height as usize),
        MIN_RESCALE_PIXELS,
        threads,
    );

    crate::task::for_each(threads, &mut work, |p| scale_plane(dsp, rdsp, p));

    if premult {
        for y in 0..height {
            (dsp.premultiply_argb_row)(out.row(0, y), true);
        }
    } else if weight_luma {
        for y in 0..height {
            let (luma, alpha) = out.row_pair(0, 3, y);

            (dsp.multiply_row)(luma, alpha, true);
        }
    }

    if !packed && format.nb_components() < 4 {
        dst.drop_plane(3);
        dst.format = Some(Format::Yuv420p);
    }
    dst.premultiplied = src.premultiplied;
    Ok(())
}

/// Scale and consume matching Y, U and V rows together. Only the packed
/// result needs a full frame of storage on the single-thread path.
#[allow(clippy::too_many_arguments)]
pub(super) fn scale_to_packed(
    dsp: &YuvDsp,
    rdsp: &RescaleDsp,
    scratch: &mut Scratches,
    dst: &mut PlaneMut<'_>,
    view: &Frame<'_>,
    output: (i32, i32),
    target: Format,
    flip: bool,
) -> Result<()> {
    let (width, height) = output;
    let input = (view.width, view.height);
    let sub = u32::from(!view.chroma_full);
    let chroma = (ceil_rshift(view.width, sub), ceil_rshift(view.height, sub));
    let [ys, us, vs, alphas] = scratch;
    let mut y = PlaneRows::new(rdsp, ys, view.plane[0], input, output)?;
    let mut u = PlaneRows::new(rdsp, us, view.plane[1], chroma, output)?;
    let mut v = PlaneRows::new(rdsp, vs, view.plane[2], chroma, output)?;
    let layout = target.layout();
    let mut alpha = if let Some(dispatch) = dsp
        .alpha_dispatcher(layout)
        .filter(|_| view.format.nb_components() == 4)
    {
        Some((
            dispatch,
            PlaneRows::new(rdsp, alphas, view.plane[3], input, output)?,
        ))
    } else {
        None
    };
    let convert = dsp.yuv444_row[layout];
    for j in 0..height {
        let at = if flip { height - 1 - j } else { j };
        let row = dst.row_mut(at, 0, width as usize * target.bpp());
        convert(row, y.next(), u.next(), v.next());
        if let Some((dispatch, plane)) = &mut alpha {
            dispatch(row, plane.next());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn transform_image<'a>(
    dsp: &YuvDsp,
    rdsp: &RescaleDsp,
    options: &Options,
    scratch: &mut Scratches,
    scaled: &'a mut Buffer,
    src: Frame<'a>,
    format: i32,
    threads: usize,
) -> Result<Frame<'a>> {
    let view = crop_image(options, src)?;

    if options.scale.is_none() {
        return Ok(view);
    }

    let planar = !src.format.is_packed();
    let target_packed = format_is_packed(format);
    /* libwebp point-converts full-resolution chroma for packed output. */
    let chroma_full = planar && target_packed;
    let weight_luma = planar
        && !target_packed
        && Format::from_raw(format) != Some(Format::Yuv420p)
        && src.format.nb_components() == 4;
    let (width, height) = scaled_size(options, view.width, view.height)?;

    if let Some(target) =
        Format::from_raw(format).filter(|f| f.bpp() >= 3 && !f.is_premultiplied())
    {
        if chroma_full && threads == 1 {
            scaled.alloc_packed(width, height, target.bpp(), target)?;
            scaled.premultiplied = view.premultiplied;
            scale_to_packed(
                dsp,
                rdsp,
                scratch,
                &mut scaled.frame_mut().planes_mut()[0],
                &view,
                (width, height),
                target,
                false,
            )?;
            return Ok(scaled.frame());
        }
    }
    scale_image(
        dsp,
        rdsp,
        scratch,
        scaled,
        &view,
        width,
        height,
        chroma_full,
        weight_luma,
        threads,
    )?;
    Ok(scaled.frame())
}

pub fn yuv_planes<'a>(src: &Frame<'a>) -> YuvPlanes<'a> {
    YuvPlanes {
        y: src.plane[0],
        u: src.plane[1],
        v: src.plane[2],
        a: (src.format.nb_components() == 4).then_some(src.plane[3]),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn convert_to_packed(
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    format: i32,
    sampling: Sampling,
    premultiply_packed: bool,
    threads: usize,
) -> Result<()> {
    let target = Format::from_raw(format).unwrap_or(Format::Argb);

    if target.bpp() == 2 {
        return convert_to_packed_2byte(
            dsp,
            dst,
            src,
            format,
            sampling,
            premultiply_packed,
            threads,
        );
    }

    let (width, height) = (src.width, src.height);

    dst.alloc_packed(width, height, target.bpp(), target)?;

    convert_yuv_into(
        dsp,
        &mut dst.frame_mut().planes_mut()[0],
        src,
        target,
        sampling,
        threads,
    );
    Ok(())
}

pub(super) fn convert_yuv_into(
    dsp: &YuvDsp,
    plane: &mut PlaneMut<'_>,
    src: &Frame<'_>,
    format: Format,
    sampling: Sampling,
    threads: usize,
) {
    let layout = format.layout();
    let (width, height) = (src.width, src.height);
    let planes = yuv_planes(src);
    let (w, h) = (width as usize, height as usize);

    if src.chroma_full {
        crate::convert::yuv444_to_packed(dsp, layout, plane, &planes, w, 0, h, threads);
        return;
    }
    if sampling == Sampling::Simple {
        crate::convert::yuv420_to_packed_simple(
            dsp, layout, plane, &planes, w, 0, h, threads,
        );
    } else if sampling == Sampling::ExtraFancy {
        crate::convert::yuv420_to_packed_extra(
            dsp, layout, plane, &planes, w, h, 0, h, threads,
        );
    } else if sampling == Sampling::FastFancy {
        crate::convert::yuv420_to_packed_fast(
            dsp, layout, plane, &planes, w, h, 0, h, threads,
        );
    } else {
        crate::convert::yuv420_to_packed_rows(
            dsp, layout, plane, &planes, w, h, 0, h, threads,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn convert_to_packed_2byte(
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    format: i32,
    sampling: Sampling,
    premultiply_packed: bool,
    threads: usize,
) -> Result<()> {
    let target = Format::from_raw(format).unwrap_or(Format::Argb);
    let Some(pack) = format_packer(dsp, format) else {
        return Err(Error::Unsupported);
    };
    let premultiply = (format_is_premultiplied(format) && premultiply_packed)
        .then(|| format_premultiplier_4444(dsp, format));

    dst.alloc_packed(src.width, src.height, 2, target)?;

    let mut out = dst.frame_mut();

    if src.format == Format::Argb {
        out.map_packed_rows(src, 0..src.height, |row, pixels| {
            pack(row, pixels);
            if let Some(premultiply) = premultiply {
                premultiply(row);
            }
        });
        return Ok(());
    }

    let sampling = if src.chroma_full {
        Sampling::Full
    } else {
        sampling
    };
    let planes = yuv_planes(src);

    crate::convert::yuv_to_packed_2byte(
        dsp,
        &mut out.planes_mut()[0],
        &planes,
        src.width as usize,
        src.height as usize,
        0,
        src.height as usize,
        sampling,
        pack,
        premultiply,
        threads,
    );
    Ok(())
}

pub fn convert_to_argb(
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    sampling: Sampling,
    threads: usize,
) -> Result<()> {
    convert_to_packed(dsp, dst, src, Format::Argb as i32, sampling, false, threads)
}

pub fn ensure_yuva_rows(
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    want_alpha: bool,
    row_start: i32,
    row_end: i32,
) -> Result<()> {
    let (width, height) = (src.width, src.height);

    if row_start == 0 {
        dst.alloc_planar(width, height, true)?;
    }

    let mut out = dst.frame_mut();
    let w = width as usize;

    if src.format == Format::Argb {
        let want_alpha = want_alpha
            && !crate::convert::argb_rows_opaque(&src.plane[0], w, row_start, row_end);
        crate::convert::argb_to_yuva(
            dsp,
            out.planes_mut(),
            &src.plane[0],
            want_alpha,
            w,
            row_start,
            row_end,
        );
        if !want_alpha {
            for y in row_start..row_end {
                out.row(3, y).fill(255);
            }
        }
        return Ok(());
    }

    let opaque = src.format == Format::Yuv420p;

    for p in 0..4 {
        let shift = image::plane_shift(p);
        for y in (row_start >> shift)..ceil_rshift(row_end, shift) {
            if p == 3 && opaque {
                out.row(3, y).fill(255);
            } else if shift != 0 && src.chroma_full {
                let top = src.row(p, 2 * y);
                let bottom = src.row(p, (2 * y + 1).min(height - 1));
                for (x, dst) in out.row(p, y).iter_mut().enumerate() {
                    let left = 2 * x;
                    let right = (left + 1).min(width as usize - 1);
                    *dst = ((u16::from(top[left])
                        + u16::from(top[right])
                        + u16::from(bottom[left])
                        + u16::from(bottom[right])
                        + 2)
                        / 4) as u8;
                }
            } else {
                out.row(p, y).copy_from_slice(src.row(p, y));
            }
        }
    }
    Ok(())
}

pub fn ensure_yuva(
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    want_alpha: bool,
) -> Result<()> {
    let height = src.height;

    ensure_yuva_rows(dsp, dst, src, want_alpha, 0, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_planar_output_keeps_its_planes() {
        let mut src = Buffer::default();
        src.alloc_planar(11, 7, true).unwrap();
        for target in [Format::Yuv420p, Format::Yuva420p] {
            let mut scaled = Buffer::default();
            let options = Options {
                scale: Some((19, 13)),
                ..Options::default()
            };
            let view = transform_image(
                &YuvDsp::default(),
                &RescaleDsp::default(),
                &options,
                &mut Scratches::default(),
                &mut scaled,
                src.frame(),
                target as i32,
                1,
            )
            .unwrap();
            assert!(!view.chroma_full);
            for p in 0..target.nb_components() {
                assert_eq!(view.row(p, view.rows(p) - 1).len(), view.row_len(p));
            }
        }
    }

    #[test]
    fn streamed_scaling_matches_scaling_the_planes_first() {
        let dsp = YuvDsp::default();
        let rdsp = RescaleDsp::default();
        let mut scratch = Scratches::default();
        let (mut src, mut planes, mut expected, mut packed) = (
            Buffer::default(),
            Buffer::default(),
            Buffer::default(),
            Buffer::default(),
        );
        for (sw, sh, dw, dh) in [
            (1, 1, 23, 13),
            (17, 1, 31, 9),
            (17, 9, 1, 1),
            (17, 9, 31, 23),
            (33, 7, 11, 32),
            (7, 21, 32, 5),
        ] {
            for subsample in [false, true] {
                src.alloc_planar(sw, sh, subsample).unwrap();
                for p in 0..4 {
                    let mut view = src.frame_mut();
                    for y in 0..view.rows(p) {
                        for (x, v) in view.row(p, y).iter_mut().enumerate() {
                            *v = (x * 17 + (y / 3) as usize * 31 + p * 47) as u8;
                        }
                    }
                }
                for fmt in [Format::Yuv420p, Format::Yuva420p] {
                    src.format = Some(fmt);
                    scale_image(
                        &dsp,
                        &rdsp,
                        &mut scratch,
                        &mut planes,
                        &src.frame(),
                        dw,
                        dh,
                        true,
                        false,
                        1,
                    )
                    .unwrap();
                    for target in [Format::Rgba, Format::Bgr] {
                        convert_to_packed(
                            &dsp,
                            &mut expected,
                            &planes.frame(),
                            target as i32,
                            Sampling::Full,
                            false,
                            1,
                        )
                        .unwrap();
                        packed.alloc_packed(dw, dh, target.bpp(), target).unwrap();
                        scale_to_packed(
                            &dsp,
                            &rdsp,
                            &mut scratch,
                            &mut packed.frame_mut().planes_mut()[0],
                            &src.frame(),
                            (dw, dh),
                            target,
                            false,
                        )
                        .unwrap();
                        for y in 0..dh {
                            assert_eq!(packed.frame().row(0,y),expected.frame().row(0,y),"{sw}x{sh} to {dw}x{dh}, {fmt:?} to {target:?}, row {y}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn full_chroma_is_preserved_by_scaling_and_averaged_for_planar_output() {
        let dsp = YuvDsp::default();
        let mut src = Buffer::default();
        let mut scaled = Buffer::default();
        let mut planar = Buffer::default();
        let mut scratch = Scratches::default();

        src.alloc_planar(3, 3, false).unwrap();
        for p in 0..4 {
            for y in 0..3 {
                src.frame_mut().row(p, y).copy_from_slice(&[
                    (10 * y) as u8,
                    (10 * y + 2) as u8,
                    (10 * y + 4) as u8,
                ]);
            }
        }
        scale_image(
            &dsp,
            &RescaleDsp::default(),
            &mut scratch,
            &mut scaled,
            &src.frame(),
            3,
            3,
            true,
            false,
            1,
        )
        .unwrap();
        for p in 0..4 {
            for y in 0..3 {
                assert_eq!(scaled.frame().row(p, y), src.frame().row(p, y));
            }
        }
        ensure_yuva(&dsp, &mut planar, &src.frame(), true).unwrap();
        for p in [1, 2] {
            assert_eq!(planar.frame().row(p, 0), &[6, 9]);
            assert_eq!(planar.frame().row(p, 1), &[21, 24]);
        }
    }
}
