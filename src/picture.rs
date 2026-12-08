use crate::error::{Error, Result};
use crate::image::{ceil_rshift, plane_size, Format};

fn chroma(p: usize) -> u32 {
    u32::from(p == 1 || p == 2)
}

pub(crate) use zeroed::try_zeroed;

#[cfg(feature = "asm")]
#[allow(unsafe_code)]
mod zeroed {
    use std::alloc::{alloc_zeroed, Layout};

    use crate::error::{Error, Result};

    /// # Safety
    /// An all-zero bit pattern must be a valid value of the type.
    pub(crate) unsafe trait Zeroable: Copy {}

    // SAFETY: every bit pattern, all zeros included, is a valid u8.
    unsafe impl Zeroable for u8 {}
    // SAFETY: every bit pattern, all zeros included, is a valid u32.
    unsafe impl Zeroable for u32 {}

    pub(crate) fn try_zeroed<T: Zeroable>(n: usize) -> Result<Vec<T>> {
        let layout = Layout::array::<T>(n).map_err(|_| Error::NoMemory)?;

        if layout.size() == 0 {
            return Ok(Vec::new());
        }
        // SAFETY: layout came from Layout::array and its size was just
        // checked non-zero, as alloc_zeroed requires.
        let p = unsafe { alloc_zeroed(layout) }.cast::<T>();

        if p.is_null() {
            return Err(Error::NoMemory);
        }
        // SAFETY: p is non-null and came from the global allocator with
        // Layout::array::<T>(n), so capacity n matches; all n elements are
        // zeroed, which Zeroable makes valid T.
        Ok(unsafe { Vec::from_raw_parts(p, n, n) })
    }
}

#[cfg(not(feature = "asm"))]
mod zeroed {
    use crate::error::{Error, Result};

    pub(crate) trait Zeroable: Copy + Default {}

    impl Zeroable for u8 {}
    impl Zeroable for u32 {}

    pub(crate) fn try_zeroed<T: Zeroable>(n: usize) -> Result<Vec<T>> {
        let mut v = Vec::new();

        v.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
        v.resize(n, T::default());
        Ok(v)
    }
}

#[inline]
fn component_shift(format: Format, chroma_full: bool, p: usize) -> u32 {
    if format.nb_components() == 1 || chroma_full {
        0
    } else {
        chroma(p)
    }
}

#[inline]
fn frame_row_len(width: i32, format: Format, chroma_full: bool, p: usize) -> usize {
    if format.nb_components() == 1 {
        width as usize * format.bpp()
    } else {
        ceil_rshift(width, component_shift(format, chroma_full, p)) as usize
    }
}

#[inline]
fn frame_rows(height: i32, format: Format, chroma_full: bool, p: usize) -> i32 {
    if format.nb_components() == 1 {
        height
    } else {
        ceil_rshift(height, component_shift(format, chroma_full, p))
    }
}

#[derive(Default)]
pub struct Plane {
    data: Vec<u8>,
    stride: usize,
}

impl Plane {
    fn resize(&mut self, stride: usize, rows: i32, size: usize) -> Result<()> {
        if self.data.len() < size {
            self.data = Vec::new();
            self.data = try_zeroed(size)?;
        }
        self.stride = stride;
        debug_assert!(rows >= 0);
        Ok(())
    }

    fn release(&mut self) {
        self.data = Vec::new();
        self.stride = 0;
    }
}

#[derive(Default)]
pub struct Buffer {
    plane: [Plane; 4],
    pub width: i32,
    pub height: i32,
    pub format: Option<Format>,
    pub chroma_full: bool,
    pub premultiplied: bool,
}

impl Buffer {
    pub fn is_empty(&self) -> bool {
        self.plane[0].data.is_empty()
    }

    pub fn release(&mut self) {
        for plane in &mut self.plane {
            plane.release();
        }
        self.width = 0;
        self.height = 0;
        self.format = None;
        self.chroma_full = false;
        self.premultiplied = false;
    }

    pub fn alloc_packed(
        &mut self,
        w: i32,
        h: i32,
        bpp: usize,
        format: Format,
    ) -> Result<()> {
        let size = match plane_size(w, h, bpp) {
            Ok(size) => size,
            Err(e) => {
                self.release();
                return Err(e);
            }
        };

        for plane in &mut self.plane[1..] {
            plane.release();
        }
        if let Err(e) = self.plane[0].resize(w as usize * bpp, h, size) {
            self.release();
            return Err(e);
        }
        self.width = w;
        self.height = h;
        self.format = Some(format);
        self.chroma_full = false;
        Ok(())
    }

    pub fn alloc_argb(&mut self, w: i32, h: i32) -> Result<()> {
        self.alloc_packed(w, h, 4, Format::Argb)
    }

    pub fn alloc_planar(&mut self, w: i32, h: i32, subsample: bool) -> Result<()> {
        if w <= 0 || h <= 0 {
            return Err(Error::TooLarge);
        }
        for p in 0..4 {
            let shift = if subsample { chroma(p) } else { 0 };
            let pw = ceil_rshift(w, shift);
            let ph = ceil_rshift(h, shift);
            let size = plane_size(pw, ph, 1)?;

            if let Err(e) = self.plane[p].resize(pw as usize, ph, size) {
                self.release();
                return Err(e);
            }
        }
        self.width = w;
        self.height = h;
        self.format = Some(Format::Yuva420p);
        self.chroma_full = !subsample;
        Ok(())
    }

    pub fn drop_plane(&mut self, p: usize) {
        self.plane[p].release();
    }

    pub fn frame(&self) -> Frame<'_> {
        Frame {
            plane: [
                PlaneRef::new(&self.plane[0]),
                PlaneRef::new(&self.plane[1]),
                PlaneRef::new(&self.plane[2]),
                PlaneRef::new(&self.plane[3]),
            ],
            width: self.width,
            height: self.height,
            format: self.format.unwrap_or(Format::Argb),
            chroma_full: self.chroma_full,
            premultiplied: self.premultiplied,
            flip: false,
        }
    }

    pub fn frame_mut(&mut self) -> FrameMut<'_> {
        let (width, height) = (self.width, self.height);
        let format = self.format.unwrap_or(Format::Argb);
        let chroma_full = self.chroma_full;
        let [p0, p1, p2, p3] = &mut self.plane;

        FrameMut {
            plane: [
                PlaneMut::new(p0),
                PlaneMut::new(p1),
                PlaneMut::new(p2),
                PlaneMut::new(p3),
            ],
            width,
            height,
            format,
            chroma_full,
        }
    }
}

#[derive(Clone, Copy)]
pub struct PlaneRef<'a> {
    data: &'a [u8],
    stride: usize,
    origin: usize,
}

impl<'a> PlaneRef<'a> {
    fn new(plane: &'a Plane) -> Self {
        PlaneRef {
            data: &plane.data,
            stride: plane.stride,
            origin: 0,
        }
    }

    pub fn borrowed(data: &'a [u8], stride: usize) -> Self {
        PlaneRef {
            data,
            stride,
            origin: 0,
        }
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /* Indexing already stops a row that leaves the buffer. What it cannot see
     * is one that stays inside and is still wrong: a negative row wraps to a
     * real offset above the origin. The callers' geometry checks rule that
     * out; this makes it loud if one of them ever stops doing so. A span may
     * be longer than the stride, which is how a reader takes two rows at
     * once. */
    pub fn row(&self, y: i32, from: usize, len: usize) -> &'a [u8] {
        debug_assert!(y >= 0, "row {y} is above the plane");

        let at = self.origin + y as usize * self.stride + from;

        &self.data[at..at + len]
    }
}

pub struct PlaneMut<'a> {
    data: &'a mut [u8],
    stride: usize,
    origin: usize,
    /// The picture row `data` begins at. A band cut out of a plane keeps the
    /// row numbers it had in the whole plane, so nothing walking the picture
    /// in absolute rows has to know it is looking at a piece of one.
    first: i32,
}

impl<'a> PlaneMut<'a> {
    fn new(plane: &'a mut Plane) -> Self {
        PlaneMut {
            data: &mut plane.data,
            stride: plane.stride,
            origin: 0,
            first: 0,
        }
    }

    pub fn borrowed(data: &'a mut [u8], stride: usize) -> Self {
        PlaneMut {
            data,
            stride,
            origin: 0,
            first: 0,
        }
    }

    pub fn borrowed_at(data: &'a mut [u8], stride: usize, first: i32) -> Self {
        PlaneMut {
            data,
            stride,
            origin: 0,
            first,
        }
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    #[inline(always)]
    fn at(&self, y: i32, from: usize) -> usize {
        debug_assert!(y >= self.first, "row {y} is above the band");

        self.origin + (y - self.first) as usize * self.stride + from
    }

    pub fn row(&self, y: i32, from: usize, len: usize) -> &[u8] {
        debug_assert!(from + len <= self.stride, "row outruns its stride");

        let at = self.at(y, from);

        &self.data[at..at + len]
    }

    pub fn row_mut(&mut self, y: i32, from: usize, len: usize) -> &mut [u8] {
        debug_assert!(from + len <= self.stride, "row outruns its stride");

        let at = self.at(y, from);

        &mut self.data[at..at + len]
    }

    pub fn row_pair_mut(
        &mut self,
        a: i32,
        b: i32,
        from: usize,
        len: usize,
    ) -> (&mut [u8], &mut [u8]) {
        assert!(a < b, "rows must be asked for in order");

        let at_a = self.at(a, from);
        let at_b = self.at(b, from);
        let (lo, hi) = self.data.split_at_mut(at_b);

        (&mut lo[at_a..at_a + len], &mut hi[..len])
    }

    /// Borrows this plane as one that can be handed on or split.
    pub fn reborrow(&mut self) -> PlaneMut<'_> {
        PlaneMut {
            data: self.data,
            stride: self.stride,
            origin: self.origin,
            first: self.first,
        }
    }

    /// Cuts the plane in two at row `y`. Both halves answer to the row numbers
    /// they had here, so two threads can write disjoint bands of one picture
    /// without either of them counting rows differently.
    pub fn split_rows_at(self, y: i32) -> (Self, Self) {
        let at = self.at(y, 0);
        let (lo, hi) = self.data.split_at_mut(at);

        (
            PlaneMut {
                data: lo,
                stride: self.stride,
                origin: self.origin,
                first: self.first,
            },
            PlaneMut {
                data: hi,
                stride: self.stride,
                origin: 0,
                first: y,
            },
        )
    }
}

#[derive(Clone, Copy)]
pub struct Frame<'a> {
    pub plane: [PlaneRef<'a>; 4],
    pub width: i32,
    pub height: i32,
    pub format: Format,
    pub chroma_full: bool,
    pub premultiplied: bool,
    pub flip: bool,
}

impl<'a> Frame<'a> {
    pub fn borrowed(
        plane: [PlaneRef<'a>; 4],
        width: i32,
        height: i32,
        format: Format,
    ) -> Self {
        Frame {
            plane,
            width,
            height,
            format,
            chroma_full: false,
            premultiplied: false,
            flip: false,
        }
    }

    pub fn packed(
        data: &'a [u8],
        stride: usize,
        w: i32,
        h: i32,
        format: Format,
    ) -> Self {
        let empty = PlaneRef {
            data: &[],
            stride: 0,
            origin: 0,
        };

        Frame {
            plane: [
                PlaneRef {
                    data,
                    stride,
                    origin: 0,
                },
                empty,
                empty,
                empty,
            ],
            width: w,
            height: h,
            format,
            chroma_full: false,
            premultiplied: false,
            flip: false,
        }
    }

    pub fn row_len(&self, p: usize) -> usize {
        frame_row_len(self.width, self.format, self.chroma_full, p)
    }

    pub fn rows(&self, p: usize) -> i32 {
        frame_rows(self.height, self.format, self.chroma_full, p)
    }

    pub fn row(&self, p: usize, y: i32) -> &'a [u8] {
        let len = self.row_len(p);
        let y = if self.flip { self.rows(p) - 1 - y } else { y };
        let at = self.plane[p].origin + y as usize * self.plane[p].stride;

        &self.plane[p].data[at..at + len]
    }

    pub fn flipped(mut self) -> Self {
        self.flip = !self.flip;
        self
    }

    pub fn window(&self, x: i32, y: i32, w: i32, h: i32) -> Result<Self> {
        if x < 0
            || y < 0
            || w <= 0
            || h <= 0
            || w > self.width
            || h > self.height
            || x > self.width - w
            || y > self.height - h
        {
            return Err(Error::InvalidArgument);
        }
        let mut out = *self;

        for p in 0..4 {
            let shift = component_shift(self.format, self.chroma_full, p);
            let bpp = if self.format.nb_components() == 1 {
                self.format.bpp()
            } else {
                1
            };

            out.plane[p].origin += (y >> shift) as usize * self.plane[p].stride
                + (x >> shift) as usize * bpp;
        }
        out.width = w;
        out.height = h;
        Ok(out)
    }
}

pub struct FrameMut<'a> {
    pub plane: [PlaneMut<'a>; 4],
    pub width: i32,
    pub height: i32,
    pub format: Format,
    pub chroma_full: bool,
}

impl<'a> FrameMut<'a> {
    pub fn borrowed(
        plane: [PlaneMut<'a>; 4],
        width: i32,
        height: i32,
        format: Format,
        chroma_full: bool,
    ) -> Self {
        FrameMut {
            plane,
            width,
            height,
            format,
            chroma_full,
        }
    }

    pub fn planes_mut(&mut self) -> &mut [PlaneMut<'a>; 4] {
        &mut self.plane
    }

    pub fn row_len(&self, p: usize) -> usize {
        frame_row_len(self.width, self.format, self.chroma_full, p)
    }

    pub fn rows(&self, p: usize) -> i32 {
        frame_rows(self.height, self.format, self.chroma_full, p)
    }

    pub fn row(&mut self, p: usize, y: i32) -> &mut [u8] {
        let len = self.row_len(p);
        let at = self.plane[p].origin + y as usize * self.plane[p].stride;

        &mut self.plane[p].data[at..at + len]
    }

    /// Apply a pointwise conversion to packed pixels. Dense rows can share
    /// a vector loop and its tail; crop padding and flipped rows stay separate.
    pub(crate) fn map_packed_rows(
        &mut self,
        src: &Frame<'_>,
        rows: std::ops::Range<i32>,
        mut convert: impl FnMut(&mut [u8], &[u8]),
    ) {
        let input = src.row_len(0);
        let output = self.row_len(0);
        if !src.flip && src.plane[0].stride == input && self.plane[0].stride == output {
            // Keep both spans cache-resident for conversions followed by premultiplication.
            let mut start = rows.start;
            while start < rows.end {
                let count = (rows.end - start).min(16);
                let n = count as usize;
                let p = &mut self.plane[0];
                let at = p.at(start, 0);
                convert(
                    &mut p.data[at..at + n * output],
                    src.plane[0].row(start, 0, n * input),
                );
                start += count;
            }
        } else {
            for y in rows {
                convert(self.row(0, y), src.row(0, y));
            }
        }
    }

    pub fn row_pair(&mut self, a: usize, b: usize, y: i32) -> (&mut [u8], &mut [u8]) {
        assert!(a < b, "planes must be asked for in order");

        let (len_a, len_b) = (self.row_len(a), self.row_len(b));
        let at_a = self.plane[a].origin + y as usize * self.plane[a].stride;
        let at_b = self.plane[b].origin + y as usize * self.plane[b].stride;
        let (lo, hi) = self.plane.split_at_mut(b);

        (
            &mut lo[a].data[at_a..at_a + len_a],
            &mut hi[0].data[at_b..at_b + len_b],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_buffer_has_one_plane_and_the_rest_are_empty() {
        let mut buf = Buffer::default();

        buf.alloc_packed(3, 2, 4, Format::Argb).unwrap();
        assert_eq!(buf.frame().row(0, 0).len(), 12);
        assert!(buf.frame().plane[1].is_empty());
        assert_eq!(buf.width, 3);
        assert_eq!(buf.height, 2);
    }

    #[test]
    fn a_planar_buffer_rounds_its_chroma_up() {
        let mut buf = Buffer::default();

        buf.alloc_planar(5, 3, true).unwrap();

        let f = buf.frame();

        assert_eq!(f.row_len(0), 5);
        assert_eq!(f.rows(0), 3);
        assert_eq!(f.row_len(1), 3);
        assert_eq!(f.rows(1), 2);
        assert_eq!(f.row_len(3), 5);
    }

    #[test]
    fn flipping_reverses_the_rows_and_flipping_twice_restores_them() {
        let mut buf = Buffer::default();

        buf.alloc_packed(1, 3, 4, Format::Argb).unwrap();
        for y in 0..3 {
            buf.frame_mut().row(0, y)[0] = y as u8;
        }

        let f = buf.frame();

        assert_eq!(f.row(0, 0)[0], 0);
        assert_eq!(f.flipped().row(0, 0)[0], 2);
        assert_eq!(f.flipped().row(0, 2)[0], 0);
        assert_eq!(f.flipped().flipped().row(0, 0)[0], 0);
    }

    #[test]
    fn a_window_moves_the_origin_and_keeps_the_stride() {
        let mut buf = Buffer::default();

        buf.alloc_packed(4, 4, 4, Format::Argb).unwrap();
        buf.frame_mut().row(0, 2)[8] = 0x5a;

        let w = buf.frame().window(2, 2, 2, 2).unwrap();

        assert_eq!(w.width, 2);
        assert_eq!(w.row(0, 0)[0], 0x5a);
    }

    #[test]
    fn a_failed_packed_allocation_clears_the_old_layout() {
        let mut buf = Buffer::default();

        buf.alloc_planar(2, 2, false).unwrap();
        buf.premultiplied = true;
        assert_eq!(buf.alloc_argb(0, 2), Err(Error::TooLarge));
        assert!(buf.is_empty());
        assert_eq!((buf.width, buf.height), (0, 0));
        assert_eq!(buf.format, None);
        assert!(!buf.chroma_full);
        assert!(!buf.premultiplied);
    }

    #[test]
    fn invalid_windows_are_rejected() {
        let mut buf = Buffer::default();

        buf.alloc_argb(4, 4).unwrap();
        for (x, y, w, h) in [
            (-1, 0, 1, 1),
            (0, -1, 1, 1),
            (0, 0, 0, 1),
            (0, 0, 1, 0),
            (3, 0, 2, 1),
            (0, 3, 1, 2),
            (i32::MAX, 0, i32::MAX, 1),
        ] {
            assert!(matches!(
                buf.frame().window(x, y, w, h),
                Err(Error::InvalidArgument)
            ));
        }
    }

    #[test]
    fn a_released_buffer_can_be_allocated_again() {
        let mut buf = Buffer::default();

        buf.alloc_argb(2, 2).unwrap();
        buf.release();
        assert!(buf.is_empty());
        buf.alloc_argb(4, 4).unwrap();
        assert_eq!(buf.frame().row(0, 3).len(), 16);
    }

    #[test]
    fn a_fresh_plane_starts_from_zero_and_a_regrown_one_does_too() {
        let mut buf = Buffer::default();

        buf.alloc_argb(2, 2).unwrap();
        assert!(buf.frame().row(0, 0).iter().all(|&b| b == 0));
        buf.frame_mut().row(0, 0)[0] = 0xff;
        buf.alloc_argb(8, 8).unwrap();
        assert!(buf.frame().row(0, 0).iter().all(|&b| b == 0));
    }

    #[test]
    fn a_zeroed_vector_is_zero_and_frees_cleanly() {
        let bytes: Vec<u8> = try_zeroed(1 << 20).unwrap();
        let words: Vec<u32> = try_zeroed(1000).unwrap();

        assert!(bytes.iter().all(|&b| b == 0));
        assert!(words.iter().all(|&w| w == 0));
        assert_eq!(bytes.len(), 1 << 20);
        assert_eq!(words.capacity(), 1000);
        assert!(try_zeroed::<u32>(0).unwrap().is_empty());
        assert_eq!(try_zeroed::<u32>(usize::MAX), Err(Error::NoMemory));
    }
}
