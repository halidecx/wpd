use super::bitreader::{BitReader, Fast, FAST_MARGIN, TAIL_MARGIN};
use super::huffman::{Tree, PACKED_BITS};
use super::{
    HTreeGroup, Resume, HUFFMAN_CODES_PER_META_CODE, HUFF_IDX_ALPHA, HUFF_IDX_BLUE,
    HUFF_IDX_DIST, HUFF_IDX_GREEN, HUFF_IDX_RED, NUM_LENGTH_CODES, NUM_LITERAL_CODES,
    NUM_SHORT_DISTANCES,
};
use crate::error::{Error, Result, Status};

const PACKED_MASK: usize = (1 << PACKED_BITS) - 1;

pub struct Entropy<'a> {
    pub data: &'a [u32],
    pub stride: usize,
    pub bits: u32,
}

#[inline(always)]
pub fn group_index(pixel: u32) -> u32 {
    let b = pixel.to_ne_bytes();

    u32::from(b[1]) << 8 | u32::from(b[2])
}

pub fn set_group_index(pixel: &mut u32, index: u32) {
    let mut b = pixel.to_ne_bytes();

    b[1] = (index >> 8) as u8;
    b[2] = index as u8;
    *pixel = u32::from_ne_bytes(b);
}

struct GroupMap<'a> {
    entropy: Option<Entropy<'a>>,
    bits: u32,
    mask: i32,
}

impl<'a> GroupMap<'a> {
    fn new(entropy: Option<Entropy<'a>>, groups: &[HTreeGroup]) -> Self {
        let bits = match (&entropy, groups.len() > 1) {
            (Some(e), true) => e.bits,
            _ => 0,
        };
        let mask = if bits != 0 { (1 << bits) - 1 } else { !0 };

        Self {
            entropy,
            bits,
            mask,
        }
    }

    #[inline(always)]
    fn at(&self, x: i32, y: i32) -> usize {
        match &self.entropy {
            Some(e) if self.bits != 0 => {
                let off = (y >> e.bits) as usize * e.stride + (x >> e.bits) as usize;

                group_index(e.data[off]) as usize
            }
            _ => 0,
        }
    }
}

pub struct Args<'a, 'e> {
    pub gb: &'a mut BitReader,
    pub buf: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub groups: &'a [HTreeGroup],
    pub arena: &'a [u32],
    pub cache: &'a mut [u32],
    pub cache_bits: u32,
    pub entropy: Option<Entropy<'e>>,
    pub st: &'a mut Resume,
    pub resumable: bool,
}

const LZ77_DISTANCE_OFFSETS: [[i8; 2]; NUM_SHORT_DISTANCES as usize] = [
    [0, 1],
    [1, 0],
    [1, 1],
    [-1, 1],
    [0, 2],
    [2, 0],
    [1, 2],
    [-1, 2],
    [2, 1],
    [-2, 1],
    [2, 2],
    [-2, 2],
    [0, 3],
    [3, 0],
    [1, 3],
    [-1, 3],
    [3, 1],
    [-3, 1],
    [2, 3],
    [-2, 3],
    [3, 2],
    [-3, 2],
    [0, 4],
    [4, 0],
    [1, 4],
    [-1, 4],
    [4, 1],
    [-4, 1],
    [3, 3],
    [-3, 3],
    [2, 4],
    [-2, 4],
    [4, 2],
    [-4, 2],
    [0, 5],
    [3, 4],
    [-3, 4],
    [4, 3],
    [-4, 3],
    [5, 0],
    [1, 5],
    [-1, 5],
    [5, 1],
    [-5, 1],
    [2, 5],
    [-2, 5],
    [5, 2],
    [-5, 2],
    [4, 4],
    [-4, 4],
    [3, 5],
    [-3, 5],
    [5, 3],
    [-5, 3],
    [0, 6],
    [6, 0],
    [1, 6],
    [-1, 6],
    [6, 1],
    [-6, 1],
    [2, 6],
    [-2, 6],
    [6, 2],
    [-6, 2],
    [4, 5],
    [-4, 5],
    [5, 4],
    [-5, 4],
    [3, 6],
    [-3, 6],
    [6, 3],
    [-6, 3],
    [0, 7],
    [7, 0],
    [1, 7],
    [-1, 7],
    [5, 5],
    [-5, 5],
    [7, 1],
    [-7, 1],
    [4, 6],
    [-4, 6],
    [6, 4],
    [-6, 4],
    [2, 7],
    [-2, 7],
    [7, 2],
    [-7, 2],
    [3, 7],
    [-3, 7],
    [7, 3],
    [-7, 3],
    [5, 6],
    [-5, 6],
    [6, 5],
    [-6, 5],
    [8, 0],
    [4, 7],
    [-4, 7],
    [7, 4],
    [-7, 4],
    [8, 1],
    [8, 2],
    [6, 6],
    [-6, 6],
    [8, 3],
    [5, 7],
    [-5, 7],
    [7, 5],
    [-7, 5],
    [8, 4],
    [6, 7],
    [-6, 7],
    [7, 6],
    [-7, 6],
    [8, 5],
    [7, 7],
    [-7, 7],
    [8, 6],
    [8, 7],
];

#[inline(always)]
fn cache_slot(value: u32, bits: u32) -> usize {
    (0x1E35_A7BDu32.wrapping_mul(value) >> (32 - bits)) as usize
}

#[inline(always)]
fn cache_value(pixel: u32) -> u32 {
    u32::from_be_bytes(pixel.to_ne_bytes())
}

#[inline(always)]
fn cache_fill(
    cache: &mut [u32],
    bits: u32,
    pixels: &[u32],
    from: usize,
    to: usize,
) -> usize {
    if from >= to {
        return from;
    }
    for &px in &pixels[from..to] {
        let v = cache_value(px);

        cache[cache_slot(v, bits)] = v;
    }
    to
}

#[inline(always)]
fn backward_reference(
    coded: u32,
    length: u32,
    width: usize,
    pos: usize,
    total: usize,
) -> Result<(usize, usize)> {
    let distance = if coded <= NUM_SHORT_DISTANCES {
        let [x, y] = LZ77_DISTANCE_OFFSETS[coded as usize - 1];

        (i32::from(x) + i32::from(y) * width as i32).max(1) as usize
    } else {
        (coded - NUM_SHORT_DISTANCES) as usize
    };
    let length = length as usize;

    if distance > pos || length > total - pos {
        return Err(Error::InvalidData);
    }
    Ok((distance, length))
}

/// Copies between slices of the same length in 32-byte pieces, the last of
/// which ends at the end and may copy some of the one before it again. A
/// copy shorter than a piece takes two overlapping halves, or quarters, and
/// so on. Most copies are a few dozen pixels or fewer, which a call to
/// `memcpy` takes longer to set up than to do.
#[inline(always)]
fn copy_disjoint<T: Copy>(dst: &mut [T], src: &[T]) {
    let n = dst.len();
    let piece = (32 / std::mem::size_of::<T>()).max(1);

    if n >= piece {
        for (d, s) in dst.chunks_exact_mut(piece).zip(src.chunks_exact(piece)) {
            d.copy_from_slice(s);
        }
        dst[n - piece..].copy_from_slice(&src[n - piece..]);
        return;
    }

    let mut part = piece / 2;

    while part >= 4 {
        if n >= part {
            dst[..part].copy_from_slice(&src[..part]);
            dst[n - part..].copy_from_slice(&src[n - part..]);
            return;
        }
        part /= 2;
    }
    if n != 0 {
        dst[0] = src[0];
        dst[n / 2] = src[n / 2];
        dst[n - 1] = src[n - 1];
    }
}

/// `copy_disjoint`, for a run of one value.
#[inline(always)]
fn fill_pieces<T: Copy>(dst: &mut [T], v: T) {
    let n = dst.len();
    let piece = (32 / std::mem::size_of::<T>()).max(1);

    if n >= piece {
        for d in dst.chunks_exact_mut(piece) {
            d.fill(v);
        }
        dst[n - piece..].fill(v);
        return;
    }

    let mut part = piece / 2;

    while part >= 4 {
        if n >= part {
            dst[..part].fill(v);
            dst[n - part..].fill(v);
            return;
        }
        part /= 2;
    }
    if n != 0 {
        dst[0] = v;
        dst[n / 2] = v;
        dst[n - 1] = v;
    }
}

#[inline(always)]
fn copy_block<T: Copy>(pixels: &mut [T], pos: usize, dist: usize, length: usize) {
    if dist >= length {
        let (done, rest) = pixels.split_at_mut(pos);

        copy_disjoint(&mut rest[..length], &done[pos - dist..][..length]);
        return;
    }
    if dist == 1 {
        let v = pixels[pos - 1];

        fill_pieces(&mut pixels[pos..][..length], v);
        return;
    }
    copy_repeating(pixels, pos, dist, length);
}

/// A reference that overlaps its source further back than one pixel. Out of
/// line, so that its calls to `memcpy` stay out of the loops that inline
/// `copy_block`.
#[inline(never)]
fn copy_repeating<T: Copy>(pixels: &mut [T], pos: usize, dist: usize, length: usize) {
    let mut i = 0;

    // The source grows with the output, so short patterns take logarithmically
    // many copies while each individual copy remains non-overlapping.
    while i < length {
        let step = (dist + i).min(length - i);
        let (done, rest) = pixels.split_at_mut(pos + i);

        rest[..step].copy_from_slice(&done[pos - dist..][..step]);
        i += step;
    }
}

#[inline(always)]
fn resolve<'a>(
    hg: &HTreeGroup,
    arena: &'a [u32],
) -> [Tree<'a>; HUFFMAN_CODES_PER_META_CODE] {
    [
        hg.trees[0].tree(arena),
        hg.trees[1].tree(arena),
        hg.trees[2].tree(arena),
        hg.trees[3].tree(arena),
        hg.trees[4].tree(arena),
    ]
}

// LZ77 offsets index the coded raster, including when a palette reduces its
// width. An external row may have both spare pixels and caller-owned padding.
pub(super) trait Pixels {
    fn store(&mut self, pos: usize, px: u32);
    fn copy_match(&mut self, pos: usize, distance: usize, length: usize);
    fn cache_fill(&self, cache: &mut [u32], bits: u32, from: usize, to: usize)
        -> usize;
}

impl Pixels for [u32] {
    #[inline(always)]
    fn store(&mut self, pos: usize, px: u32) {
        self[pos] = px;
    }

    #[inline(always)]
    fn copy_match(&mut self, pos: usize, distance: usize, length: usize) {
        copy_block(self, pos, distance, length);
    }

    #[inline(always)]
    fn cache_fill(
        &self,
        cache: &mut [u32],
        bits: u32,
        from: usize,
        to: usize,
    ) -> usize {
        cache_fill(cache, bits, self, from, to)
    }
}

pub(super) struct StridedPixels<'a> {
    pub data: &'a mut [u8],
    pub width: usize,
    pub stride: usize,
}

impl StridedPixels<'_> {
    fn offset(&self, pos: usize) -> usize {
        (pos / self.width) * self.stride + (pos % self.width) * 4
    }
}

impl Pixels for StridedPixels<'_> {
    fn store(&mut self, pos: usize, px: u32) {
        let at = self.offset(pos);
        self.data[at..at + 4].copy_from_slice(&px.to_ne_bytes());
    }

    fn copy_match(&mut self, mut pos: usize, distance: usize, mut length: usize) {
        while length != 0 {
            let src = pos - distance;
            let n = length
                .min(distance)
                .min(self.width - src % self.width)
                .min(self.width - pos % self.width);
            let from = self.offset(src);
            let to = self.offset(pos);
            self.data.copy_within(from..from + 4 * n, to);
            pos += n;
            length -= n;
        }
    }

    fn cache_fill(
        &self,
        cache: &mut [u32],
        bits: u32,
        mut from: usize,
        to: usize,
    ) -> usize {
        while from < to {
            let n = (to - from).min(self.width - from % self.width);
            let at = self.offset(from);
            for &px in self.data[at..at + 4 * n].as_chunks::<4>().0 {
                let argb = u32::from_be_bytes(px);
                cache[cache_slot(argb, bits)] = argb;
            }
            from += n;
        }
        to
    }
}

pub(super) fn decode_pixels(
    pixels: &mut (impl Pixels + ?Sized),
    args: Args<'_, '_>,
) -> Result<Status> {
    crate::cpu::decoder_kernel(
        #[inline(always)]
        || {
            // Most images have no fused tables, and their bulk loop does not look
            // for one at every pixel.
            let fused = args.groups.iter().any(|hg| hg.fused.is_some());

            match (args.resumable, fused) {
                (true, true) => run::<true, true>(pixels, args),
                (true, false) => run::<true, false>(pixels, args),
                (false, true) => run::<false, true>(pixels, args),
                (false, false) => run::<false, false>(pixels, args),
            }
        },
    )
}

#[inline(always)]
fn run<const RESUMABLE: bool, const FUSED: bool>(
    pixels: &mut (impl Pixels + ?Sized),
    args: Args<'_, '_>,
) -> Result<Status> {
    // Specializing the bulk loop for cacheless images improves x86 codegen,
    // but slows down the AArch64 literal loop even when no cache is used.
    if !cfg!(target_arch = "aarch64") && args.cache_bits == 0 {
        run_pixels::<RESUMABLE, FUSED, false>(pixels, args)
    } else {
        run_pixels::<RESUMABLE, FUSED, true>(pixels, args)
    }
}

#[inline(always)]
fn run_pixels<const RESUMABLE: bool, const FUSED: bool, const CACHE: bool>(
    pixels: &mut (impl Pixels + ?Sized),
    args: Args<'_, '_>,
) -> Result<Status> {
    let Args {
        gb,
        buf,
        width,
        height,
        groups,
        arena,
        cache,
        cache_bits,
        entropy,
        st,
        ..
    } = args;

    let cache_bits = if CACHE { cache_bits } else { 0 };
    let total = width.checked_mul(height).ok_or(Error::TooLarge)?;
    let multi_group = groups.len() > 1;
    let map = GroupMap::new(entropy, groups);
    let huff_mask = map.mask;

    let mut pos = 0usize;
    let mut cached = 0usize;
    let mut x = 0i32;
    let mut y = 0i32;
    let mut hgi = 0usize;

    if RESUMABLE {
        pos = st.pos;
        cached = st.cached;
        x = st.x;
        y = st.y;
        hgi = st.hg;
    }

    let mut hg = &groups[hgi];
    let mut trees = resolve(hg, arena);

    // The bulk of the stream cannot run out mid-pixel, so it needs none of
    // the end-of-stream checks or snapshots below.
    if let Some(mut f) = gb.fast(buf) {
        let limit = buf.len() - FAST_MARGIN;

        // The cache takes each pixel as it is made, rather than in a batch
        // before the next lookup: the pixel is still in a register, and a
        // lookup does not wait on the stores of a batch just before it.
        if cache_bits != 0 {
            cached = pixels.cache_fill(cache, cache_bits, cached, pos);
        }
        while pos < total && f.pos() <= limit {
            if x & huff_mask == 0 {
                hgi = map.at(x, y);
                hg = &groups[hgi];
            }
            let v = if let Some(at) = hg.fused.filter(|_| FUSED) {
                let fused = arena[at as usize + (f.peek() as usize & PACKED_MASK)];

                if fused & super::huffman::GREEN_ONLY != 0 {
                    f.refill(buf);
                    f.consume(fused & 15);
                    fused >> 8
                } else if fused != 0 {
                    f.refill(buf);
                    f.consume_entry(fused);

                    let px = u32::from_ne_bytes([
                        hg.literal[0],
                        (fused >> 8) as u8,
                        (fused >> 16) as u8,
                        (fused >> 24) as u8,
                    ]);

                    pixels.store(pos, px);
                    if cache_bits != 0 {
                        let argb = cache_value(px);

                        cache[cache_slot(argb, cache_bits)] = argb;
                    }
                    pos += 1;
                    x += 1;
                    if x == width as i32 {
                        x = 0;
                        y += 1;
                    }
                    continue;
                } else {
                    hg.trees[HUFF_IDX_GREEN].read_fast::<true>(arena, &mut f, buf)
                }
            } else {
                hg.trees[HUFF_IDX_GREEN].read_fast::<true>(arena, &mut f, buf)
            };

            if v < NUM_LITERAL_CODES {
                let mut px;

                if hg.trivial_literal {
                    px = hg.literal;
                } else {
                    let packed = match hg.packed {
                        Some(at) => {
                            arena[at as usize + (f.peek() as usize & PACKED_MASK)]
                        }
                        None => 0,
                    };

                    if packed != 0 {
                        f.consume_entry(packed);
                        px = [
                            (packed >> 16) as u8,
                            (packed >> 8) as u8,
                            0,
                            (packed >> 24) as u8,
                        ];
                    } else {
                        let r = hg.trees[HUFF_IDX_RED]
                            .read_fast::<false>(arena, &mut f, buf);
                        let b = hg.trees[HUFF_IDX_BLUE]
                            .read_fast::<true>(arena, &mut f, buf);
                        let a = hg.trees[HUFF_IDX_ALPHA]
                            .read_fast::<false>(arena, &mut f, buf);

                        px = [a as u8, r as u8, 0, b as u8];
                    }
                }
                px[2] = v as u8;
                pixels.store(pos, u32::from_ne_bytes(px));
                if cache_bits != 0 {
                    let argb = u32::from_be_bytes(px);

                    cache[cache_slot(argb, cache_bits)] = argb;
                }
                pos += 1;
                x += 1;
                if x == width as i32 {
                    x = 0;
                    y += 1;
                }
            } else if v < NUM_LITERAL_CODES + NUM_LENGTH_CODES {
                let length = extend_fast(&mut f, v - NUM_LITERAL_CODES);
                let prefix =
                    hg.trees[HUFF_IDX_DIST].read_fast::<true>(arena, &mut f, buf);

                if prefix > 39 {
                    crate::log::error_args(format_args!(
                        "distance prefix code too large: {prefix}"
                    ));
                    return Err(Error::InvalidData);
                }

                let coded = extend_fast(&mut f, prefix);
                let (distance, length) =
                    backward_reference(coded, length, width, pos, total)?;

                pixels.copy_match(pos, distance, length);
                if cache_bits != 0 {
                    // A copy longer than its distance repeats its last
                    // `distance` pixels, which leave the cache as the whole
                    // copy would.
                    let end = pos + length;

                    pixels.cache_fill(
                        cache,
                        cache_bits,
                        end - length.min(distance),
                        end,
                    );
                }
                pos += length;
                x += length as i32;
                while x >= width as i32 {
                    x -= width as i32;
                    y += 1;
                }
                if multi_group && x & huff_mask != 0 {
                    hgi = map.at(x, y);
                    hg = &groups[hgi];
                }
            } else {
                let slot = (v - (NUM_LITERAL_CODES + NUM_LENGTH_CODES)) as usize;

                if cache_bits == 0 {
                    crate::log::error("color cache not found");
                    return Err(Error::InvalidData);
                }
                if slot >= 1 << cache_bits {
                    crate::log::error("color cache index out-of-bounds");
                    return Err(Error::InvalidData);
                }
                let argb = cache[slot];

                pixels.store(pos, u32::from_ne_bytes(argb.to_be_bytes()));
                cache[cache_slot(argb, cache_bits)] = argb;
                pos += 1;
                x += 1;
                if x == width as i32 {
                    x = 0;
                    y += 1;
                }
            }
        }
        if cache_bits != 0 {
            cached = pos;
        }
        gb.resume(&f, buf);
        trees = resolve(hg, arena);
    }

    let mut snap = *gb;
    let mut near = false;

    macro_rules! suspend {
        () => {{
            *gb = snap;
            st.pos = pos;
            st.cached = cached;
            st.x = x;
            st.y = y;
            st.hg = hgi;
            st.rows_done = y;
            return Ok(Status::NeedMore);
        }};
    }

    while pos < total {
        if !RESUMABLE && gb.is_eos(buf) {
            return Err(Error::InvalidData);
        }
        if RESUMABLE {
            near = gb.left(buf) <= TAIL_MARGIN;
            if near {
                snap = *gb;
            }
        }

        if x & huff_mask == 0 {
            hgi = map.at(x, y);
            hg = &groups[hgi];
            trees = resolve(hg, arena);
        }
        gb.fill(buf);

        let v = trees[HUFF_IDX_GREEN].read(gb);

        if v < NUM_LITERAL_CODES {
            let mut px;

            if hg.trivial_literal {
                if RESUMABLE && near && gb.is_eos(buf) {
                    suspend!();
                }
                px = hg.literal;
                px[2] = v as u8;
            } else {
                let r = trees[HUFF_IDX_RED].read(gb);

                gb.fill(buf);

                let b = trees[HUFF_IDX_BLUE].read(gb);
                let a = trees[HUFF_IDX_ALPHA].read(gb);

                if RESUMABLE && near && gb.is_eos(buf) {
                    suspend!();
                }
                px = [a as u8, r as u8, v as u8, b as u8];
            }
            pixels.store(pos, u32::from_ne_bytes(px));
            pos += 1;
            x += 1;
            if x == width as i32 {
                x = 0;
                y += 1;
                if cache_bits != 0 {
                    cached = pixels.cache_fill(cache, cache_bits, cached, pos);
                }
            }
        } else if v < NUM_LITERAL_CODES + NUM_LENGTH_CODES {
            let prefix = v - NUM_LITERAL_CODES;
            let length = extend(gb, buf, prefix);
            let prefix = trees[HUFF_IDX_DIST].read(gb);

            gb.fill(buf);
            if prefix > 39 {
                crate::log::error_args(format_args!(
                    "distance prefix code too large: {prefix}"
                ));
                return Err(Error::InvalidData);
            }

            let coded = extend(gb, buf, prefix);

            if RESUMABLE && near && gb.is_eos(buf) {
                suspend!();
            }

            let (distance, length) =
                backward_reference(coded, length, width, pos, total)?;

            pixels.copy_match(pos, distance, length);
            pos += length;
            x += length as i32;
            while x >= width as i32 {
                x -= width as i32;
                y += 1;
            }
            if multi_group && x & huff_mask != 0 {
                hgi = map.at(x, y);
                hg = &groups[hgi];
                trees = resolve(hg, arena);
            }
            if cache_bits != 0 {
                cached = pixels.cache_fill(cache, cache_bits, cached, pos);
            }
        } else {
            let slot = (v - (NUM_LITERAL_CODES + NUM_LENGTH_CODES)) as usize;

            if RESUMABLE && near && gb.is_eos(buf) {
                suspend!();
            }
            if cache_bits == 0 {
                crate::log::error("color cache not found");
                return Err(Error::InvalidData);
            }
            if slot >= 1 << cache_bits {
                crate::log::error("color cache index out-of-bounds");
                return Err(Error::InvalidData);
            }
            cached = pixels.cache_fill(cache, cache_bits, cached, pos);
            pixels.store(pos, u32::from_ne_bytes(cache[slot].to_be_bytes()));
            pos += 1;
            x += 1;
            if x == width as i32 {
                x = 0;
                y += 1;
            }
        }
    }
    /* Match libwebp: only complete-input overruns are errors here. */
    if !RESUMABLE && gb.is_eos(buf) {
        crate::log::error("image data runs past the end of the chunk");
        return Err(Error::InvalidData);
    }
    st.rows_done = y;
    Ok(Status::Done)
}

pub struct AlphaArgs<'a, 'e> {
    pub gb: &'a mut BitReader,
    pub buf: &'a [u8],
    pub pixels: &'a mut [u8],
    pub width: usize,
    pub groups: &'a [HTreeGroup],
    pub arena: &'a [u32],
    pub entropy: Option<Entropy<'e>>,
}

pub fn decode_alpha_pixels(args: AlphaArgs<'_, '_>) -> Result<()> {
    let AlphaArgs {
        gb,
        buf,
        pixels,
        width,
        groups,
        arena,
        entropy,
    } = args;

    let total = pixels.len();
    let multi_group = groups.len() > 1;
    let map = GroupMap::new(entropy, groups);
    let huff_mask = map.mask;

    let mut pos = 0usize;
    let mut x = 0i32;
    let mut y = 0i32;
    let mut trees = resolve(&groups[0], arena);

    while pos < total {
        if gb.is_eos(buf) {
            return Err(Error::InvalidData);
        }
        if x & huff_mask == 0 {
            trees = resolve(&groups[map.at(x, y)], arena);
        }
        gb.fill(buf);

        let v = trees[HUFF_IDX_GREEN].read(gb);

        if v < NUM_LITERAL_CODES {
            pixels[pos] = v as u8;
            pos += 1;
            x += 1;
            if x == width as i32 {
                x = 0;
                y += 1;
            }
        } else if v < NUM_LITERAL_CODES + NUM_LENGTH_CODES {
            let prefix = v - NUM_LITERAL_CODES;
            let length = extend(gb, buf, prefix);
            let prefix = trees[HUFF_IDX_DIST].read(gb);

            gb.fill(buf);
            if prefix > 39 {
                crate::log::error_args(format_args!(
                    "distance prefix code too large: {prefix}"
                ));
                return Err(Error::InvalidData);
            }

            let coded = extend(gb, buf, prefix);
            let (distance, length) =
                backward_reference(coded, length, width, pos, total)?;

            copy_block(pixels, pos, distance, length);
            pos += length;
            x += length as i32;
            while x >= width as i32 {
                x -= width as i32;
                y += 1;
            }
            if multi_group && x & huff_mask != 0 {
                trees = resolve(&groups[map.at(x, y)], arena);
            }
        } else {
            crate::log::error("color cache not found");
            return Err(Error::InvalidData);
        }
    }
    if gb.is_eos(buf) {
        crate::log::error("alpha data runs past the end of the chunk");
        return Err(Error::InvalidData);
    }
    Ok(())
}

#[inline(always)]
fn extend(gb: &mut BitReader, buf: &[u8], prefix: u32) -> u32 {
    if prefix < 4 {
        return prefix + 1;
    }
    let extra_bits = (prefix - 2) >> 1;
    let offset = (2 + (prefix & 1)) << extra_bits;

    offset + gb.bits(buf, extra_bits) + 1
}

#[inline(always)]
fn extend_fast(f: &mut Fast, prefix: u32) -> u32 {
    if prefix < 4 {
        return prefix + 1;
    }
    let extra_bits = (prefix - 2) >> 1;
    let offset = (2 + (prefix & 1)) << extra_bits;

    offset + f.bits(extra_bits) + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_overlaps<T: Copy + Eq + std::fmt::Debug>(seed: [T; 64]) {
        for dist in 1..=seed.len() {
            for length in (0..=256).chain([4095, 4096]) {
                let mut actual = vec![seed[0]; seed.len() + length + 8];
                actual[..seed.len()].copy_from_slice(&seed);
                let mut expected = actual.clone();

                for i in seed.len()..seed.len() + length {
                    expected[i] = expected[i - dist];
                }
                copy_block(&mut actual, seed.len(), dist, length);
                assert_eq!(actual, expected, "distance {dist}, length {length}");
            }
        }
    }

    #[test]
    fn overlapping_copies_match_the_pixel_at_a_time_definition() {
        check_overlaps(std::array::from_fn(|i| i as u8));
        check_overlaps(std::array::from_fn(|i| 0x1234_5600u32 + i as u32));
    }

    #[test]
    fn a_reference_that_reaches_back_further_than_it_is_long_is_a_copy() {
        let mut px = [1u32, 2, 3, 4, 0, 0];

        copy_block(&mut px, 4, 4, 2);
        assert_eq!(px, [1, 2, 3, 4, 1, 2]);
    }

    #[test]
    fn a_one_pixel_run_repeats() {
        let mut px = [7u32, 0, 0, 0];

        copy_block(&mut px, 1, 1, 3);
        assert_eq!(px, [7, 7, 7, 7]);
    }

    #[test]
    fn an_overlapping_reference_repeats_its_own_output() {
        let mut px = [1u32, 2, 3, 0, 0, 0, 0, 0];

        copy_block(&mut px, 3, 3, 5);
        assert_eq!(px, [1, 2, 3, 1, 2, 3, 1, 2]);
    }

    #[test]
    fn the_last_period_of_a_copy_leaves_the_cache_as_the_whole_copy_does() {
        let seed: [u32; 16] =
            std::array::from_fn(|i| (i as u32).wrapping_mul(0x9E37_79B9));

        for bits in [1, 2, 4] {
            for dist in 1..=seed.len() {
                for length in 1..40 {
                    let mut px = vec![0u32; seed.len() + length];
                    let pos = seed.len();

                    px[..pos].copy_from_slice(&seed);
                    copy_block(&mut px, pos, dist, length);

                    let mut want = vec![0u32; 1 << bits];
                    let mut got = want.clone();
                    let end = pos + length;

                    cache_fill(&mut want, bits, &px, 0, end);
                    cache_fill(&mut got, bits, &px, 0, pos);
                    cache_fill(&mut got, bits, &px, end - length.min(dist), end);
                    assert_eq!(
                        got, want,
                        "bits {bits}, distance {dist}, length {length}"
                    );
                }
            }
        }
    }
}
