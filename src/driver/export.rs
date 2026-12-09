use crate::container::{ANMF_FLAG_DISPOSE, ANMF_FLAG_NO_BLEND};
use crate::dsp::yuv::LAYOUT_ARGB;
use crate::image::Format;

use super::convert::{
    convert_to_packed, ensure_yuva, ensure_yuva_rows, format_bpp, format_is_packed,
    format_layout, format_packer, format_planes, format_premultiplier_4444,
    premultiply_after_pack, transform_image, yuv_planes,
};
use crate::convert::Sampling;
use crate::dsp::rescale::RescaleDsp;
use crate::dsp::yuv::{RowFn, YuvDsp};
use crate::error::{Error, Result};
use crate::handout::{Handout, Pixels, RowSink};
use crate::options::{Options, UvMode};
use crate::picture::{Buffer, Frame};
use crate::rescale::Scratches;
use std::ops::Range;

pub struct ExportSettings {
    pub out_format: i32,
    pub premultiply: bool,
    pub animation: bool,
    pub anim_mode: i32,
    pub duration: i32,
    pub pos_x: i32,
    pub pos_y: i32,
    pub anmf_flags: u8,
    pub has_alpha: bool,
    pub timestamp: i64,
    pub threads: usize,
}

pub struct ExportTargets<'a> {
    pub dsp: &'a YuvDsp,
    pub rdsp: &'a RescaleDsp,
    pub options: &'a Options,
    pub rescale: &'a mut Scratches,
    pub transformed: &'a mut Buffer,
    pub output: &'a mut Buffer,
    pub ext: Option<&'a mut (dyn RowSink + 'static)>,
}

pub struct RowTargets<'a> {
    pub dsp: &'a YuvDsp,
    pub options: &'a Options,
    pub output: &'a mut Buffer,
    pub converted: &'a mut Buffer,
    pub ext: Option<&'a mut (dyn RowSink + 'static)>,
    pub converted_rows: &'a mut i32,
    pub converted_format: &'a mut Option<i32>,
}

pub(crate) fn export_frame(
    set: &ExportSettings,
    img: &Frame<'_>,
    format: i32,
    out: &mut Handout<'_>,
) {
    let flags = set.anmf_flags;

    out.pixels = Pixels::None;
    out.format = Format::from_raw(format).unwrap_or(Format::Argb);
    out.width = img.width;
    out.height = img.height;
    out.duration = set.duration;
    out.timestamp = set.timestamp;
    out.pos_x = set.pos_x;
    out.pos_y = set.pos_y;
    out.dispose_to_background = flags & ANMF_FLAG_DISPOSE != 0;
    out.no_blend = flags & ANMF_FLAG_NO_BLEND != 0;
    out.has_alpha = set.has_alpha;
}

pub(crate) fn export_own<'a>(
    set: &ExportSettings,
    img: Frame<'a>,
    format: i32,
    out: &mut Handout<'a>,
) {
    export_frame(set, &img, format, out);
    out.pixels = Pixels::Own(img);
}

#[allow(clippy::too_many_arguments)]
fn export_external_rows(
    set: &ExportSettings,
    dsp: &YuvDsp,
    ext: &mut dyn RowSink,
    img: &Frame<'_>,
    format: i32,
    out: &mut Handout<'_>,
    row_start: i32,
    row_end: i32,
) -> Result<()> {
    let row = img.width as usize * format_bpp(format);
    let pack = if img.format as i32 == format {
        None
    } else {
        format_packer(dsp, format)
    };

    if pack.is_none() && img.format.bpp() != format_bpp(format) {
        return Err(Error::Unsupported);
    }
    if !ext.fits(0, row, img.height) {
        return Err(Error::BufferTooSmall);
    }

    for y in row_start..row_end {
        let dst = ext.row(0, y, row);

        match pack {
            Some(pack) => pack(dst, img.row(0, y)),
            None => dst.copy_from_slice(img.row(0, y)),
        }
    }

    export_frame(set, img, format, out);
    out.pixels = Pixels::Sink;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn export_external_planar_rows(
    set: &ExportSettings,
    ext: &mut dyn RowSink,
    img: &Frame<'_>,
    format: i32,
    out: &mut Handout<'_>,
    row_start: i32,
    row_end: i32,
) -> Result<()> {
    // External planar formats describe 4:2:0 planes; full chroma must first
    // be converted to that layout.
    if img.chroma_full {
        return Err(Error::Unsupported);
    }
    let planes = format_planes(format);

    for p in 0..planes {
        let shift = crate::image::plane_shift(p);
        let w = crate::image::ceil_rshift(img.width, shift) as usize;
        let h = crate::image::ceil_rshift(img.height, shift);

        if !ext.fits(p, w, h) {
            return Err(Error::BufferTooSmall);
        }
    }

    for p in 0..planes {
        let shift = crate::image::plane_shift(p);
        let w = crate::image::ceil_rshift(img.width, shift) as usize;
        let y0 = row_start >> shift;
        let h = crate::image::ceil_rshift(row_end, shift);

        for y in y0..h {
            ext.row(p, y, w).copy_from_slice(&img.row(p, y)[..w]);
        }
    }

    export_frame(set, img, format, out);
    out.pixels = Pixels::Sink;
    Ok(())
}

fn export_external_planar(
    set: &ExportSettings,
    ext: &mut dyn RowSink,
    img: &Frame<'_>,
    format: i32,
    out: &mut Handout<'_>,
) -> Result<()> {
    let height = img.height;

    export_external_planar_rows(set, ext, img, format, out, 0, height)
}

// Premultiply while the freshly packed row is still in cache.
fn pack_rows(
    set: &ExportSettings,
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    pack: Option<RowFn>,
    rows: Range<i32>,
) {
    let mut view = dst.frame_mut();
    let packed = format_premultiplier_4444(dsp, set.out_format);

    view.map_packed_rows(src, rows, |row, pixels| {
        match pack {
            Some(pack) => pack(row, pixels),
            None => row.copy_from_slice(pixels),
        }
        if set.premultiply && !set.animation {
            premultiply_row(dsp, row, set.out_format, packed);
        }
    });
}

fn premultiply_row(dsp: &YuvDsp, row: &mut [u8], format: i32, packed: fn(&mut [u8])) {
    if format_bpp(format) == 2 {
        packed(row);
    } else {
        (dsp.premultiply_row)(row, format_layout(format) == LAYOUT_ARGB);
    }
}

fn premultiply_rows(dsp: &YuvDsp, dst: &mut Buffer, format: i32, rows: Range<i32>) {
    let packed = format_premultiplier_4444(dsp, format);
    let mut view = dst.frame_mut();

    for y in rows {
        premultiply_row(dsp, view.row(0, y), format, packed);
    }
}

enum Route {
    AsIs,
    Upsample,
    Pack(RowFn),
    Relabel,
    Copy,
}

#[derive(Clone, Copy)]
pub(super) struct PackedLayout {
    pub len: usize,
    pub stride: usize,
}

impl PackedLayout {
    fn check(self, options: &Options, width: i32, height: i32) -> Result<(i32, i32)> {
        let (w, h) = if options.scale.is_some() {
            super::convert::scaled_size(options, width, height)?
        } else {
            (width, height)
        };
        let row = w as usize * 4;
        let span = (h as usize - 1)
            .checked_mul(self.stride)
            .and_then(|n| n.checked_add(row));
        if self.stride < row || span.is_none_or(|n| n > self.len) {
            return Err(Error::BufferTooSmall);
        }
        Ok((w, h))
    }

    pub(super) fn check_frame(
        self,
        options: &Options,
        w: i32,
        h: i32,
        packed: bool,
    ) -> Result<()> {
        let crop = super::convert::crop_rect(options, w, h, packed)?;
        self.check(options, crop.width, crop.height)?;
        Ok(())
    }
}

/// Write the complete packed picture directly to the caller's plane. The
/// codec and animation canvas keep their native working storage.
pub(super) fn export_into<'d>(
    set: &ExportSettings,
    t: ExportTargets<'_>,
    src: Frame<'_>,
    format: Format,
    dst: &'d mut [u8],
    stride: usize,
) -> Result<Handout<'d>> {
    use super::convert::{convert_yuv_into, crop_image, scale_to_packed};
    use crate::picture::PlaneMut;

    let view = crop_image(t.options, src)?;
    let layout = PackedLayout {
        len: dst.len(),
        stride,
    };
    let (width, height) = layout.check(t.options, view.width, view.height)?;
    let row = width as usize * format.bpp();
    let mut plane = PlaneMut::borrowed(dst, stride);
    if !view.format.is_packed() && t.options.scale.is_some() {
        scale_to_packed(
            t.dsp,
            t.rdsp,
            t.rescale,
            &mut plane,
            &view,
            (width, height),
            format,
            t.options.flip,
        )?;
    } else if view.format.is_packed() {
        let pack = format_packer(t.dsp, format as i32).ok_or(Error::Unsupported)?;
        let mut write = |y, pixels: &[u8]| {
            let at = if t.options.flip { height - 1 - y } else { y };
            pack(plane.row_mut(at, 0, row), pixels);
        };
        if t.options.scale.is_some() {
            crate::rescale::rescale_argb_rows(
                t.dsp,
                t.rdsp,
                &mut t.rescale[0],
                &view,
                (width, height),
                write,
            )?;
        } else {
            for y in 0..height {
                write(y, view.row(0, y));
            }
        }
    } else {
        convert_yuv_into(
            t.dsp,
            &mut plane,
            &view,
            format,
            t.options.sampling(),
            set.threads,
        );
        if t.options.flip {
            for y in 0..height / 2 {
                let (a, b) = plane.row_pair_mut(y, height - 1 - y, 0, row);
                a.swap_with_slice(b);
            }
        }
    }
    let mut out = Handout::default();
    export_own(
        set,
        Frame::packed(dst, stride, width, height, format),
        format as i32,
        &mut out,
    );
    Ok(out)
}

pub fn export_packed<'a>(
    set: &ExportSettings,
    t: ExportTargets<'a>,
    img: Frame<'a>,
    out: &mut Handout<'a>,
) -> Result<()> {
    let ExportTargets {
        dsp,
        rdsp,
        options,
        rescale,
        transformed,
        output,
        ext,
    } = t;
    let format = set.out_format;
    let img = transform_image(
        dsp,
        rdsp,
        options,
        rescale,
        transformed,
        img,
        format,
        set.threads,
    )?;
    let target = Format::from_raw(format);

    if matches!(target, Some(Format::Yuv420p | Format::Yuva420p)) {
        let want_alpha = target == Some(Format::Yuva420p);
        let native = img.format;
        let mut planar = if !img.chroma_full
            && ((native == Format::Yuv420p && !want_alpha)
                || native == Format::Yuva420p)
        {
            img
        } else {
            ensure_yuva(dsp, output, &img, want_alpha)?;
            output.frame()
        };

        if options.flip {
            planar = planar.flipped();
        }
        if let Some(ext) = ext {
            return export_external_planar(set, ext, &planar, format, out);
        }
        export_own(set, planar, format, out);
        return Ok(());
    }

    if !format_is_packed(format) {
        let img = if options.flip { img.flipped() } else { img };
        let native = img.format as i32;
        let Some(ext) = ext else {
            export_own(set, img, native, out);
            return Ok(());
        };

        if !format_is_packed(native) {
            return export_external_planar(set, ext, &img, native, out);
        }
        return export_external_rows(set, dsp, ext, &img, native, out, 0, img.height);
    }

    let route = if !format_is_packed(img.format as i32) || format_bpp(format) == 2 {
        Route::Upsample
    } else if img.format as i32 != format {
        match format_packer(dsp, format) {
            Some(pack) => Route::Pack(pack),
            None => {
                if target != Some(Format::ArgbPre) || img.format != Format::Argb {
                    return Err(Error::Unsupported);
                }
                if set.animation
                    || crate::convert::argb_rows_opaque(
                        &img.plane[0],
                        img.width as usize,
                        0,
                        img.height,
                    )
                {
                    Route::Relabel
                } else {
                    Route::Copy
                }
            }
        }
    } else {
        Route::AsIs
    };
    let premultiply = set.premultiply && !set.animation && format_bpp(format) != 2;
    let mut img = match route {
        Route::AsIs => img,
        Route::Relabel => {
            let mut img = img;

            img.format = Format::ArgbPre;
            img
        }
        route => {
            let packed = Format::from_raw(format).unwrap_or(Format::Argb);

            match route {
                Route::Upsample => {
                    convert_to_packed(
                        dsp,
                        output,
                        &img,
                        format,
                        options.sampling(),
                        premultiply_after_pack(set.animation, set.anim_mode),
                        set.threads,
                    )?;
                    if premultiply {
                        premultiply_rows(dsp, output, format, 0..img.height);
                    }
                }
                Route::Pack(pack) => {
                    output.alloc_packed(img.width, img.height, packed.bpp(), packed)?;
                    pack_rows(set, dsp, output, &img, Some(pack), 0..img.height);
                }
                _ => {
                    output.alloc_packed(img.width, img.height, 4, Format::ArgbPre)?;
                    pack_rows(set, dsp, output, &img, None, 0..img.height);
                }
            }
            output.frame()
        }
    };

    if options.flip {
        img = img.flipped();
    }
    if let Some(ext) = ext {
        return export_external_rows(set, dsp, ext, &img, format, out, 0, img.height);
    }
    export_own(set, img, format, out);
    Ok(())
}

pub fn export_still_packed<'a>(
    set: &ExportSettings,
    t: RowTargets<'a>,
    src: &Frame<'_>,
    out: &mut Handout<'a>,
    upto: i32,
) -> Result<()> {
    let RowTargets {
        dsp,
        options,
        output: _,
        converted,
        ext,
        converted_rows,
        converted_format,
    } = t;
    let format = set.out_format;
    let done = *converted_rows;
    let first = if *converted_format == Some(format) {
        done
    } else {
        0
    };
    let upto = upto.max(done);
    let converted_from = if format_bpp(format) == 2 {
        still_packed_2byte(set, dsp, options, converted, src, first, upto)?
    } else {
        still_packed_direct(set, dsp, options, converted, src, first, upto)?
    };

    let dst = converted.frame();

    if let Some(ext) = ext {
        export_external_rows(set, dsp, ext, &dst, format, out, converted_from, upto)?;
        *converted_rows = upto;
        *converted_format = Some(format);
        return Ok(());
    }
    *converted_rows = upto;
    *converted_format = Some(format);
    export_own(set, dst, format, out);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn still_packed_direct(
    set: &ExportSettings,
    dsp: &YuvDsp,
    options: &Options,
    dst: &mut Buffer,
    src: &Frame<'_>,
    first: i32,
    upto: i32,
) -> Result<i32> {
    let format = set.out_format;
    let layout = format_layout(format);
    let target = Format::from_raw(format).unwrap_or(Format::Argb);
    let mut converted_from = first;

    if first == 0 {
        dst.alloc_packed(src.width, src.height, target.bpp(), target)?;
    }
    if options.uvmode == UvMode::Point {
        upsample_simple(dsp, dst, src, layout, first, upto, set.threads);
    } else if options.uvmode == UvMode::ExtraFancy {
        let planes = yuv_planes(src);
        let mut out = dst.frame_mut();

        crate::convert::yuv420_to_packed_extra(
            dsp,
            layout,
            &mut out.planes_mut()[0],
            &planes,
            src.width as usize,
            src.height as usize,
            first as usize,
            upto as usize,
            set.threads,
        );
    } else if options.uvmode == UvMode::FastFancy {
        let planes = yuv_planes(src);
        let mut out = dst.frame_mut();

        crate::convert::yuv420_to_packed_fast(
            dsp,
            layout,
            &mut out.planes_mut()[0],
            &planes,
            src.width as usize,
            src.height as usize,
            first as usize,
            upto as usize,
            set.threads,
        );
    } else if upto > first {
        converted_from =
            upsample_fancy(dsp, dst, src, layout, first, upto, set.threads);
    }
    if set.premultiply {
        premultiply_rows(dsp, dst, format, converted_from..upto);
    }
    Ok(converted_from)
}

#[allow(clippy::too_many_arguments)]
fn still_packed_2byte(
    set: &ExportSettings,
    dsp: &YuvDsp,
    options: &Options,
    dst: &mut Buffer,
    src: &Frame<'_>,
    first: i32,
    upto: i32,
) -> Result<i32> {
    let format = set.out_format;
    let target = Format::from_raw(format).unwrap_or(Format::Argb);

    if first == 0 {
        dst.alloc_packed(src.width, src.height, 2, target)?;
    }
    if upto <= first {
        return Ok(first);
    }

    let Some(pack) = format_packer(dsp, format) else {
        return Err(Error::Unsupported);
    };
    let premultiply = set
        .premultiply
        .then(|| format_premultiplier_4444(dsp, format));
    let sampling = if src.chroma_full {
        Sampling::Full
    } else {
        options.sampling()
    };
    let planes = yuv_planes(src);
    let mut out = dst.frame_mut();

    Ok(crate::convert::yuv_to_packed_2byte(
        dsp,
        &mut out.planes_mut()[0],
        &planes,
        src.width as usize,
        src.height as usize,
        first as usize,
        upto as usize,
        sampling,
        pack,
        premultiply,
        set.threads,
    ) as i32)
}

#[allow(clippy::too_many_arguments)]
fn upsample_simple(
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    layout: usize,
    first: i32,
    upto: i32,
    threads: usize,
) {
    let width = src.width as usize;
    let planes = yuv_planes(src);
    let mut out = dst.frame_mut();

    crate::convert::yuv420_to_packed_simple(
        dsp,
        layout,
        &mut out.planes_mut()[0],
        &planes,
        width,
        first as usize,
        upto as usize,
        threads,
    );
}

#[allow(clippy::too_many_arguments)]
fn upsample_fancy(
    dsp: &YuvDsp,
    dst: &mut Buffer,
    src: &Frame<'_>,
    layout: usize,
    first: i32,
    upto: i32,
    threads: usize,
) -> i32 {
    let (width, height) = (src.width as usize, src.height as usize);
    let planes = yuv_planes(src);
    let mut out = dst.frame_mut();

    crate::convert::yuv420_to_packed_rows(
        dsp,
        layout,
        &mut out.planes_mut()[0],
        &planes,
        width,
        height,
        first as usize,
        upto as usize,
        threads,
    ) as i32
}

pub fn export_still_lossless<'a>(
    set: &ExportSettings,
    t: RowTargets<'a>,
    img: &Frame<'a>,
    out: &mut Handout<'a>,
    upto: i32,
) -> Result<()> {
    let RowTargets {
        dsp,
        output,
        ext,
        converted_rows,
        converted_format,
        ..
    } = t;
    let format = set.out_format;
    let done = *converted_rows;
    let first = if *converted_format == Some(format) {
        done
    } else {
        0
    };
    let upto = upto.max(done);
    let target = Format::from_raw(format);
    let mut finish = || {
        *converted_rows = upto;
        *converted_format = Some(format);
    };

    if matches!(target, Some(Format::Yuv420p | Format::Yuva420p)) {
        let want_alpha = target == Some(Format::Yuva420p);

        ensure_yuva_rows(dsp, output, img, want_alpha, first, upto)?;

        let planar = output.frame();

        match ext {
            Some(ext) => export_external_planar_rows(
                set, ext, &planar, format, out, first, upto,
            )?,
            None => export_own(set, planar, format, out),
        }
        finish();
        return Ok(());
    }

    if !format_is_packed(format) {
        let native = img.format as i32;
        let Some(ext) = ext else {
            export_own(set, *img, native, out);
            finish();
            return Ok(());
        };

        export_external_rows(set, dsp, ext, img, native, out, first, upto)?;
        finish();
        return Ok(());
    }

    let premultiply = format_premultiplier_4444(dsp, format);
    let out_len = img.width as usize * format_bpp(format);

    if let Some(ext) = ext {
        export_external_rows(set, dsp, ext, img, format, out, first, upto)?;
        if set.premultiply {
            for y in first..upto {
                premultiply_row(dsp, ext.row(0, y, out_len), format, premultiply);
            }
        }
        finish();
        return Ok(());
    }

    let pack = format_packer(dsp, format);

    if !set.premultiply && (pack.is_none() || img.format as i32 == format) {
        export_own(set, *img, format, out);
        finish();
        return Ok(());
    }

    if first == 0 {
        let target = Format::from_raw(format).unwrap_or(Format::Argb);

        output.alloc_packed(img.width, img.height, target.bpp(), target)?;
    }

    pack_rows(set, dsp, output, img, pack, first..upto);

    export_own(set, output.frame(), format, out);
    finish();
    Ok(())
}
