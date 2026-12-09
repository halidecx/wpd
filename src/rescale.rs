use crate::dsp::rescale::{frac, ExportExpand, ExportShrink, Import, RescaleDsp, RFIX};
use crate::error::{Error, Result};
use crate::picture::{PlaneMut, PlaneRef};

pub fn accumulate(irow: &mut [u32], frow: &[u32]) {
    for (i, f) in irow.iter_mut().zip(frow) {
        *i = i.wrapping_add(*f);
    }
}

pub fn export_row_direct(dst: &mut [u8], irow: &mut [u32]) {
    for (d, i) in dst.iter_mut().zip(irow.iter_mut()) {
        *d = *i as u8;
        *i = 0;
    }
}

#[derive(Default)]
pub struct Scratch {
    work: Vec<u32>,
    row: Vec<u8>,
}

fn grow<T: Clone + Default>(v: &mut Vec<T>, need: usize) -> Result<()> {
    if v.len() >= need {
        return Ok(());
    }
    v.clear();
    v.try_reserve_exact(need).map_err(|_| Error::NoMemory)?;
    v.resize(need, T::default());
    Ok(())
}

/// One accumulator per plane, so the planes carry nothing between them and can
/// be rescaled at the same time.
pub type Scratches = [Scratch; 4];

impl Scratch {
    pub fn grow(
        &mut self,
        dst_width: i32,
        src_width: i32,
        channels: usize,
    ) -> Result<()> {
        let (Ok(dst_width), Ok(src_width)) =
            (usize::try_from(dst_width), usize::try_from(src_width))
        else {
            return Err(Error::TooLarge);
        };
        let accum = dst_width
            .checked_mul(channels)
            .and_then(|n| n.checked_mul(2))
            .ok_or(Error::TooLarge)?;
        let row = src_width.checked_mul(channels).ok_or(Error::TooLarge)?;

        grow(&mut self.work, accum)?;
        grow(&mut self.row, row)
    }

    pub fn release(&mut self) {
        self.work = Vec::new();
        self.row = Vec::new();
    }

    pub fn work_mut(&mut self) -> &mut [u32] {
        &mut self.work
    }

    fn split(&mut self) -> (&mut [u32], &mut [u8]) {
        (&mut self.work, &mut self.row)
    }
}

pub struct Rescaler<'a> {
    expansion: Vec<crate::dsp::rescale::ExpandBlock>,
    x_expand: bool,
    y_expand: bool,
    num_channels: usize,
    fx_scale: u32,
    fy_scale: u32,
    fxy_scale: u32,
    y_accum: i32,
    y_add: i32,
    y_sub: i32,
    x_add: i32,
    x_sub: i32,
    src_width: usize,
    dst_width: usize,
    dst_height: i32,
    dst_y: i32,
    swapped: bool,
    dsp: &'a RescaleDsp,
}

impl<'a> Rescaler<'a> {
    pub fn new(
        dsp: &'a RescaleDsp,
        work: &mut [u32],
        src_width: i32,
        src_height: i32,
        dst_width: i32,
        dst_height: i32,
        num_channels: usize,
    ) -> Self {
        let x_expand = src_width < dst_width;
        let y_expand = src_height < dst_height;
        let width = num_channels * dst_width as usize;

        work[..2 * width].fill(0);

        let x_add = if x_expand { dst_width - 1 } else { src_width };
        let x_sub = if x_expand { src_width - 1 } else { dst_width };
        let y_add = if y_expand { src_height - 1 } else { src_height };
        let y_sub = if y_expand { dst_height - 1 } else { dst_height };

        let expansion = if x_expand
            && num_channels == 1
            && src_height >= 8
            && dsp.planned_expand.is_some()
        {
            crate::dsp::rescale::ExpandBlock::plan(
                src_width as usize,
                dst_width as usize,
            )
        } else {
            Vec::new()
        };
        Rescaler {
            expansion,
            x_expand,
            y_expand,
            num_channels,
            fx_scale: if x_expand { 0 } else { frac(1, x_sub as u32) },
            fy_scale: frac(1, if y_expand { x_add as u32 } else { y_sub as u32 }),
            fxy_scale: if y_expand {
                0
            } else {
                let den = u64::from(x_add as u32) * u64::from(y_add as u32);
                let ratio = (u64::from(dst_height as u32) << RFIX)
                    .checked_div(den)
                    .unwrap_or(0);

                if ratio > u64::from(u32::MAX) {
                    0
                } else {
                    ratio as u32
                }
            },
            y_accum: if y_expand { y_sub } else { y_add },
            y_add,
            y_sub,
            x_add,
            x_sub,
            src_width: src_width as usize,
            dst_width: dst_width as usize,
            dst_height,
            dst_y: 0,
            swapped: false,
            dsp,
        }
    }

    fn width(&self) -> usize {
        self.num_channels * self.dst_width
    }

    fn rows<'w>(&self, work: &'w mut [u32]) -> (&'w mut [u32], &'w mut [u32]) {
        let width = self.width();
        let (a, b) = work[..2 * width].split_at_mut(width);

        if self.swapped {
            (b, a)
        } else {
            (a, b)
        }
    }

    pub fn wants_row(&self) -> bool {
        !(self.dst_y < self.dst_height && self.y_accum <= 0)
    }

    pub fn import_row(&mut self, work: &mut [u32], src: &[u8]) {
        let p = Import {
            num_channels: self.num_channels,
            src_width: self.src_width,
            dst_width: self.dst_width,
            x_add: self.x_add as u32,
            x_sub: self.x_sub as u32,
            fx_scale: self.fx_scale,
        };

        if self.y_expand {
            self.swapped = !self.swapped;
        }

        let (irow, frow) = self.rows(work);

        if self.x_expand {
            if let Some(apply) = self
                .dsp
                .planned_expand
                .filter(|_| !self.expansion.is_empty())
            {
                apply(frow, src, &self.expansion);
            } else {
                (self.dsp.import_row_expand)(frow, src, p);
            }
        } else {
            (self.dsp.import_row_shrink)(frow, src, p);
        }
        if !self.y_expand {
            accumulate(irow, frow);
        }
        self.y_accum -= self.y_sub;
    }

    fn export_one(&self, work: &mut [u32], out: &mut [u8]) {
        let (irow, frow) = self.rows(work);

        if self.y_expand {
            let p = ExportExpand {
                y_accum: self.y_accum,
                y_sub: self.y_sub as u32,
                fy_scale: self.fy_scale,
            };

            (self.dsp.export_row_expand)(out, irow, frow, p);
        } else if self.fxy_scale != 0 {
            let p = ExportShrink {
                y_accum: self.y_accum,
                fy_scale: self.fy_scale,
                fxy_scale: self.fxy_scale,
            };

            (self.dsp.export_row_shrink)(out, irow, frow, p);
        } else {
            export_row_direct(out, irow);
        }
    }

    pub fn export(&mut self, work: &mut [u32], dst: &mut PlaneMut<'_>) {
        let width = self.width();
        // Equal source rows give the same vertical interpolation at every
        // position between them. Export once and copy the active pixel span.
        if self.y_expand && !self.wants_row() && self.y_accum + self.y_add <= 0 {
            let (irow, frow) = self.rows(work);
            if self.y_add == 0 || irow == frow {
                let first = self.dst_y;
                let p = ExportExpand {
                    y_accum: 0,
                    y_sub: self.y_sub as u32,
                    fy_scale: self.fy_scale,
                };
                (self.dsp.export_row_expand)(
                    dst.row_mut(first, 0, width),
                    irow,
                    frow,
                    p,
                );
                self.dst_y += 1;
                self.y_accum += self.y_add;
                while !self.wants_row() {
                    let (src, out) = dst.row_pair_mut(first, self.dst_y, 0, width);
                    out.copy_from_slice(src);
                    self.dst_y += 1;
                    self.y_accum += self.y_add;
                }
                return;
            }
        }

        while !self.wants_row() {
            let out = dst.row_mut(self.dst_y, 0, width);
            self.export_one(work, out);
            self.y_accum += self.y_add;
            self.dst_y += 1;
        }
    }
}

/// Scales one plane a row at a time, so packed output can consume all
/// its component rows before they leave cache.
pub(crate) struct PlaneRows<'a> {
    scaler: Rescaler<'a>,
    src: PlaneRef<'a>,
    input_y: i32,
    work: &'a mut [u32],
    row: &'a mut [u8],
    repeat: bool,
}
impl<'a> PlaneRows<'a> {
    pub(crate) fn new(
        dsp: &'a RescaleDsp,
        scratch: &'a mut Scratch,
        src: PlaneRef<'a>,
        input: (i32, i32),
        output: (i32, i32),
    ) -> Result<Self> {
        scratch
            .grow(output.0, output.0, 1)
            .map_err(|_| Error::TooLarge)?;
        let (work, row) = scratch.split();
        let scaler = Rescaler::new(dsp, work, input.0, input.1, output.0, output.1, 1);
        Ok(Self {
            scaler,
            src,
            work,
            row: &mut row[..output.0 as usize],
            input_y: 0,
            repeat: false,
        })
    }
    pub(crate) fn next(&mut self) -> &[u8] {
        let r = &mut self.scaler;
        let mut imported = false;
        while r.wants_row() {
            r.import_row(self.work, self.src.row(self.input_y, 0, r.src_width));
            self.input_y += 1;
            imported = true;
        }
        if imported {
            let (i, f) = r.rows(self.work);
            self.repeat =
                r.y_expand && r.y_accum + r.y_add <= 0 && (r.y_add == 0 || i == f);
        }
        if imported || !self.repeat {
            r.export_one(self.work, self.row);
        }
        r.y_accum += r.y_add;
        r.dst_y += 1;
        self.row
    }
}

/// Rescale native ARGB and hand each row to the output packer. Input is
/// alpha-weighted for interpolation, as in the full-frame rescaler.
pub(crate) fn rescale_argb_rows(
    dsp: &crate::dsp::yuv::YuvDsp,
    rdsp: &RescaleDsp,
    scratch: &mut Scratch,
    src: &crate::picture::Frame<'_>,
    output: (i32, i32),
    mut write: impl FnMut(i32, &[u8]),
) -> Result<()> {
    let (width, height) = output;
    scratch.grow(width, src.width.max(width), 4)?;
    let (work, row) = scratch.split();
    let mut r = Rescaler::new(rdsp, work, src.width, src.height, width, height, 4);
    let mut input_y = 0;
    for y in 0..height {
        while r.wants_row() {
            let input = src.row(0, input_y);
            if src.premultiplied {
                r.import_row(work, input);
            } else {
                let tmp = &mut row[..input.len()];
                tmp.copy_from_slice(input);
                (dsp.premultiply_argb_row)(tmp, false);
                r.import_row(work, tmp);
            }
            input_y += 1;
        }
        let out = &mut row[..width as usize * 4];
        r.export_one(work, out);
        if !src.premultiplied {
            (dsp.premultiply_argb_row)(out, true);
        }
        write(y, out);
        r.y_accum += r.y_add;
        r.dst_y += 1;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn rescale_plane(
    dsp: &RescaleDsp,
    work: &mut [u32],
    dst: &mut PlaneMut<'_>,
    dst_width: i32,
    dst_height: i32,
    src: &PlaneRef<'_>,
    src_width: i32,
    src_height: i32,
    num_channels: usize,
) {
    let mut r = Rescaler::new(
        dsp,
        work,
        src_width,
        src_height,
        dst_width,
        dst_height,
        num_channels,
    );
    let len = src_width as usize * num_channels;
    let mut y = 0;

    while y < src_height {
        if r.wants_row() {
            r.import_row(work, src.row(y, 0, len));
            y += 1;
        }
        r.export(work, dst);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn rescale_plane_weighted(
    dsp: &crate::dsp::yuv::YuvDsp,
    rdsp: &RescaleDsp,
    scratch: &mut Scratch,
    dst: &mut PlaneMut<'_>,
    dst_width: i32,
    dst_height: i32,
    src: &PlaneRef<'_>,
    alpha: Option<&PlaneRef<'_>>,
    src_width: i32,
    src_height: i32,
    num_channels: usize,
) {
    let (work, row) = scratch.split();
    let len = src_width as usize * num_channels;
    let row = &mut row[..len];
    let mut r = Rescaler::new(
        rdsp,
        work,
        src_width,
        src_height,
        dst_width,
        dst_height,
        num_channels,
    );
    let mut y = 0;

    while y < src_height {
        if r.wants_row() {
            row.copy_from_slice(src.row(y, 0, len));
            match alpha {
                Some(alpha) => {
                    (dsp.multiply_row)(row, alpha.row(y, 0, src_width as usize), false)
                }
                None => (dsp.premultiply_argb_row)(row, false),
            }
            r.import_row(work, row);
            y += 1;
        }
        r.export(work, dst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::rescale::import_row_shrink;
    use crate::dsp::yuv::premultiply_argb_row;

    #[test]
    fn premultiplying_and_undoing_it_round_trips_opaque_pixels() {
        let mut argb = [255u8, 10, 200, 90];
        let want = argb;

        premultiply_argb_row(&mut argb, false);
        premultiply_argb_row(&mut argb, true);
        assert_eq!(argb, want);
    }

    #[test]
    fn a_transparent_pixel_loses_its_colour() {
        let mut argb = [0u8, 10, 200, 90];

        premultiply_argb_row(&mut argb, false);
        assert_eq!(argb, [0, 0, 0, 0]);
    }

    #[test]
    fn vertically_repeated_rows_preserve_pixels_and_padding() {
        let dsp = RescaleDsp::scalar();
        for height in [1, 3] {
            let mut work = [0; 8];
            let mut pixels = [0xa5; 8 * 17];
            let mut dst = PlaneMut::borrowed(&mut pixels, 8);
            let mut r = Rescaler::new(&dsp, &mut work, 4, height, 4, 17, 1);
            for _ in 0..height {
                r.import_row(&mut work, &[0, 11, 193, 255]);
                r.export(&mut work, &mut dst);
            }
            for &row in pixels.as_chunks::<8>().0 {
                assert_eq!(row, [0, 11, 193, 255, 0xa5, 0xa5, 0xa5, 0xa5]);
            }
        }
    }

    #[test]
    fn halving_a_row_averages_pairs() {
        let src = [10u8, 20, 30, 40];
        let mut frow = [0u32; 2];
        let p = Import {
            num_channels: 1,
            src_width: 4,
            dst_width: 2,
            x_add: 4,
            x_sub: 2,
            fx_scale: frac(1, 2),
        };
        let mut irow = [0u32; 2];

        import_row_shrink(&mut frow, &src, p);
        accumulate(&mut irow, &frow);
        assert_eq!(frow, [(10 + 20) * 2, (30 + 40) * 2]);
    }
}
