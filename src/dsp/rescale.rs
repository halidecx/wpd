/* Row kernels for the libwebp-compatible area rescaler. The horizontal pass
 * imports one source row into 32-bit fixed point; the vertical pass exports
 * one destination row out of the accumulator. */

pub const RFIX: u32 = 32;
pub const ONE: u64 = 1 << RFIX;
pub const ROUNDER: u64 = ONE >> 1;

pub fn mult_fix(x: u32, y: u32) -> u32 {
    ((u64::from(x) * u64::from(y) + ROUNDER) >> RFIX) as u32
}

pub fn mult_fix_floor(x: u32, y: u32) -> u32 {
    ((u64::from(x) * u64::from(y)) >> RFIX) as u32
}

pub fn frac(x: u32, y: u32) -> u32 {
    ((u64::from(x) << RFIX) / u64::from(y)) as u32
}

#[derive(Clone, Copy)]
pub struct Import {
    pub num_channels: usize,
    pub src_width: usize,
    pub dst_width: usize,
    pub x_add: u32,
    pub x_sub: u32,
    pub fx_scale: u32,
}

#[derive(Clone, Copy)]
pub struct ExportExpand {
    pub y_accum: i32,
    pub y_sub: u32,
    pub fy_scale: u32,
}

#[derive(Clone, Copy)]
pub struct ExportShrink {
    pub y_accum: i32,
    pub fy_scale: u32,
    pub fxy_scale: u32,
}

impl ExportExpand {
    /* A destination row that lands on a source row takes it whole; any
     * other one blends the pair the accumulator sits between, and only
     * then is irow read at all. */
    pub fn blend(&self) -> Option<(u32, u32)> {
        (self.y_accum != 0).then(|| {
            let b = frac((-self.y_accum) as u32, self.y_sub);

            (0u32.wrapping_sub(b), b)
        })
    }
}

impl ExportShrink {
    /* Zero means the accumulator holds whole source rows, so nothing
     * carries into the next one and frow goes unread. */
    pub fn yscale(&self) -> u32 {
        self.fy_scale.wrapping_mul((-self.y_accum) as u32)
    }
}

fn clip8(v: u32) -> u8 {
    if v > 255 {
        255
    } else {
        v as u8
    }
}

pub fn import_row_expand(frow: &mut [u32], src: &[u8], p: Import) {
    let stride = p.num_channels;
    let x_out_max = p.dst_width * stride;

    /* The window is primed before the first store, so an empty row has to
     * turn back here rather than at the loop's foot. */
    if x_out_max == 0 {
        return;
    }
    for channel in 0..stride {
        let mut x_in = channel;
        let mut x_out = channel;
        let mut accum = p.x_add as i32;
        let mut leftv = u32::from(src[x_in]);
        let mut right = if p.src_width > 1 {
            u32::from(src[x_in + stride])
        } else {
            leftv
        };

        x_in += stride;
        loop {
            frow[x_out] = right
                .wrapping_mul(p.x_add)
                .wrapping_add(leftv.wrapping_sub(right).wrapping_mul(accum as u32));
            x_out += stride;
            if x_out >= x_out_max {
                break;
            }
            accum -= p.x_sub as i32;
            if accum < 0 {
                leftv = right;
                x_in += stride;
                right = u32::from(src[x_in]);
                accum += p.x_add as i32;
            }
        }
    }
}

pub fn import_row_shrink(frow: &mut [u32], src: &[u8], p: Import) {
    let stride = p.num_channels;
    let x_out_max = p.dst_width * stride;

    for channel in 0..stride {
        let mut x_in = channel;
        let mut x_out = channel;
        let mut sum = 0u32;
        let mut accum = 0i32;

        while x_out < x_out_max {
            let mut base = 0u32;

            accum += p.x_add as i32;
            while accum > 0 {
                accum -= p.x_sub as i32;
                base = u32::from(src[x_in]);
                sum = sum.wrapping_add(base);
                x_in += stride;
            }

            let fract = base.wrapping_mul((-accum) as u32);

            frow[x_out] = sum.wrapping_mul(p.x_sub).wrapping_sub(fract);
            sum = mult_fix(fract, p.fx_scale);
            x_out += stride;
        }
    }
}

pub fn export_row_expand(dst: &mut [u8], irow: &[u32], frow: &[u32], p: ExportExpand) {
    let Some((a, b)) = p.blend() else {
        for (d, &f) in dst.iter_mut().zip(frow) {
            *d = clip8(mult_fix(f, p.fy_scale));
        }
        return;
    };

    for ((d, &f), &i) in dst.iter_mut().zip(frow).zip(irow) {
        let acc = u64::from(a) * u64::from(f) + u64::from(b) * u64::from(i);
        let j = ((acc + ROUNDER) >> RFIX) as u32;

        *d = clip8(mult_fix(j, p.fy_scale));
    }
}

pub fn export_row_shrink(
    dst: &mut [u8],
    irow: &mut [u32],
    frow: &[u32],
    p: ExportShrink,
) {
    let yscale = p.yscale();

    if yscale != 0 {
        for ((d, i), &f) in dst.iter_mut().zip(irow.iter_mut()).zip(frow) {
            let fract = mult_fix_floor(f, yscale);

            *d = clip8(mult_fix(i.wrapping_sub(fract), p.fxy_scale));
            *i = fract;
        }
    } else {
        for (d, i) in dst.iter_mut().zip(irow.iter_mut()) {
            *d = clip8(mult_fix(*i, p.fxy_scale));
            *i = 0;
        }
    }
}

/// Eight adjacent destinations fit in one sixteen-byte source window during
/// horizontal upsampling. All rows of a plane use the same window and weights.
pub struct ExpandBlock {
    pub(crate) source: usize,
    pub(crate) indices: [u8; 16],
    pub(crate) weights: [i16; 16],
}

impl ExpandBlock {
    pub fn plan(src: usize, dst: usize) -> Vec<Self> {
        let mut blocks = Vec::new();
        if src < 16
            || src >= dst
            || dst > i16::MAX as usize + 1
            || blocks.try_reserve_exact(dst.div_ceil(8)).is_err()
        {
            return blocks;
        }
        let den = dst - 1;
        for start in (0..dst).step_by(8) {
            // Overlap the final store so all eight lanes always lie in the row.
            let x = start.min(dst - 8);
            let mut rem = x * (src - 1);
            let mut left = rem / den;
            rem %= den;
            let source = left.min(src - 16);
            let mut block = Self {
                source,
                indices: [0; 16],
                weights: [0; 16],
            };
            for (index, weight) in block
                .indices
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(block.weights.as_chunks_mut::<2>().0)
            {
                let relative = (left - block.source) as u8;
                *index = [relative, (relative + 1).min(15)];
                *weight = [(den - rem) as i16, rem as i16];
                rem += src - 1;
                if rem >= den {
                    rem -= den;
                    left += 1;
                }
            }
            blocks.push(block);
        }
        blocks
    }
}

pub type PlannedExpandFn = fn(&mut [u32], &[u8], &[ExpandBlock]);

pub type ImportFn = fn(&mut [u32], &[u8], Import);
pub type ExportExpandFn = fn(&mut [u8], &[u32], &[u32], ExportExpand);
pub type ExportShrinkFn = fn(&mut [u8], &mut [u32], &[u32], ExportShrink);

#[derive(Clone, Copy)]
pub struct RescaleDsp {
    pub planned_expand: Option<PlannedExpandFn>,
    pub import_row_expand: ImportFn,
    pub import_row_shrink: ImportFn,
    pub export_row_expand: ExportExpandFn,
    pub export_row_shrink: ExportShrinkFn,
}

impl RescaleDsp {
    pub const fn scalar() -> Self {
        RescaleDsp {
            planned_expand: None,
            import_row_expand,
            import_row_shrink,
            export_row_expand,
            export_row_shrink,
        }
    }

    pub fn new() -> Self {
        #[allow(unused_mut)]
        let mut table = Self::scalar();

        #[cfg(feature = "asm")]
        crate::simd::rescale::init(&mut table, crate::cpu::flags());
        table
    }
}

impl Default for RescaleDsp {
    fn default() -> Self {
        Self::new()
    }
}
