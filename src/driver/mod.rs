pub mod anim;
pub mod convert;
pub mod export;
pub mod lossy;
pub mod slot;

use crate::anim::AnimState;
use crate::bits::rl32;
use crate::container::{
    self, Coding, Info, Raw, Scan, METADATA_NB, TAG_ALPH, TAG_ANMF, TAG_VP8, TAG_VP8L,
};
use crate::dsp::filters::FilterDsp;
use crate::dsp::rescale::RescaleDsp;
use crate::dsp::vp8l::Vp8lDsp;
use crate::dsp::yuv::YuvDsp;
use crate::error::Error;
use crate::handout::{Handout, RowSink};
use crate::image::Format;
use crate::info::{FrameInfo, ImageInfo};
use crate::input::Input;
use crate::options::{Options, UvMode};
use crate::picture::{Buffer, Frame, PlaneRef};
use crate::rescale::Scratches;
use crate::vp8l::Output as Lossless;

use self::slot::FrameSlot;

use self::convert::{
    ensure_yuva_rows, format_is_packed, format_is_premultiplied, format_valid,
};
use self::export::{
    export_external_planar_rows, export_own, export_packed, export_still_lossless,
    export_still_packed, ExportSettings, ExportTargets, RowTargets,
};

pub const FORMAT_NONE: i32 = -1;

pub const ANIM_COMPOSITED: i32 = 0;
pub const ANIM_SUBFRAME: i32 = 1;

pub type Failure = (&'static str, Error);

pub fn described((message, e): Failure) -> String {
    format!("{message} ({})", e.message())
}

pub(crate) struct StillLatch<'a> {
    still_done: &'a mut bool,
    still_lossless: &'a mut bool,
    converted_rows: &'a mut i32,
    converted_format: &'a mut Option<i32>,
}

#[derive(Default)]
pub struct Decoder<'a> {
    /// What the frame being worked on has produced. A still uses this and
    /// nothing else; an animation fills it from the batch decoded ahead.
    pub(crate) frame: slot::FrameSlot,
    pub(crate) ldsp: Vp8lDsp,
    pub(crate) ydsp: YuvDsp,
    pub(crate) rdsp: RescaleDsp,
    pub(crate) fdsp: FilterDsp,
    pub(crate) out_format: OutFormat,
    pub(crate) options: Options,
    pub(crate) allow_missing_final_padding: bool,
    /* options.n_threads resolved once, so the decode paths need not ask
     * the machine how many processors it has for every frame. */
    pub(crate) threads: Threads,

    pub(crate) input: Input<'a>,
    pub(crate) pos: usize,
    pub(crate) end: usize,
    pub(crate) scan: Scan,
    pub(crate) animation: bool,
    pub(crate) still_done: bool,
    still_ready: Option<Source>,
    // A later partial_picture can reconstruct a directly delivered still
    // from its input without retaining a reference to the caller's pixels.
    delivered_lossless: Option<LosslessChunk>,
    pub(crate) vp8_active: bool,
    pub(crate) still_lossy: bool,
    pub(crate) alpha_pending: bool,
    pub(crate) converted_rows: i32,
    pub(crate) converted_format: Option<i32>,
    pub(crate) still_lossless: bool,
    pub(crate) canvas_width: i32,
    pub(crate) canvas_height: i32,

    pub(crate) output: Buffer,
    pub(crate) transformed: Buffer,
    pub(crate) rescale: Scratches,

    /// Frames decoded before the walk has reached them. Compositing still
    /// happens in order, on this thread.
    pub(crate) ahead: slot::Ahead,

    pub(crate) canvas: Buffer,
    pub(crate) subframe_out: Option<Source>,
    pub(crate) anim_mode: i32,
    pub(crate) anim: AnimState,
    pub(crate) clear_argb: [u8; 4],
    pub(crate) clear_yuva: ClearYuva,

    pub(crate) anim_loop_count: i32,
    pub(crate) anim_frame_count: i32,
    pub(crate) anim_background_argb: u32,
    pub(crate) frame_duration: i32,
    pub(crate) frame_timestamp: i64,

    pub(crate) info_has_alpha: bool,
    pub(crate) info_coding: Coding,

    pub(crate) meta: [Option<Vec<u8>>; METADATA_NB],

    pub(crate) opened: bool,
    pub(crate) streaming: bool,
    pub(crate) eos: bool,
    pub(crate) headers_valid: bool,
    pub(crate) truncated: bool,
    pub(crate) input_mode: InputMode,

    pub(crate) sink: Option<Box<dyn RowSink>>,

    pub(crate) status: Option<Error>,
    pub(crate) error: Vec<u8>,
}

pub(crate) const ALPHA_COMPRESSION_NONE: i32 = 0;
pub(crate) const ALPHA_COMPRESSION_VP8L: i32 = 1;
const ALPHA_PREPROCESSED_LEVELS: i32 = 1;

const ERROR_MAX: usize = 128;

/* Each carries a default that is not the zero value, so that a derived
 * Default for the decoder is the same decoder new() hands out. */

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct OutFormat(pub i32);

impl Default for OutFormat {
    fn default() -> Self {
        Self(FORMAT_NONE)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Threads(pub usize);

impl Default for Threads {
    fn default() -> Self {
        Self(crate::task::resolve(0))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ClearYuva(pub [u8; 4]);

impl Default for ClearYuva {
    fn default() -> Self {
        Self([16, 128, 128, 0])
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum InputMode {
    #[default]
    Untouched,
    Append,
    Update,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Source {
    Lossy,
    Lossless,
    Converted,
    Canvas,
    #[default]
    None,
}

#[derive(Clone, Copy)]
struct LosslessChunk {
    offset: usize,
    size: usize,
}

enum Next {
    Decoded(Source),
    Lossless(LosslessChunk),
}

pub(crate) fn lossy_view<'a>(
    vp8: Option<&'a crate::vp8::Decoder>,
    alpha: &'a [u8],
    has_alpha: bool,
    width: i32,
    height: i32,
) -> Frame<'a> {
    let mut plane = [PlaneRef::borrowed(&[], 0); 4];

    if let Some(vp8) = vp8 {
        for (p, out) in plane.iter_mut().enumerate().take(3) {
            let g = vp8.picture.planes[p];
            let data = vp8.picture.plane(p);

            *out = PlaneRef::borrowed(&data[g.origin.min(data.len())..], g.stride);
        }
    }

    let format = if has_alpha {
        plane[3] = PlaneRef::borrowed(alpha, width.max(0) as usize);
        Format::Yuva420p
    } else {
        Format::Yuv420p
    };

    Frame::borrowed(plane, width, height, format)
}

pub(crate) fn lossless_view(
    vp8l: &crate::vp8l::Decoder,
    which: Option<Lossless>,
) -> Frame<'_> {
    match which.and_then(|which| vp8l.view(which)) {
        Some(frame) => frame,
        None => empty_view(),
    }
}

pub(crate) fn empty_view<'a>() -> Frame<'a> {
    Frame::packed(&[], 0, 0, 0, Format::Argb)
}

/// Everything but the canvas comes out of the frame that produced it; the
/// canvas belongs to the animation rather than to any one frame.
pub(crate) fn source_view<'a>(
    which: Source,
    frame: &'a FrameSlot,
    canvas: Option<&'a Buffer>,
) -> Frame<'a> {
    match which {
        Source::Canvas => canvas.map_or_else(empty_view, Buffer::frame),
        which => frame.view(which),
    }
}

impl<'a> Decoder<'a> {
    pub fn input_bytes(&self) -> &[u8] {
        self.input.bytes()
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn fail(&mut self, message: &'static str, e: Error) -> Error {
        self.status = Some(e);
        self.error.clear();
        self.error
            .extend_from_slice(described((message, e)).as_bytes());
        self.error.truncate(ERROR_MAX - 1);
        self.error.push(0);
        e
    }

    pub(crate) fn scanned(&self) -> Info {
        *self.scan.info()
    }

    pub(crate) fn file_at(&self, offset: usize) -> &[u8] {
        self.input.at(offset)
    }

    #[inline]
    pub fn require_open(&self) -> Result<(), Failure> {
        if !self.opened {
            return Err(("no file opened", Error::InvalidArgument));
        }
        Ok(())
    }

    pub(crate) fn frame_of(&self, which: Source) -> Frame<'_> {
        source_view(which, &self.frame, Some(&self.canvas))
    }

    pub(crate) fn lossless_decode(
        &mut self,
        offset: usize,
        size: usize,
    ) -> Result<(), Error> {
        let (frame, _, env) = self.frame_parts();

        frame.lossless_decode(&env, offset, size)
    }

    /// Whether the output format on its own decides an animation frame must
    /// be ARGB before it is composited. Where it does not, the canvas does,
    /// and only the walk over the frames knows what the canvas holds.
    pub(crate) fn frame_to_argb(&self) -> bool {
        self.animation && format_is_packed(self.out_format.0)
    }

    /// Whether a frame is premultiplied before it is composited, which is
    /// what libwebp does.
    pub(crate) fn frame_premultiply(&self) -> bool {
        self.animation
            && format_is_premultiplied(self.out_format.0)
            && !(convert::premultiply_after_pack(self.animation, self.anim_mode)
                && convert::format_bpp(self.out_format.0) == 2)
    }

    pub(crate) fn export_settings(&self) -> ExportSettings {
        ExportSettings {
            out_format: self.out_format.0,
            premultiply: format_is_premultiplied(self.out_format.0),
            animation: self.animation,
            anim_mode: self.anim_mode,
            duration: self.frame_duration,
            pos_x: self.anim.pos_x,
            pos_y: self.anim.pos_y,
            anmf_flags: self.anim.anmf_flags,
            has_alpha: if self.animation {
                self.anim.frame_has_alpha
            } else {
                self.frame.has_alpha || self.frame.lossless_has_alpha
            },
            timestamp: self.frame_timestamp - self.frame_duration as i64,
            threads: self.ahead.walk_threads(self.threads.0),
        }
    }

    pub(crate) fn export_parts(
        &mut self,
        which: Source,
    ) -> (ExportTargets<'_>, Frame<'_>) {
        let (targets, img, _) = self.export_parts_latched(which);

        (targets, img)
    }

    fn export_parts_latched(
        &mut self,
        which: Source,
    ) -> (ExportTargets<'_>, Frame<'_>, StillLatch<'_>) {
        let Self {
            still_done,
            still_lossless,
            converted_rows,
            converted_format,
            ydsp,
            rdsp,
            options,
            rescale,
            transformed,
            output,
            sink,
            frame,
            canvas,
            ..
        } = self;
        let img = source_view(which, frame, Some(canvas));

        (
            ExportTargets {
                dsp: ydsp,
                rdsp,
                options,
                rescale,
                transformed,
                output,
                ext: sink.as_deref_mut(),
            },
            img,
            StillLatch {
                still_done,
                still_lossless,
                converted_rows,
                converted_format,
            },
        )
    }

    #[inline(never)]
    fn export_complete_still_lossless<'o>(
        &'o mut self,
        out: &mut Handout<'o>,
    ) -> Result<(), Error> {
        let set = self.export_settings();
        let (targets, img, latch) = self.export_parts_latched(Source::Lossless);
        let height = img.height;

        export_packed(&set, targets, img, out)?;

        *latch.still_done = true;
        *latch.still_lossless = true;
        *latch.converted_rows = height;
        // The full export can borrow its pixels. A later partial export must
        // populate its own buffer before reusing rows in the requested format.
        *latch.converted_format = None;
        Ok(())
    }

    pub(crate) fn row_parts(&mut self, which: Source) -> (RowTargets<'_>, Frame<'_>) {
        let (targets, img, _) = self.row_parts_latched(which);

        (targets, img)
    }

    fn row_parts_latched(
        &mut self,
        which: Source,
    ) -> (RowTargets<'_>, Frame<'_>, &mut bool) {
        let Self {
            still_done,
            ydsp,
            options,
            output,
            sink,
            converted_rows,
            converted_format,
            frame,
            ..
        } = self;
        let (img, converted) = frame.split_converted(which);

        (
            RowTargets {
                dsp: ydsp,
                options,
                output,
                converted,
                ext: sink.as_deref_mut(),
                converted_rows,
                converted_format,
            },
            img,
            still_done,
        )
    }

    fn anim_state_reset(&mut self) {
        self.frame.reset();
        self.ahead.clear();
        self.canvas.release();
        self.still_done = false;
        self.still_ready = None;
        self.delivered_lossless = None;
        self.vp8_active = false;
        self.still_lossy = false;
        self.alpha_pending = false;
        self.drop_converted_rows();
        self.still_lossless = false;
        self.subframe_out = None;
        self.anim = AnimState::default();
        self.frame_duration = 0;
        self.frame_timestamp = 0;
    }

    fn reset(&mut self) {
        self.meta = [None, None, None];
        self.anim_state_reset();
        self.frame.release();
        self.ahead.release();
        self.output.release();
        self.transformed.release();
        self.input.reset();
        self.scan.reset();
        self.pos = 0;
        self.end = 0;
        self.opened = false;
        self.streaming = false;
        self.eos = false;
        self.headers_valid = false;
        self.truncated = false;
        self.input_mode = InputMode::Untouched;
        self.animation = false;
        self.canvas_width = 0;
        self.canvas_height = 0;
        self.anim_loop_count = 0;
        self.anim_frame_count = 0;
        self.anim_background_argb = 0;
        self.clear_argb = [0; 4];
        self.clear_yuva = ClearYuva::default();
        self.info_has_alpha = false;
        self.info_coding = Coding::Unknown;
        self.status = None;
        self.error.clear();
    }

    fn file_compact(&mut self) {
        let mut keep = self
            .delivered_lossless
            .map_or(self.pos, |chunk| self.pos.min(chunk.offset));

        if self.alpha_pending && self.frame.alpha_data_offset < keep {
            keep = self.frame.alpha_data_offset;
        }
        self.input.compact(keep);
    }

    fn capture_metadata(&mut self) -> Result<(), Error> {
        let hs = self.scanned();

        for i in 0..METADATA_NB {
            let offset = hs.meta_offset[i];
            let bytes = hs.meta_size[i] as usize;

            if offset == 0 || self.meta[i].is_some() {
                continue;
            }
            // The scan records complete top-level chunks. Bound the source by
            // both the available input and the declared RIFF end before reserving.
            let window = self.input.chunk(offset, hs.end.saturating_sub(offset));
            let Some(payload) = window.get(..bytes) else {
                continue;
            };
            let mut copy = Vec::new();

            if copy.try_reserve_exact(payload.len()).is_err() {
                return Err(Error::NoMemory);
            }
            copy.extend_from_slice(payload);
            self.meta[i] = Some(copy);
        }
        Ok(())
    }

    fn rescan_headers(&mut self) -> Result<(), Error> {
        let base = self.input.discarded();
        let walked = self.scan.headers_with_padding(
            self.input.bytes(),
            base,
            self.streaming,
            true,
            self.allow_missing_final_padding && (!self.streaming || self.eos),
        );
        let meta = self.capture_metadata();

        walked?;
        meta?;

        let hs = self.scanned();

        self.end = hs.end;
        self.canvas_width = hs.width;
        self.canvas_height = hs.height;
        self.animation = hs.animation;
        self.anim_frame_count = hs.frame_count;
        self.anim_loop_count = hs.loop_count;
        self.anim_background_argb = hs.background_argb;
        self.info_has_alpha = hs.has_alpha;
        self.info_coding = hs.coding;
        self.truncated = hs.truncated;
        if !self.headers_valid {
            self.pos = if hs.raw == Raw::No { 12 } else { 0 };
            self.headers_valid = true;
        }
        Ok(())
    }

    fn check_final_headers(&mut self, message: &'static str) -> Result<(), Error> {
        let hs = self.scanned();

        if hs.truncated {
            return Err(self.fail(message, Error::Truncated));
        }
        if hs.images == 0 && hs.frame_count == 0 {
            return Err(self.fail("no image data found", Error::InvalidData));
        }
        Ok(())
    }

    fn opened_headers(&mut self) -> Result<(), Error> {
        let read = match self.rescan_headers() {
            Err(e) => Err(self.fail("cannot read headers", e)),
            Ok(()) => self.check_final_headers("file ends inside a chunk"),
        };

        if let Err(e) = read {
            self.input.reset();
            self.headers_valid = false;
            return Err(e);
        }
        self.opened = true;
        self.eos = true;
        Ok(())
    }

    pub fn open(&mut self, data: &[u8]) -> Result<(), Error> {
        self.reset();
        if let Err(e) = self.input.own(data) {
            return Err(self.fail("cannot buffer input", e));
        }
        self.opened_headers()
    }

    pub fn open_borrowed(&mut self, data: &'a [u8]) -> Result<(), Error> {
        self.reset();
        self.input.borrow(data);
        self.opened_headers()
    }

    pub fn open_stream(&mut self) -> Result<(), Error> {
        self.reset();
        self.opened = true;
        self.streaming = true;
        Ok(())
    }

    pub fn append(&mut self, data: &[u8]) -> Result<(), Error> {
        if !self.streaming || self.eos {
            return Err(self.fail("not an open stream", Error::InvalidArgument));
        }
        if data.is_empty() {
            return Ok(());
        }
        if self.input_mode == InputMode::Update {
            return Err(
                self.fail("cannot mix append and update", Error::InvalidArgument)
            );
        }
        self.input_mode = InputMode::Append;

        let data = &data[..self.riff_room(data).min(data.len())];

        if data.is_empty() {
            return Ok(());
        }
        self.file_compact();
        if let Err(e) = self.input.append(data) {
            return Err(self.fail("cannot buffer input", e));
        }

        match self.rescan_headers() {
            Err(Error::Truncated) | Ok(()) => {
                self.status = None;
                self.error.clear();
                Ok(())
            }
            Err(e) => {
                self.headers_valid = false;
                Err(self.fail("cannot read headers", e))
            }
        }
    }

    /// How many more bytes a stream can use. Nothing past the end its RIFF
    /// header declares is ever read, so those bytes are dropped rather than
    /// buffered, and a caller appending forever holds at most the file the
    /// header describes. A header split across appends is read from both.
    fn riff_room(&self, data: &[u8]) -> usize {
        let size = self.input.size();
        let end = self.scan.riff_end().or_else(|| {
            if size >= 12 {
                return None;
            }

            let mut head = [0u8; 12];
            let more = (12 - size).min(data.len());

            head[..size].copy_from_slice(&self.input.bytes()[..size]);
            head[size..size + more].copy_from_slice(&data[..more]);
            container::riff_end(&head[..size + more])
        });

        end.map_or(usize::MAX, |end| {
            usize::try_from(end.max(12).saturating_sub(size as u64))
                .unwrap_or(usize::MAX)
        })
    }

    /// Replaces the stream window; all previously supplied bytes must remain unchanged.
    pub fn update(&mut self, data: &'a [u8]) -> Result<(), Error> {
        self.update_with(data.len(), |input| input.borrow(data))
    }

    /// Replaces the stream window; its previously supplied prefix must be unchanged.
    pub fn update_owned(&mut self, data: Vec<u8>) -> Result<(), Error> {
        self.update_with(data.len(), move |input| input.replace_owned(data))
    }

    fn update_with(
        &mut self,
        len: usize,
        install: impl FnOnce(&mut Input<'a>),
    ) -> Result<(), Error> {
        if !self.streaming || self.eos {
            return Err(self.fail("not an open stream", Error::InvalidArgument));
        }
        if self.input_mode == InputMode::Append {
            return Err(
                self.fail("cannot mix append and update", Error::InvalidArgument)
            );
        }
        if len < self.input.size() {
            return Err(self.fail("stream buffer shrank", Error::InvalidArgument));
        }
        self.input_mode = InputMode::Update;
        install(&mut self.input);

        match self.rescan_headers() {
            Err(Error::Truncated) | Ok(()) => {
                self.status = None;
                self.error.clear();
                Ok(())
            }
            Err(e) => {
                self.input.reset();
                self.headers_valid = false;
                Err(self.fail("cannot read headers", e))
            }
        }
    }

    pub fn take_update_buffer(&mut self) -> Result<Vec<u8>, Error> {
        if !self.streaming || self.eos || self.input_mode != InputMode::Update {
            return Err(self.fail("not an updated stream", Error::InvalidArgument));
        }
        self.end = 0;
        Ok(self.input.take_owned())
    }

    pub fn end_of_stream(&mut self) -> Result<(), Error> {
        if !self.streaming {
            return Err(self.fail("not an open stream", Error::InvalidArgument));
        }
        self.eos = true;
        if let Err(e) = self.rescan_headers() {
            return Err(self.fail("cannot read headers", e));
        }
        self.check_final_headers("stream ended early")
    }
}

impl Decoder<'_> {
    pub fn set_core_options(&mut self, options: Options) -> Result<(), Error> {
        let bad_crop = options
            .crop
            .is_some_and(|(l, t, w, h)| l < 0 || t < 0 || w <= 0 || h <= 0);
        let bad_scale = options
            .scale
            .is_some_and(|(w, h)| w < 0 || h < 0 || (w == 0 && h == 0));

        if bad_crop || bad_scale || options.n_threads < 0 {
            return Err(self.fail("invalid decoder options", Error::InvalidArgument));
        }
        if self.anim_mode == ANIM_SUBFRAME && options.transforms() {
            return Err(self.fail(
                "cropping, scaling and flipping are defined against the canvas, \
                 which sub-frame mode does not produce",
                Error::InvalidArgument,
            ));
        }
        self.options = options;
        self.threads = Threads(crate::task::resolve(options.n_threads));
        Ok(())
    }

    pub fn set_animation_mode(&mut self, mode: i32) -> Result<(), Error> {
        if mode != ANIM_COMPOSITED && mode != ANIM_SUBFRAME {
            return Err(self.fail("invalid animation mode", Error::InvalidArgument));
        }
        if mode == ANIM_SUBFRAME && self.options.transforms() {
            return Err(self.fail(
                "sub-frame mode cannot be combined with cropping, scaling or flipping",
                Error::InvalidArgument,
            ));
        }
        if mode != self.anim_mode && self.animation && self.anim.frame_index != 0 {
            return Err(self.fail(
                "the animation mode cannot change mid-animation",
                Error::InvalidArgument,
            ));
        }
        self.anim_mode = mode;
        Ok(())
    }

    pub fn set_output_format(&mut self, format: i32) -> Result<(), Error> {
        if format != FORMAT_NONE && !format_valid(format) {
            return Err(self.fail("invalid output format", Error::InvalidArgument));
        }
        self.out_format = OutFormat(format);
        Ok(())
    }

    fn drop_converted_rows(&mut self) {
        self.converted_rows = 0;
        self.converted_format = None;
    }

    pub fn has_sink(&self) -> bool {
        self.sink.is_some()
    }

    pub fn set_sink(&mut self, sink: Option<Box<dyn RowSink>>) {
        if self.sink.is_some() || sink.is_some() {
            self.drop_converted_rows();
        }
        self.sink = sink;
    }
}

impl Decoder<'_> {
    pub fn headers_ready(&mut self) -> Result<(), Error> {
        if !self.opened {
            return Err(self.fail("invalid decoder state", Error::InvalidArgument));
        }
        if !self.headers_valid {
            return Err(self.fail("headers incomplete", Error::Truncated));
        }
        Ok(())
    }

    pub fn image_info(&mut self) -> Result<ImageInfo, Error> {
        self.headers_ready()?;
        Ok(ImageInfo {
            width: self.canvas_width,
            height: self.canvas_height,
            has_alpha: self.info_has_alpha,
            is_animation: self.animation,
            frame_count: self.anim_frame_count,
            loop_count: self.anim_loop_count,
            background_argb: self.anim_background_argb,
            coding: self.info_coding,
            metadata: self.scanned().metadata,
        })
    }

    pub fn rewind(&mut self) -> Result<(), Error> {
        if !self.opened || !self.headers_valid {
            return Err(self.fail("invalid decoder state", Error::InvalidArgument));
        }
        if self.input_mode == InputMode::Append {
            return Err(
                self.fail("an appended stream cannot be rewound", Error::Unsupported)
            );
        }
        let raw = self.scanned().raw;

        self.anim_state_reset();
        self.pos = if raw == Raw::No { 12 } else { 0 };
        self.status = None;
        self.error.clear();
        Ok(())
    }

    pub fn frame_entry(&mut self, index: i32) -> Result<FrameInfo, Error> {
        self.headers_ready()?;

        let hs = self.scanned();

        /* Match libwebp: a still is one canvas-sized frame. */
        if !self.animation {
            if index != 0 {
                return Err(self.fail("no such frame", Error::InvalidArgument));
            }
            return Ok(FrameInfo {
                width: self.canvas_width,
                height: self.canvas_height,
                has_alpha: hs.image_has_alpha,
                complete: if hs.raw == Raw::No {
                    hs.images != 0
                } else {
                    self.eos
                },
                ..FrameInfo::default()
            });
        }

        let Ok(index) = usize::try_from(index) else {
            return Err(self.fail("no such frame", Error::InvalidArgument));
        };
        let Some(entry) = self.scan.frame(index).copied() else {
            return Err(self.fail("no such frame", Error::InvalidArgument));
        };

        Ok(FrameInfo {
            pos_x: entry.pos_x,
            pos_y: entry.pos_y,
            width: entry.width,
            height: entry.height,
            duration: entry.duration,
            dispose_to_background: entry.dispose
                == crate::container::Dispose::Background,
            no_blend: entry.blend != crate::container::Blend::Alpha,
            has_alpha: entry.has_alpha,
            complete: entry.complete,
        })
    }

    pub fn metadata(&mut self, which: i32) -> Result<Option<&[u8]>, Error> {
        if !self.opened {
            return Err(self.fail("invalid decoder state", Error::InvalidArgument));
        }
        if which <= 0 || which & (which - 1) != 0 || which >> METADATA_NB != 0 {
            return Err(self.fail("invalid metadata type", Error::InvalidArgument));
        }
        Ok(self.meta[which.trailing_zeros() as usize].as_deref())
    }
}

impl<'a> Decoder<'a> {
    fn still_lossy_pending(&self, chunk_type: u32) -> bool {
        chunk_type == TAG_VP8 && !self.animation && !self.still_done
    }

    fn still_lossless_pending(&self, chunk_type: u32) -> bool {
        chunk_type == TAG_VP8L && !self.animation && !self.still_done
    }

    fn lossless_step(
        &mut self,
        offset: usize,
        avail: usize,
        size: usize,
        complete: bool,
    ) -> Result<bool, Error> {
        self.frame.lossless_canvas_in();
        self.frame.vp8l.threads = self.threads.0;

        let Self { frame, input, .. } = self;
        let ret = frame
            .vp8l
            .still_step(input.chunk(offset, avail), size, complete);

        self.frame.lossless_canvas_out();

        let done = ret? == crate::error::Status::Done;

        if self.frame.vp8l.still_active() || done {
            self.still_lossless = true;
            self.frame.lossless_out = Some(Lossless::Still);
        }
        Ok(done)
    }

    fn lossless_peek(&mut self) -> Result<(), Error> {
        self.frame.vp8l.still_peek()?;
        self.frame.lossless_out = Some(Lossless::Still);
        Ok(())
    }

    fn emit_still_lossless<'o>(
        &'o mut self,
        out: &mut Handout<'o>,
    ) -> Result<bool, Failure> {
        self.still_ready = Some(Source::Lossless);
        if !self.frame.vp8l.still_active() {
            self.export_complete_still_lossless(out)
                .map_err(|e| ("cannot output frame", e))?;
            return Ok(true);
        }
        let set = self.export_settings();
        if self.options.transforms() {
            let (t, img, latch) = self.export_parts_latched(Source::Lossless);
            export_packed(&set, t, img, out).map_err(|e| ("cannot output frame", e))?;
            *latch.still_done = true;
        } else {
            let (t, img, done) = self.row_parts_latched(Source::Lossless);
            let height = img.height;
            export_still_lossless(&set, t, &img, out, height)
                .map_err(|e| ("cannot output frame", e))?;
            *done = true;
        }
        Ok(true)
    }

    fn emit_still_lossy<'o>(
        &'o mut self,
        out: &mut Handout<'o>,
    ) -> Result<bool, Failure> {
        self.still_ready = Some(Source::Lossy);
        let packed_only =
            !self.options.transforms() && format_is_packed(self.out_format.0);
        let set = self.export_settings();
        if packed_only {
            let (t, img, done) = self.row_parts_latched(Source::Lossy);
            let height = img.height;
            export_still_packed(&set, t, &img, out, height)
                .map_err(|e| ("cannot output frame", e))?;
            *done = true;
        } else {
            let (t, img, latch) = self.export_parts_latched(Source::Lossy);
            export_packed(&set, t, img, out).map_err(|e| ("cannot output frame", e))?;
            *latch.still_done = true;
        }
        Ok(true)
    }

    fn decode_raw(
        &mut self,
        layout: Option<export::PackedLayout>,
    ) -> Result<Option<Next>, Failure> {
        let hs = self.scanned();

        if !self.eos {
            return Ok(None);
        }
        if hs.truncated {
            return Err(("raw image is truncated", Error::Truncated));
        }
        if hs.raw_image_size > i32::MAX as usize {
            return Err(("raw image is too large", Error::TooLarge));
        }
        if let Some(layout) = layout {
            layout
                .check_frame(
                    &self.options,
                    hs.width,
                    hs.height,
                    hs.raw == Raw::Lossless,
                )
                .map_err(|e| ("cannot output frame", e))?;
        }
        self.frame.width = 0;
        self.frame.height = 0;

        if hs.raw == Raw::Lossless {
            return Ok(Some(Next::Lossless(LosslessChunk {
                offset: hs.raw_image_offset,
                size: hs.raw_image_size,
            })));
        }
        if hs.raw == Raw::AlphaAndLossy {
            if hs.raw_alpha_size == 0 {
                return Err(("invalid ALPHA chunk", Error::InvalidData));
            }
            let header = self.file_at(hs.raw_alpha_offset)[0] as i32;

            if header & 3 > ALPHA_COMPRESSION_VP8L {
                return Err(("unsupported ALPHA compression", Error::Unsupported));
            }
            self.frame
                .set_alpha_chunk(header, hs.raw_alpha_offset + 1, hs.raw_alpha_size - 1)
                .map_err(|e| ("invalid ALPHA chunk", e))?;
        }
        self.vp8_lossy_decode_frame(hs.raw_image_offset, hs.raw_image_size)
            .map_err(|e| ("VP8 decode failed", e))?;
        Ok(Some(Next::Decoded(Source::Lossy)))
    }
}

impl Decoder<'_> {
    fn next_source(
        &mut self,
        layout: Option<export::PackedLayout>,
    ) -> Result<Option<Next>, Failure> {
        let decoder = self;

        decoder.require_open()?;
        decoder.status = None;
        decoder.error.clear();
        if !decoder.headers_valid || decoder.input.size() == 0 {
            if !decoder.eos {
                return Ok(None); /* the headers have not arrived yet */
            }
            return Err(("no image data found", Error::Truncated));
        }
        /* Every picture decoded fits the canvas, a still by matching it and an
         * animation frame by lying inside it, so the canvas is what a size
         * limit weighs. Under a limit nothing is decoded before the canvas is
         * known, which costs a stream at most the few bytes of a frame header. */
        if decoder.options.frame_size_limit != 0 && !decoder.still_done {
            let (w, h) = (decoder.canvas_width, decoder.canvas_height);

            if w <= 0 || h <= 0 {
                if !decoder.eos {
                    return Ok(None);
                }
                return Err(("cannot tell the frame size", Error::InvalidData));
            }
            if !decoder.options.fits(w, h) {
                return Err(("frame exceeds the size limit", Error::TooLarge));
            }
        }
        if !decoder.still_done {
            if let Some(source) = decoder.still_ready.take() {
                return Ok(Some(Next::Decoded(source)));
            }
        }
        if decoder.scanned().raw != Raw::No {
            return if decoder.still_done {
                Ok(None)
            } else {
                decoder.decode_raw(layout)
            };
        }

        while decoder.pos + 8 <= decoder.end {
            let chunk_pos = decoder.pos;
            let (chunk_type, size) = {
                let chunk = decoder.file_at(chunk_pos);

                (rl32(chunk), rl32(&chunk[4..]))
            };
            let payload_pos = chunk_pos + 8;

            if size == u32::MAX {
                return Err(("invalid chunk size", Error::InvalidData));
            }
            let (size, padded_size) =
                decoder.scan.chunk_extent(chunk_pos, size as usize);

            let complete = decoder.end - payload_pos >= padded_size;
            // A size error must leave the frame available under new settings:
            // in particular, the output format determines how it is composited.
            if let Some(layout) = layout {
                let canvas = (decoder.canvas_width, decoder.canvas_height);
                let geometry = match chunk_type {
                    TAG_ANMF if complete && decoder.anim_mode == ANIM_SUBFRAME => {
                        let dims = container::anmf_dimensions(
                            decoder.input.chunk(payload_pos, size.min(16)),
                        )
                        .ok_or((
                            "invalid animation frame header",
                            Error::InvalidData,
                        ))?;
                        Some((dims, true))
                    }
                    TAG_ANMF if complete => Some((canvas, true)),
                    TAG_VP8 | TAG_VP8L if !decoder.animation && !decoder.still_done => {
                        Some((canvas, chunk_type == TAG_VP8L))
                    }
                    _ => None,
                };
                if let Some(((w, h), packed)) = geometry {
                    layout
                        .check_frame(&decoder.options, w, h, packed)
                        .map_err(|e| ("cannot output frame", e))?;
                }
            }
            if !complete {
                if !decoder.eos {
                    let avail = decoder.end - payload_pos;

                    if decoder.still_lossy_pending(chunk_type) {
                        let done = decoder
                            .vp8_lossy_step(payload_pos, avail, size)
                            .map_err(|e| ("VP8 decode failed", e))?;

                        if done {
                            return Ok(Some(Next::Decoded(Source::Lossy)));
                        }
                    } else if decoder.still_lossless_pending(chunk_type) {
                        // A borrowed destination cannot survive the next append. Keep
                        // compressed bytes until we can decode into it in one pass.
                        if layout.is_some()
                            && !decoder.options.transforms()
                            && !decoder.frame.vp8l.still_active()
                        {
                            return if avail == size {
                                Ok(Some(Next::Lossless(LosslessChunk {
                                    offset: payload_pos,
                                    size,
                                })))
                            } else {
                                Ok(None)
                            };
                        }
                        let done = decoder
                            .lossless_step(payload_pos, avail, size, false)
                            .map_err(|e| ("VP8L decode failed", e))?;

                        if done {
                            return Ok(Some(Next::Decoded(Source::Lossless)));
                        }
                    }
                    return Ok(None); /* the rest of this chunk has not arrived yet */
                }
                return Err(("chunk runs past the end of the file", Error::Truncated));
            }
            decoder.pos += 8 + padded_size;

            match chunk_type {
                TAG_ALPH => {
                    if size == 0 {
                        return Err(("invalid ALPHA chunk size", Error::InvalidData));
                    }
                    /* Match libwebp: an ALPH after its image is invalid. */
                    if decoder.still_done || decoder.vp8_active {
                        return Err((
                            "ALPHA chunk after the image it belongs to",
                            Error::InvalidData,
                        ));
                    }
                    if decoder.alpha_pending {
                        return Err(("duplicate ALPHA chunk", Error::InvalidData));
                    }
                    decoder.alpha_pending = true;
                    if !decoder.scan.still_alpha_allowed() {
                        continue;
                    }
                    let header = decoder.file_at(payload_pos)[0] as i32;
                    decoder
                        .frame
                        .set_alpha_chunk(header, payload_pos + 1, size - 1)
                        .map_err(|e| ("invalid ALPHA chunk", e))?;
                }
                TAG_VP8 => {
                    if decoder.animation || decoder.still_done {
                        continue;
                    }
                    let ret = if decoder.vp8_active {
                        decoder.vp8_lossy_step(payload_pos, size, size).and_then(
                            |done| done.then_some(()).ok_or(Error::InvalidData),
                        )
                    } else {
                        decoder.frame.width = 0;
                        decoder.frame.height = 0;
                        decoder.vp8_lossy_decode_frame(payload_pos, size)
                    };

                    ret.map_err(|e| ("VP8 decode failed", e))?;
                    return Ok(Some(Next::Decoded(Source::Lossy)));
                }
                TAG_VP8L => {
                    if decoder.animation || decoder.still_done {
                        continue;
                    }
                    if decoder.frame.vp8l.still_active() {
                        decoder
                            .lossless_step(payload_pos, size, size, true)
                            .and_then(|done| {
                                done.then_some(()).ok_or(Error::InvalidData)
                            })
                            .map_err(|e| ("VP8L decode failed", e))?;
                        return Ok(Some(Next::Decoded(Source::Lossless)));
                    }
                    decoder.frame.width = 0;
                    decoder.frame.height = 0;
                    return Ok(Some(Next::Lossless(LosslessChunk {
                        offset: payload_pos,
                        size,
                    })));
                }
                TAG_ANMF => {
                    if !decoder.animation
                        || decoder.canvas_width == 0
                        || decoder.canvas_height == 0
                    {
                        return Err((
                            "ANMF chunk without animation header",
                            Error::InvalidData,
                        ));
                    }
                    decoder
                        .decode_anmf(payload_pos, size)
                        .map_err(|e| ("animation frame decode failed", e))?;

                    let source = match (decoder.anim_mode, decoder.subframe_out) {
                        (ANIM_SUBFRAME, Some(which)) => which,
                        (ANIM_SUBFRAME, None) => Source::None,
                        _ => Source::Canvas,
                    };
                    return Ok(Some(Next::Decoded(source)));
                }
                _ => {}
            }
        }

        Ok(None)
    }

    fn materialize(&mut self, next: Next) -> Result<Source, Failure> {
        match next {
            Next::Decoded(source) => Ok(source),
            Next::Lossless(chunk) => {
                self.lossless_decode(chunk.offset, chunk.size)
                    .map_err(|e| ("VP8L decode failed", e))?;
                if self.scanned().raw == Raw::Lossless {
                    self.still_lossless = true;
                    self.converted_rows = self.frame_of(Source::Lossless).height;
                }
                Ok(Source::Lossless)
            }
        }
    }

    pub fn next_picture<'o>(
        &'o mut self,
        out: &mut Handout<'o>,
    ) -> Result<bool, Failure> {
        let Some(source) = self.next_source(None)? else {
            return Ok(false);
        };
        let source = self.materialize(source)?;
        if !self.animation {
            return if source == Source::Lossless {
                self.emit_still_lossless(out)
            } else {
                self.emit_still_lossy(out)
            };
        }
        let set = self.export_settings();
        let (t, img) = self.export_parts(source);
        export_packed(&set, t, img, out).map_err(|e| ("cannot output frame", e))?;
        Ok(true)
    }

    pub(crate) fn next_picture_into<'d>(
        &mut self,
        dst: &'d mut [u8],
        stride: usize,
    ) -> Result<Option<Handout<'d>>, Failure> {
        let Some(format @ (Format::Bgra | Format::Rgba)) =
            Format::from_raw(self.out_format.0)
        else {
            return Err((
                "select BGRA or RGBA for packed buffer output",
                Error::InvalidArgument,
            ));
        };
        let Some(source) = self.next_source(Some(export::PackedLayout {
            len: dst.len(),
            stride,
        }))?
        else {
            return Ok(None);
        };
        if let Next::Lossless(chunk) = source {
            if !self.options.transforms() {
                let (width, height) = (self.canvas_width, self.canvas_height);
                let pack = convert::format_packer(&self.ydsp, format as i32)
                    .ok_or(("cannot pack frame", Error::Unsupported))?;
                self.frame
                    .vp8l
                    .decode_into(
                        self.input.chunk(chunk.offset, chunk.size),
                        dst,
                        stride,
                        (width, height),
                        pack,
                    )
                    .map_err(|e| ("VP8L decode failed", e))?;
                self.frame.lossless_canvas_out();
                self.still_done = true;
                self.still_lossless = true;
                self.delivered_lossless = Some(chunk);
                let mut out = Handout::default();
                export_own(
                    &self.export_settings(),
                    Frame::packed(dst, stride, width, height, format),
                    format as i32,
                    &mut out,
                );
                return Ok(Some(out));
            }
        }
        let source = self.materialize(source)?;
        let set = self.export_settings();
        let (targets, src) = self.export_parts(source);
        match export::export_into(&set, targets, src, format, dst, stride) {
            Ok(out) => {
                if !self.animation {
                    self.still_done = true;
                    self.still_lossless = source == Source::Lossless;
                }
                Ok(Some(out))
            }
            Err(e) => {
                if !self.animation {
                    self.still_ready = Some(source);
                }
                Err(("cannot output frame", e))
            }
        }
    }
}

impl Decoder<'_> {
    pub fn partial_picture<'o>(
        &'o mut self,
        out: &mut Handout<'o>,
        rows_valid: &mut i32,
    ) -> Result<bool, Failure> {
        let decoder = self;

        decoder.require_open()?;

        if let Some(chunk) = decoder.delivered_lossless {
            if decoder.input.size() == 0 {
                return Ok(false);
            }
            decoder.materialize(Next::Lossless(chunk))?;
            decoder.delivered_lossless = None;
        }
        let set = decoder.export_settings();

        if decoder.still_lossless && decoder.frame.vp8l.still_active() {
            decoder
                .lossless_peek()
                .map_err(|e| ("VP8L decode failed", e))?;
        }

        fn lossless_rows(d: &Decoder<'_>) -> i32 {
            if d.frame.vp8l.still_active() {
                d.frame.vp8l.still_rows_out()
            } else {
                d.frame_of(Source::Lossless).height
            }
        }
        fn lossy_rows(d: &Decoder<'_>) -> i32 {
            match (d.vp8_active, d.frame.vp8.first()) {
                (true, Some(vp8)) => vp8.rows_finalized(),
                (true, None) => 0,
                (false, _) => d.frame.height,
            }
        }

        if decoder.options.transforms() {
            let source = if decoder.still_lossless {
                if lossless_rows(decoder) < decoder.frame_of(Source::Lossless).height {
                    return Ok(false);
                }
                Source::Lossless
            } else if decoder.still_lossy {
                if lossy_rows(decoder) < decoder.frame.height {
                    return Ok(false);
                }
                Source::Lossy
            } else {
                return Ok(false);
            };
            let (t, img) = decoder.export_parts(source);

            export_packed(&set, t, img, out).map_err(|e| ("cannot output frame", e))?;
            *rows_valid = out.height;
            return Ok(true);
        }

        if decoder.still_lossless {
            let upto = lossless_rows(decoder);
            let done = decoder.converted_rows;
            let (t, img) = decoder.row_parts(Source::Lossless);

            export_still_lossless(&set, t, &img, out, upto)
                .map_err(|e| ("cannot output frame", e))?;
            *rows_valid = upto.max(done);
            return Ok(true);
        }
        if !decoder.still_lossy {
            return Ok(false);
        }

        let mut rows = lossy_rows(decoder);

        if !format_is_packed(decoder.out_format.0) {
            let have = decoder.frame_of(Source::Lossy).format as i32;
            let format = if decoder.out_format == OutFormat::default() {
                have
            } else {
                decoder.out_format.0
            };
            let first = if decoder.converted_format == Some(format) {
                decoder.converted_rows
            } else {
                0
            };

            if rows < first {
                rows = first;
            }

            let planar = have != Format::Yuva420p as i32 && format != have;

            if planar {
                let want_alpha = format == Format::Yuva420p as i32;
                let Decoder {
                    ydsp,
                    output,
                    frame,
                    ..
                } = &mut *decoder;
                let src = frame.view(Source::Lossy);

                ensure_yuva_rows(ydsp, output, &src, want_alpha, first, rows)
                    .map_err(|e| ("cannot output frame", e))?;
            }

            decoder.converted_rows = rows;
            decoder.converted_format = Some(format);

            let ret = {
                let Decoder {
                    sink,
                    output,
                    frame,
                    ..
                } = &mut *decoder;
                let plane = if planar {
                    output.frame()
                } else {
                    frame.view(Source::Lossy)
                };

                match sink.as_deref_mut() {
                    Some(ext) => export_external_planar_rows(
                        &set, ext, &plane, format, out, first, rows,
                    ),
                    None => {
                        export_own(&set, plane, format, out);
                        Ok(())
                    }
                }
            };

            ret.map_err(|e| ("cannot output frame", e))?;
            *rows_valid = rows;
            return Ok(true);
        }

        if rows != 0 && rows < decoder.frame.height {
            // Only report pixels whose complete interpolation support has
            // passed the loop filter: five future chroma rows for Lanczos,
            // two for fast-fancy, and one future luma row for default fancy.
            if decoder.options.uvmode == UvMode::ExtraFancy {
                rows = (rows - 10).max(0);
            } else if decoder.options.uvmode == UvMode::FastFancy {
                rows = (rows - 4).max(0);
            } else {
                rows -= 1;
            }
        }

        let done = decoder.converted_rows;
        let (t, img) = decoder.row_parts(Source::Lossy);

        export_still_packed(&set, t, &img, out, rows)
            .map_err(|e| ("cannot output frame", e))?;
        *rows_valid = rows.max(done);
        Ok(true)
    }
}

impl Decoder<'_> {
    pub fn status(&self) -> Option<Error> {
        self.status
    }

    pub fn error_message(&self) -> &str {
        match self.error.split_last() {
            Some((_nul, text)) => std::str::from_utf8(text).unwrap_or(""),
            None => "unknown decoder error",
        }
    }

    pub fn error_raw(&self) -> &[u8] {
        &self.error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW_LOSSLESS: &[u8] = &[
        0x2f, 0x01, 0x40, 0x00, 0x00, 0x88, 0x88, 0x08, 0x00, 0x00, 0x00, 0x00,
    ];

    fn riff_lossless() -> Vec<u8> {
        let mut out = Vec::new();

        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(12 + RAW_LOSSLESS.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WEBPVP8L");
        out.extend_from_slice(&(RAW_LOSSLESS.len() as u32).to_le_bytes());
        out.extend_from_slice(RAW_LOSSLESS);
        out
    }

    #[test]
    fn detached_update_buffers_suspend_decoding_and_resume_at_the_same_position() {
        let mut decoder = Decoder::new();
        decoder.open_stream().unwrap();
        decoder.update_owned(riff_lossless()).unwrap();
        let pos = decoder.pos;
        let data = decoder.take_update_buffer().unwrap();
        assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
        decoder.update_owned(data).unwrap();
        assert_eq!(decoder.pos, pos);
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
    }

    #[test]
    fn detached_animation_update_resumes_after_the_last_frame() {
        let mut data = animation(&chunk(b"VP8L", RAW_LOSSLESS), 2, 2);
        let frame = data[44..].to_vec();
        data.extend(frame);
        let len = data.len();
        data[4..8].copy_from_slice(&(len as u32 - 8).to_le_bytes());
        let mut decoder = Decoder::new();
        decoder.open_stream().unwrap();
        decoder.update_owned(data).unwrap();
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        let pos = decoder.pos;
        let data = decoder.take_update_buffer().unwrap();
        assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
        decoder.update_owned(data).unwrap();
        assert_eq!(decoder.pos, pos);
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        assert_eq!(decoder.anim.frame_index, 2);
        assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
    }

    #[test]
    fn failed_still_exports_can_be_retried_without_rewind() {
        for data in [RAW_LOSSLESS.to_vec(), riff_lossless()] {
            let mut decoder = failed_export(&data);
            assert!(!decoder.still_done);
            decoder.set_sink(None);
            assert!(decoder.next_picture(&mut Handout::default()).unwrap());
            assert!(decoder.still_done);
            assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
        }
    }

    #[test]
    fn automatic_partial_output_rewrites_the_lossless_sink_after_rgba() {
        use std::cell::Cell;
        use std::rc::Rc;

        struct PackedSink {
            writes: Rc<Cell<usize>>,
            row: [u8; 8],
        }

        impl RowSink for PackedSink {
            fn fits(&self, plane: usize, row_len: usize, rows: i32) -> bool {
                plane == 0 && row_len == self.row.len() && rows == 2
            }

            fn row(&mut self, _plane: usize, _y: i32, len: usize) -> &mut [u8] {
                self.writes.set(self.writes.get() + 1);
                &mut self.row[..len]
            }
        }

        let data = riff_lossless();
        let writes = Rc::new(Cell::new(0));
        let mut decoder = Decoder::new();
        decoder.set_output_format(Format::Rgba as i32).unwrap();
        decoder.set_sink(Some(Box::new(PackedSink {
            writes: writes.clone(),
            row: [0; 8],
        })));
        decoder.open(&data).unwrap();
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        assert_eq!(writes.replace(0), 2);

        decoder.set_output_format(FORMAT_NONE).unwrap();
        let mut frame = Handout::default();
        let mut rows = 0;
        assert!(decoder.partial_picture(&mut frame, &mut rows).unwrap());
        assert_eq!(frame.format, Format::Argb);
        assert_eq!(rows, 2);
        assert_eq!(writes.get(), 2);
    }

    #[test]
    fn appends_past_the_riff_end_are_dropped() {
        let data = riff_lossless();
        let mut decoder = Decoder::new();

        decoder.open_stream().unwrap();
        for byte in &data[..11] {
            decoder.append(std::slice::from_ref(byte)).unwrap();
        }

        let mut rest = data[11..].to_vec();

        rest.extend([0xa5; 1000]);
        decoder.append(&rest).unwrap();
        for _ in 0..16 {
            decoder.append(&[0xa5; 4096]).unwrap();
        }
        assert_eq!(decoder.input.size(), data.len());
        decoder.end_of_stream().unwrap();
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
    }

    fn limited(frame_size_limit: u32) -> Decoder<'static> {
        let mut decoder = Decoder::new();

        decoder
            .set_core_options(Options {
                frame_size_limit,
                ..Options::default()
            })
            .unwrap();
        decoder
    }

    #[test]
    fn a_size_limit_weighs_the_canvas_before_anything_is_decoded() {
        let data = riff_lossless();

        for (limit, fits) in [(0, true), (4, true), (3, false), (1, false)] {
            let mut decoder = limited(limit);

            decoder.open(&data).unwrap();
            match decoder.next_picture(&mut Handout::default()) {
                Ok(done) => assert!(fits && done, "limit {limit}"),
                Err((_, e)) => assert!(!fits && e == Error::TooLarge, "limit {limit}"),
            }
        }

        let mut animated = limited(3);

        animated
            .open(&animation(&chunk(b"VP8L", RAW_LOSSLESS), 2, 2))
            .unwrap();
        assert!(matches!(
            animated.next_picture(&mut Handout::default()),
            Err((_, Error::TooLarge))
        ));

        let mut scaled = limited(4);

        scaled
            .set_core_options(Options {
                scale: Some((4, 4)),
                frame_size_limit: 15,
                ..Options::default()
            })
            .unwrap();
        scaled.open(&data).unwrap();
        assert!(scaled.next_picture(&mut Handout::default()).is_err());
    }

    #[test]
    fn a_limited_stream_decodes_once_its_canvas_arrives() {
        let data = riff_lossless();
        let mut decoder = limited(4);

        decoder.open_stream().unwrap();
        decoder.append(&data[..21]).unwrap();
        assert_eq!((decoder.canvas_width, decoder.canvas_height), (0, 0));
        assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
        decoder.append(&data[21..]).unwrap();
        decoder.end_of_stream().unwrap();
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
    }

    #[test]
    fn a_limited_stream_weighs_the_image_and_not_only_the_vp8x_canvas() {
        let mut image = RAW_LOSSLESS.to_vec();

        image.resize(64, 0);

        let mut payload = b"WEBP".to_vec();

        payload.extend(chunk(b"VP8X", &[0; 10]));
        payload.extend(chunk(b"VP8L", &image));

        let mut data = b"RIFF".to_vec();

        data.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        data.extend(payload);

        let mut decoder = limited(1);

        decoder.open_stream().unwrap();
        assert_eq!(
            decoder.append(&data[..data.len() - 16]),
            Err(Error::InvalidData)
        );
        assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
    }

    #[test]
    fn invalid_appended_headers_invalidate_the_decode_window() {
        let mut data = riff_lossless();
        data.extend(chunk(b"VP8X", &[0; 10]));
        data.extend(chunk(b"VP8X", &[0; 10]));
        let len = data.len();
        data[4..8].copy_from_slice(&(len as u32 - 8).to_le_bytes());
        let mut decoder = Decoder::new();
        decoder.open_stream().unwrap();
        decoder.append(&data[..len - 36]).unwrap();
        assert!(decoder.headers_valid);
        assert!(decoder.append(&data[len - 36..]).is_err());
        assert!(!decoder.headers_valid);
        assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
    }

    #[test]
    #[cfg(not(miri))]
    fn failed_lossy_exports_can_be_retried_without_rewind() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/a_lossy.webp"
        ))
        .unwrap();
        let mut decoder = failed_export(&data);
        decoder.set_sink(None);
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        assert!(!decoder.next_picture(&mut Handout::default()).unwrap());
    }

    #[test]
    fn a_recovered_stream_clears_the_previous_error() {
        let mut decoder = Decoder::new();
        decoder.open_stream().unwrap();
        assert!(decoder.image_info().is_err());
        decoder.append(&riff_lossless()).unwrap();
        assert_eq!(decoder.status(), None);
        assert!(decoder.error_raw().is_empty());
    }

    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = tag.to_vec();
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() & 1 != 0 {
            out.push(0);
        }
        out
    }

    fn animation(subchunks: &[u8], width: u8, height: u8) -> Vec<u8> {
        let mut payload = chunk(b"VP8X", &[2, 0, 0, 0, 3, 0, 0, 3, 0, 0]);
        payload.extend(chunk(b"ANIM", &[0; 6]));
        let mut frame = [0; 16].to_vec();
        frame[6] = width - 1;
        frame[9] = height - 1;
        frame.extend_from_slice(subchunks);
        payload.extend(chunk(b"ANMF", &frame));
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(payload.len() as u32 + 4).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend(payload);
        out
    }

    #[test]
    fn metadata_requires_a_complete_top_level_chunk_inside_riff() {
        for (kind, tag) in [(1, b"ICCP"), (2, b"EXIF"), (4, b"XMP ")] {
            let mut header = chunk(tag, b"12345678");
            header[4..8].copy_from_slice(&(1_u32 << 20).to_le_bytes());
            let mut truncated = riff_lossless();
            truncated.extend_from_slice(&header);
            let declared = truncated.len() as u32 - 8 + (1 << 20) - 8;
            truncated[4..8].copy_from_slice(&declared.to_le_bytes());
            let mut decoder = Decoder::new();
            assert_eq!(decoder.open(&truncated), Err(Error::Truncated));
            decoder.open_stream().unwrap();
            decoder.append(&truncated).unwrap();
            assert_eq!(decoder.metadata(kind).unwrap(), None);
            assert_eq!(decoder.scanned().meta_size, [0; METADATA_NB]);
            assert_eq!(decoder.end_of_stream(), Err(Error::Truncated));

            let mut outside = riff_lossless();
            outside.extend_from_slice(&header);
            let mut trailing = riff_lossless();
            trailing.extend(chunk(tag, b"outside"));
            let mut nested = chunk(b"VP8L", RAW_LOSSLESS);
            nested.extend(chunk(tag, b"nested"));
            let inside_frame = animation(&nested, 2, 2);
            let mut nested_short = chunk(b"VP8L", RAW_LOSSLESS);
            nested_short.extend_from_slice(&header);
            let inside_frame_short = animation(&nested_short, 2, 2);
            for file in [&outside, &trailing, &inside_frame, &inside_frame_short] {
                decoder.open(file).unwrap();
                assert_eq!(decoder.metadata(kind).unwrap(), None);
                assert_eq!(decoder.scanned().meta_size, [0; METADATA_NB]);
                decoder.open_stream().unwrap();
                for part in file.chunks(7) {
                    decoder.append(part).unwrap();
                    assert_eq!(decoder.metadata(kind).unwrap(), None);
                }
                decoder.end_of_stream().unwrap();
                assert_eq!(decoder.metadata(kind).unwrap(), None);
            }
            let mut valid = riff_lossless();
            valid.extend(chunk(tag, b"present"));
            let len = valid.len() as u32 - 8;
            valid[4..8].copy_from_slice(&len.to_le_bytes());
            decoder.open(&valid).unwrap();
            assert_eq!(decoder.metadata(kind).unwrap(), Some(&b"present"[..]));
        }
    }

    #[test]
    fn missing_final_padding_inside_anmf_only_supplies_a_pad() {
        let mut odd = RAW_LOSSLESS.to_vec();
        odd.push(0);
        let mut data = animation(&chunk(b"VP8L", &odd), 2, 2);
        let anmf = data.windows(4).position(|tag| tag == b"ANMF").unwrap();
        let mut decoder = Decoder::new();
        decoder.open(&data).unwrap();
        data.pop();
        assert_eq!(decoder.open(&data), Err(Error::Truncated));
        decoder.allow_missing_final_padding = true;
        for exclude_pad_from_anmf in [false, true] {
            if exclude_pad_from_anmf {
                data[anmf + 4] -= 1;
            }
            decoder.open(&data).unwrap();
            assert!(decoder.next_picture(&mut Handout::default()).unwrap());
            decoder.open_stream().unwrap();
            decoder.append(&data).unwrap();
            decoder.end_of_stream().unwrap();
            assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        }
        data.pop();
        assert_eq!(decoder.open(&data), Err(Error::Truncated));
    }

    #[test]
    fn animation_rejects_duplicate_images_and_alpha_with_lossless() {
        let image = chunk(b"VP8L", RAW_LOSSLESS);
        for prefix in [image.clone(), chunk(b"ALPH", &[0, 0, 0, 0, 0])] {
            let mut sub = prefix;
            sub.extend_from_slice(&image);
            let data = animation(&sub, 2, 2);
            let mut decoder = Decoder::new();
            decoder.open(&data).unwrap();
            assert_eq!(
                decoder.next_picture(&mut Handout::default()).unwrap_err().1,
                Error::InvalidData
            );
        }
    }

    #[test]
    fn animation_checks_the_coded_size_before_starting_either_codec() {
        for (tag, bytes) in [
            (b"VP8L", RAW_LOSSLESS),
            (b"VP8 ", &[0x10, 0, 0, 0x9d, 0x01, 0x2a, 2, 0, 2, 0][..]),
        ] {
            let image = chunk(tag, bytes);
            for (w, h) in [(1, 2), (2, 3)] {
                let mut decoder = Decoder::new();
                decoder.open(&animation(&image, w, h)).unwrap();
                assert_eq!(
                    decoder.next_picture(&mut Handout::default()).unwrap_err().1,
                    Error::InvalidData
                );
                assert!(decoder.frame.vp8.is_empty());
                assert!(decoder.frame.vp8l.view(Lossless::Argb).is_none());
            }
        }
    }

    #[test]
    fn disposal_clears_the_declared_rectangle_in_serial_and_parallel_decoding() {
        let mut payload = chunk(b"VP8X", &[2, 0, 0, 0, 127, 0, 0, 127, 0, 0]);
        payload.extend(chunk(b"ANIM", &[0; 6]));
        for (size, flags) in [(128u32, 2), (112, 3), (96, 2)] {
            let mut image = RAW_LOSSLESS.to_vec();
            image[1..5]
                .copy_from_slice(&((size - 1) | ((size - 1) << 14)).to_le_bytes());
            let mut frame = vec![0; 16];
            frame[6..9].copy_from_slice(&(size - 1).to_le_bytes()[..3]);
            frame[9..12].copy_from_slice(&(size - 1).to_le_bytes()[..3]);
            frame[15] = flags;
            frame.extend(chunk(b"VP8L", &image));
            payload.extend(chunk(b"ANMF", &frame));
        }
        let mut data = b"RIFF".to_vec();
        data.extend_from_slice(&(payload.len() as u32 + 4).to_le_bytes());
        data.extend_from_slice(b"WEBP");
        data.extend(payload);
        for n_threads in [1, 4] {
            let mut decoder = Decoder::new();
            decoder
                .set_core_options(Options {
                    n_threads,
                    ..Options::default()
                })
                .unwrap();
            decoder.open(&data).unwrap();
            assert!(decoder.next_picture(&mut Handout::default()).unwrap());
            if cfg!(feature = "threads") && n_threads > 1 {
                assert_eq!(decoder.ahead.slots.len(), 3);
            }
            assert!(decoder.next_picture(&mut Handout::default()).unwrap());
            // Mark a pixel covered by the second frame but outside the third.
            decoder.canvas.frame_mut().row(0, 100)[100 * 4..104 * 4].fill(255);
            assert!(decoder.next_picture(&mut Handout::default()).unwrap());
            assert_eq!(
                &decoder.canvas.frame().row(0, 100)[100 * 4..104 * 4],
                &[0; 16]
            );
        }
    }

    #[test]
    fn duplicate_top_level_alpha_is_rejected_even_when_ignored() {
        let mut payload = chunk(b"VP8X", &[0, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
        payload.extend(chunk(b"ALPH", &[0, 0, 0, 0, 0]));
        payload.extend(chunk(b"ALPH", &[0, 0, 0, 0, 0]));
        payload.extend(chunk(b"VP8L", RAW_LOSSLESS));
        let mut data = b"RIFF".to_vec();
        data.extend_from_slice(&(payload.len() as u32 + 4).to_le_bytes());
        data.extend_from_slice(b"WEBP");
        data.extend(payload);
        let mut decoder = Decoder::new();
        decoder.open(&data).unwrap();
        assert_eq!(
            decoder.next_picture(&mut Handout::default()).unwrap_err().1,
            Error::InvalidData
        );
    }

    #[test]
    fn unsupported_alpha_compression_is_an_error() {
        for compression in [2, 3] {
            assert_eq!(
                slot::FrameSlot::default().set_alpha_chunk(compression, 0, 4),
                Err(Error::Unsupported)
            );
        }
    }

    #[test]
    fn a_failed_frame_header_does_not_copy_stale_dimensions() {
        let mut decoder = Decoder::new();

        decoder.frame.set_size(7, 9);
        assert!(decoder.vp8_lossy_decode_frame(0, 0).is_err());
        assert_eq!((decoder.frame.width, decoder.frame.height), (7, 9));
    }

    #[test]
    #[cfg(not(miri))]
    fn a_failed_streamed_alpha_decode_releases_its_input_pin() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/a_lossy.webp"
        ))
        .unwrap();
        let offset = data.windows(4).position(|v| v == b"VP8 ").unwrap() + 8;
        let size = crate::bits::rl32(&data[offset - 4..]) as usize;
        let mut decoder = Decoder::new();

        decoder.open(&data).unwrap();
        decoder.frame.has_alpha = true;
        decoder.frame.alpha_compression = ALPHA_COMPRESSION_VP8L;
        decoder.frame.alpha_data_size = 0;
        decoder.alpha_pending = true;
        assert!(decoder.vp8_lossy_step(offset, size, size).is_err());
        assert!(!decoder.alpha_pending);
    }

    #[test]
    #[cfg(all(feature = "threads", not(miri)))]
    fn reopen_reuses_batch_decoders_and_rewind_discards_pending_frames() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/anim_yuv.webp"
        ))
        .unwrap();
        let mut decoder = Decoder::new();

        decoder
            .set_core_options(Options {
                n_threads: 8,
                ..Options::default()
            })
            .unwrap();
        decoder.open(&data).unwrap();
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        assert!(!decoder.ahead.slots.is_empty());
        assert!(!decoder.ahead.spent());
        decoder.ahead.settle();
        let count = decoder.ahead.slots.len();
        let allocated: Vec<_> =
            decoder.ahead.slots.iter().map(|s| s.vp8.as_ptr()).collect();

        decoder.open(&data).unwrap();
        assert_eq!(decoder.ahead.slots.len(), count);
        assert_eq!(
            decoder
                .ahead
                .slots
                .iter()
                .map(|s| s.vp8.as_ptr())
                .collect::<Vec<_>>(),
            allocated
        );
        assert!(decoder.ahead.spent());
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        assert!(!decoder.ahead.spent());
        decoder.rewind().unwrap();
        assert!(decoder.ahead.spent());
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        assert!(!decoder.ahead.spent());
    }

    #[test]
    #[cfg(all(feature = "threads", not(miri)))]
    fn dropping_a_decoder_joins_its_frame_threads() {
        /* Fourteen frames, so the run is still going after the first. */
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/anim_yuva.webp"
        ))
        .unwrap();
        let mut decoder = Decoder::new();

        decoder
            .set_core_options(Options {
                n_threads: 4,
                ..Options::default()
            })
            .unwrap();
        decoder.open(&data).unwrap();
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());

        let holders = decoder.ahead.pool_holders();

        assert!(holders() > 1);
        drop(decoder);
        assert_eq!(holders(), 0);
    }

    #[test]
    #[cfg(all(feature = "threads", not(miri)))]
    fn frames_decoded_ahead_keep_to_the_thread_budget() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/anim_yuva.webp"
        ))
        .unwrap();

        for n_threads in [2, 3, 4] {
            let mut decoder = Decoder::new();

            decoder
                .set_core_options(Options {
                    n_threads,
                    ..Options::default()
                })
                .unwrap();
            decoder.open(&data).unwrap();
            while decoder.next_picture(&mut Handout::default()).unwrap() {}

            let peak = decoder.ahead.peak();

            assert!((1..=n_threads as usize).contains(&peak), "{peak}");
        }
    }

    #[test]
    #[cfg(all(feature = "threads", not(miri)))]
    fn a_new_thread_count_ends_the_run_decoded_ahead() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/anim_yuva.webp"
        ))
        .unwrap();
        let mut decoder = Decoder::new();
        let threads = |n_threads| Options {
            n_threads,
            ..Options::default()
        };

        decoder.set_core_options(threads(4)).unwrap();
        decoder.open(&data).unwrap();
        assert!(decoder.next_picture(&mut Handout::default()).unwrap());
        assert!(!decoder.ahead.spent());

        decoder.set_core_options(threads(1)).unwrap();
        while decoder.next_picture(&mut Handout::default()).unwrap() {
            assert!(decoder.ahead.spent());
        }
    }

    #[test]
    #[cfg(all(feature = "threads", not(miri)))]
    fn frames_decoded_ahead_log_from_the_call_that_reaches_them() {
        const LATE: &str = "ALPHA chunk after the image it belongs to";
        static LOGGED: std::sync::Mutex<Vec<std::thread::ThreadId>> =
            std::sync::Mutex::new(Vec::new());

        fn record(_: crate::log::Level, message: &str) {
            if message == LATE {
                LOGGED
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(std::thread::current().id());
            }
        }

        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/anim_yuva.webp"
        ))
        .unwrap();
        /* Every frame after the first gets an ALPH chunk after its image,
         * which fails it with LATE. */
        let mut damaged = data[..12].to_vec();
        let mut at = 12;
        let mut frames = 0;

        while at + 8 <= data.len() {
            let size = crate::bits::rl32(&data[at + 4..]) as usize;
            let chunk = &data[at..at + 8 + size + (size & 1)];

            at += chunk.len();
            if &chunk[..4] == b"ANMF" && {
                frames += 1;
                frames > 1
            } {
                damaged.extend_from_slice(b"ANMF");
                damaged.extend_from_slice(&(chunk.len() as u32 + 2).to_le_bytes());
                damaged.extend_from_slice(&chunk[8..]);
                damaged.extend_from_slice(b"ALPH\x02\0\0\0\0\0");
            } else {
                damaged.extend_from_slice(chunk);
            }
        }
        let riff = damaged.len() as u32 - 8;

        damaged[4..8].copy_from_slice(&riff.to_le_bytes());
        crate::log::set_sink(record);

        /* The frames after the second are decoded ahead and fail too, but the
         * walk never reaches them, so a serial decode says nothing of them. */
        for n_threads in [1, 4] {
            let mut decoder = Decoder::new();

            decoder
                .set_core_options(Options {
                    n_threads,
                    ..Options::default()
                })
                .unwrap();
            decoder.open(&damaged).unwrap();
            assert!(decoder.next_picture(&mut Handout::default()).unwrap());
            assert!(decoder.next_picture(&mut Handout::default()).is_err());
            drop(decoder);

            let logged = std::mem::take(
                &mut *LOGGED
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );

            assert_eq!(logged, [std::thread::current().id()], "{n_threads}");
        }
    }

    #[test]
    #[cfg(all(feature = "threads", not(miri)))]
    fn a_run_longer_than_its_slots_composites_as_a_serial_decode_does() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/wpd-test-data/anim_yuva.webp"
        ))
        .unwrap();
        let canvas = |decoder: &Decoder| {
            let frame = decoder.canvas.frame();
            let mut bytes = Vec::new();

            for p in 0..4 {
                for y in 0..frame.rows(p) {
                    bytes.extend_from_slice(frame.row(p, y));
                }
            }
            bytes
        };
        let mut decoders = [1, 3].map(|n_threads| {
            let mut decoder = Decoder::new();

            decoder
                .set_core_options(Options {
                    n_threads,
                    ..Options::default()
                })
                .unwrap();
            decoder.open(&data).unwrap();
            decoder
        });
        let mut frames = 0;

        while decoders[0].next_picture(&mut Handout::default()).unwrap() {
            assert!(decoders[1].next_picture(&mut Handout::default()).unwrap());
            let serial = canvas(&decoders[0]);

            assert!(!serial.is_empty() && serial == canvas(&decoders[1]));
            frames += 1;
        }
        assert!(!decoders[1].next_picture(&mut Handout::default()).unwrap());

        /* Three slots carried every frame after the first. */
        assert_eq!(decoders[1].ahead.slots.len(), 3);
        assert_eq!(decoders[1].ahead.end, frames);
    }

    struct NeverFits;

    impl RowSink for NeverFits {
        fn fits(&self, _p: usize, _row_len: usize, _rows: i32) -> bool {
            false
        }

        fn row(&mut self, _p: usize, _y: i32, _len: usize) -> &mut [u8] {
            unreachable!("a plane that does not fit is never written")
        }
    }

    fn failed_export(data: &[u8]) -> Decoder<'_> {
        let mut decoder = Decoder::new();

        decoder.set_sink(Some(Box::new(NeverFits)));
        decoder.open(data).unwrap();

        let mut out = Handout::default();

        assert_eq!(
            decoder.next_picture(&mut out).map_err(|(m, _)| m),
            Err("cannot output frame")
        );
        decoder
    }

    #[test]
    fn a_headerless_lossless_still_latches_before_its_export() {
        let decoder = failed_export(RAW_LOSSLESS);

        assert!(decoder.still_lossless);
        assert_eq!(decoder.converted_rows, 2);
    }

    #[test]
    fn a_riff_lossless_still_latches_after_its_export() {
        let data = riff_lossless();
        let decoder = failed_export(&data);

        assert!(!decoder.still_lossless);
        assert_eq!(decoder.converted_rows, 0);
    }

    #[test]
    fn a_decoder_with_no_file_open_is_turned_away() {
        let decoder = Decoder::new();

        assert_eq!(
            decoder.require_open().map_err(|(m, _)| m),
            Err("no file opened")
        );
        assert_eq!(failed_export(RAW_LOSSLESS).require_open(), Ok(()));
    }
}
