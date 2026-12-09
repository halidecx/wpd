use std::fs;
use std::path::PathBuf;

use wpd::api::{Animation, Decoder, Format, Options, UvMode};

fn corpus() -> Vec<PathBuf> {
    if cfg!(miri) {
        return Vec::new();
    }

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("wpd-test-data")
        .canonicalize()
        .expect("wpd-test-data is missing");
    let entries = fs::read_dir(dir).expect("cannot read wpd-test-data");
    let mut files: Vec<PathBuf> = entries
        .map(|e| e.expect("cannot read a wpd-test-data entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "webp"))
        .collect();

    files.sort();
    assert!(!files.is_empty(), "wpd-test-data contains no WebP files");
    files
}

const FORMATS: [Format; 6] = [
    Format::Argb,
    Format::Rgba,
    Format::Bgra,
    Format::Rgb,
    Format::RgbaPre,
    Format::Rgb565,
];

const UV_MODES: [UvMode; 4] = [
    UvMode::Point,
    UvMode::Fancy,
    UvMode::FastFancy,
    UvMode::ExtraFancy,
];

#[test]
fn uvmode_defaults_to_fancy_and_rejects_unknown_modes() {
    assert_eq!(Options::default().uvmode, UvMode::Fancy);
    for raw in [4, u32::MAX] {
        assert_eq!(UvMode::from_raw(raw), None);
    }

    let mut decoder = Decoder::new();

    for uvmode in UV_MODES {
        assert_eq!(UvMode::from_raw(uvmode as u32), Some(uvmode));
        decoder
            .set_options(Options {
                uvmode,
                ..Options::default()
            })
            .unwrap();
    }
}

#[test]
fn the_corpus_decodes_in_every_packed_format() {
    for path in corpus() {
        let bytes = fs::read(&path).unwrap();

        for format in FORMATS {
            let mut d = Decoder::new();

            d.set_format(format).unwrap();
            d.open(&bytes)
                .unwrap_or_else(|e| panic!("cannot open {}: {e}", path.display()));

            let info = d.info().unwrap();
            let mut frames = 0;

            while let Some(picture) = d.next_frame().unwrap() {
                assert_eq!(picture.format(), format, "{}", path.display());
                assert_eq!(picture.planes(), 1);
                for row in picture.rows_of(0) {
                    assert_eq!(row.len(), picture.width() as usize * format.bpp());
                }
                frames += 1;
            }
            assert_eq!(frames, info.frame_count, "{}", path.display());
        }
    }
}

#[test]
fn a_planar_decode_hands_out_subsampled_chroma() {
    for path in corpus() {
        let bytes = fs::read(&path).unwrap();
        let mut d = Decoder::new();

        d.set_format(Format::Yuva420p).unwrap();
        d.open(&bytes)
            .unwrap_or_else(|e| panic!("cannot open {}: {e}", path.display()));
        while let Some(picture) = d.next_frame().unwrap() {
            assert_eq!(picture.planes(), 4);
            assert_eq!(picture.rows_of(0).count(), picture.height() as usize);
            assert_eq!(
                picture.rows_of(1).count(),
                wpd::image::ceil_rshift(picture.height(), 1) as usize
            );
            for row in picture.rows_of(1) {
                assert_eq!(
                    row.len(),
                    wpd::image::ceil_rshift(picture.width(), 1) as usize
                );
            }
        }
    }
}

#[test]
fn a_stream_reaches_the_same_pixels_as_a_whole_file() {
    for uvmode in UV_MODES {
        for path in corpus() {
            let bytes = fs::read(&path).unwrap();
            let mut whole = Decoder::new();

            whole
                .set_options(Options {
                    uvmode,
                    ..Options::default()
                })
                .unwrap();
            whole.set_format(Format::Rgba).unwrap();
            whole
                .open(&bytes)
                .unwrap_or_else(|e| panic!("cannot open {}: {e}", path.display()));

            let mut streamed = Decoder::new();

            streamed
                .set_options(Options {
                    uvmode,
                    ..Options::default()
                })
                .unwrap();
            streamed.set_format(Format::Rgba).unwrap();
            streamed.open_stream().unwrap();
            for chunk in bytes.chunks(97) {
                streamed.append(chunk).unwrap();
            }
            streamed.end_of_stream().unwrap();

            loop {
                let want: Option<Vec<Vec<u8>>> = whole
                    .next_frame()
                    .unwrap()
                    .map(|p| p.rows_of(0).map(<[u8]>::to_vec).collect());
                let got: Option<Vec<Vec<u8>>> = streamed
                    .next_frame()
                    .unwrap()
                    .map(|p| p.rows_of(0).map(<[u8]>::to_vec).collect());

                assert_eq!(want.is_some(), got.is_some(), "{}", path.display());
                match (want, got) {
                    (Some(want), Some(got)) => {
                        assert_eq!(want, got, "{}", path.display())
                    }
                    _ => break,
                }
            }
        }
    }
}

#[test]
fn a_partial_frame_hands_out_only_final_rows() {
    for uvmode in UV_MODES {
        for path in corpus() {
            let bytes = fs::read(&path).unwrap();
            let mut whole = Decoder::new();

            whole
                .set_options(Options {
                    uvmode,
                    ..Options::default()
                })
                .unwrap();
            whole.set_format(Format::Rgba).unwrap();
            whole
                .open(&bytes)
                .unwrap_or_else(|e| panic!("cannot open {}: {e}", path.display()));
            if whole.info().unwrap().frame_count != 1 {
                continue;
            }

            let want: Vec<Vec<u8>> = whole
                .next_frame()
                .unwrap()
                .unwrap()
                .rows_of(0)
                .map(<[u8]>::to_vec)
                .collect();

            /* Each row is checked when it first counts as valid, which is when
             * a row handed out ahead of the loop filter would still differ. */
            for step in [251, 4093] {
                let mut streamed = Decoder::new();
                let mut checked = 0;

                streamed
                    .set_options(Options {
                        uvmode,
                        ..Options::default()
                    })
                    .unwrap();
                streamed.set_format(Format::Rgba).unwrap();
                streamed.open_stream().unwrap();
                for chunk in bytes.chunks(step) {
                    streamed.append(chunk).unwrap();
                    while streamed.next_frame().unwrap().is_some() {}

                    let Some((picture, rows)) = streamed.partial_frame().unwrap()
                    else {
                        continue;
                    };
                    let rows = rows as usize;

                    for (y, row) in
                        picture.rows_of(0).enumerate().take(rows).skip(checked)
                    {
                        assert_eq!(row, &want[y][..], "{} row {y}", path.display());
                    }
                    checked = checked.max(rows);
                }
                assert_eq!(checked, want.len(), "{}", path.display());
            }
        }
    }
}

#[test]
fn sub_frame_mode_reports_a_position() {
    for path in corpus() {
        let bytes = fs::read(&path).unwrap();
        let mut d = Decoder::new();

        d.set_format(Format::Argb).unwrap();
        d.set_animation(Animation::Subframe).unwrap();
        d.open(&bytes)
            .unwrap_or_else(|e| panic!("cannot open {}: {e}", path.display()));

        let info = d.info().unwrap();

        while let Some(picture) = d.next_frame().unwrap() {
            let (x, y) = picture.position();

            assert!(x >= 0 && y >= 0);
            assert!(x + picture.width() <= info.width);
            assert!(y + picture.height() <= info.height);
        }
    }
}

#[test]
fn flipping_reverses_the_rows() {
    for path in corpus() {
        let bytes = fs::read(&path).unwrap();
        let mut plain = Decoder::new();

        plain.set_format(Format::Rgba).unwrap();
        plain
            .open(&bytes)
            .unwrap_or_else(|e| panic!("cannot open {}: {e}", path.display()));

        let mut flipped = Decoder::new();

        flipped.set_format(Format::Rgba).unwrap();
        flipped
            .set_options(Options {
                flip: true,
                ..Options::default()
            })
            .unwrap();
        flipped.open(&bytes).unwrap();

        while let Some(want) = plain.next_frame().unwrap() {
            let want: Vec<Vec<u8>> = want.rows_of(0).map(<[u8]>::to_vec).collect();
            let got = flipped.next_frame().unwrap().expect("a matching frame");
            let got: Vec<Vec<u8>> = got.rows_of(0).map(<[u8]>::to_vec).collect();

            assert_eq!(want.len(), got.len(), "{}", path.display());
            for (a, b) in want.iter().zip(got.iter().rev()) {
                assert_eq!(a, b, "{}", path.display());
            }
        }
    }
}

fn decode_bytes(
    bytes: &[u8],
    format: Format,
    options: Options,
    subframe: bool,
    switch: Option<fn(&mut Decoder)>,
) -> Vec<u8> {
    let mut d = Decoder::new();

    d.set_format(format).unwrap();
    d.set_options(options).unwrap();
    if subframe {
        d.set_animation(Animation::Subframe).unwrap();
    }
    d.open(bytes).unwrap();

    let mut out = Vec::new();
    let mut index = 0;

    loop {
        // Change settings while the first batch is still pending.
        if index == 1 {
            if let Some(switch) = switch {
                switch(&mut d);
            }
        }
        let Some(picture) = d.next_frame().unwrap() else {
            break;
        };

        out.extend_from_slice(&picture.width().to_le_bytes());
        out.extend_from_slice(&picture.height().to_le_bytes());
        for plane in 0..picture.planes() {
            for row in picture.rows_of(plane) {
                out.extend_from_slice(row);
            }
        }
        index += 1;
    }
    out
}

/// Every decode, at every thread count, must produce the same bytes. Counts
/// that are not powers of two matter once work is divided into bands and
/// batches rather than handed over whole.
#[test]
fn the_thread_count_does_not_change_a_single_byte() {
    const COUNTS: [i32; 6] = [1, 2, 3, 5, 8, 16];

    for path in corpus() {
        let bytes = fs::read(&path).unwrap();

        for format in [Format::Rgba, Format::RgbaPre, Format::Rgb565, Format::Argb] {
            for subframe in [false, true] {
                let want = decode_bytes(
                    &bytes,
                    format,
                    Options {
                        n_threads: 1,
                        ..Options::default()
                    },
                    subframe,
                    None,
                );

                assert!(!want.is_empty(), "{} decoded nothing", path.display());
                for n_threads in COUNTS {
                    assert_eq!(
                        decode_bytes(
                            &bytes,
                            format,
                            Options {
                                n_threads,
                                ..Options::default()
                            },
                            subframe,
                            None
                        ),
                        want,
                        "{} in {format:?} at {n_threads} threads",
                        path.display()
                    );
                }
            }
        }
    }
}

/// Scaling splits the planes across threads and the rescaler carries state
/// down each one, so a scaled decode is swept separately.
#[test]
fn a_scaled_decode_is_the_same_at_any_thread_count() {
    for path in corpus() {
        let bytes = fs::read(&path).unwrap();

        for scale in [(64, 64), (0, 37), (320, 0)] {
            let want = decode_bytes(
                &bytes,
                Format::Rgba,
                Options {
                    n_threads: 1,
                    scale: Some(scale),
                    ..Options::default()
                },
                false,
                None,
            );

            for n_threads in [2, 3, 5, 8] {
                assert_eq!(
                    decode_bytes(
                        &bytes,
                        Format::Rgba,
                        Options {
                            n_threads,
                            scale: Some(scale),
                            ..Options::default()
                        },
                        false,
                        None
                    ),
                    want,
                    "{} scaled to {scale:?} at {n_threads} threads",
                    path.display()
                );
            }
        }
    }
}

/// Settings changed between frames apply to the frames that follow. A batch
/// decoded ahead bakes in the settings that were current when it ran, so it
/// has to be dropped when they change; otherwise the frames still in the
/// batch come out under the old ones and the decode stops agreeing with the
/// same call sequence on one thread.
#[test]
fn settings_changed_mid_animation_reach_the_next_frame() {
    type Switch = fn(&mut Decoder);

    let switches: [(&str, Switch); 6] = [
        ("extra-fancy", |d| {
            d.set_options(Options {
                uvmode: UvMode::ExtraFancy,
                ..Options::default()
            })
            .unwrap();
        }),
        ("fast-fancy", |d| {
            d.set_options(Options {
                uvmode: UvMode::FastFancy,
                ..Options::default()
            })
            .unwrap();
        }),
        ("planar", |d| d.set_format(Format::Yuv420p).unwrap()),
        ("filter", |d| {
            d.set_options(Options {
                bypass_filtering: true,
                ..Options::default()
            })
            .unwrap();
        }),
        ("format", |d| d.set_format(Format::RgbaPre).unwrap()),
        ("options", |d| {
            d.set_options(Options {
                uvmode: UvMode::Point,
                ..Options::default()
            })
            .unwrap();
        }),
    ];

    for path in corpus() {
        let bytes = fs::read(&path).unwrap();

        for (name, switch) in switches {
            let want = decode_bytes(
                &bytes,
                Format::Rgba,
                Options {
                    n_threads: 1,
                    ..Options::default()
                },
                false,
                Some(switch),
            );

            for n_threads in [2, 3, 5, 8, 16] {
                assert_eq!(
                    decode_bytes(
                        &bytes,
                        Format::Rgba,
                        Options {
                            n_threads,
                            ..Options::default()
                        },
                        false,
                        Some(switch)
                    ),
                    want,
                    "{} switching {name} at {n_threads} threads",
                    path.display()
                );
            }
        }
    }
}

#[test]
#[cfg(not(miri))]
fn caller_buffer_matches_borrowed_pixels_and_frame_timing() {
    for name in ["odd_a_lossy", "palette2bpp_rgb", "mixed_codecs", "lossy"] {
        let data = fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("wpd-test-data")
                .join(format!("{name}.webp")),
        )
        .unwrap();
        for (format, options) in [
            (Format::Bgra, Options::default()),
            (
                Format::Rgba,
                Options {
                    crop: Some((0, 0, 1, 1)),
                    scale: Some((37, 45)),
                    ..Options::default()
                },
            ),
            (
                Format::Rgba,
                Options {
                    crop: Some((1, 1, 15, 17)),
                    flip: true,
                    ..Options::default()
                },
            ),
            (
                Format::Bgra,
                Options {
                    crop: Some((1, 1, 15, 17)),
                    scale: Some((9, 0)),
                    flip: true,
                    ..Options::default()
                },
            ),
        ] {
            let mut borrowed = Decoder::new();
            let mut direct = Decoder::new();
            for d in [&mut borrowed, &mut direct] {
                d.set_format(format).unwrap();
                d.set_options(options).unwrap();
                d.open_borrowed(&data).unwrap();
            }
            while let Some(expected) = borrowed.next_frame().unwrap() {
                let row = expected.width() as usize * 4;
                let stride = row + 3;
                let len = (expected.height() as usize - 1) * stride + row;
                let mut dst = vec![0xac; len + 2];
                assert!(matches!(
                    direct.next_frame_into(&mut dst[1..len], stride),
                    Err(wpd::api::Error::BufferTooSmall)
                ));
                assert!(dst.iter().all(|&b| b == 0xac));
                let actual = direct
                    .next_frame_into(&mut dst[1..=len], stride)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    (actual.width(), actual.height(), actual.format()),
                    (expected.width(), expected.height(), format)
                );
                assert_eq!(
                    (actual.timestamp(), actual.duration()),
                    (expected.timestamp(), expected.duration())
                );
                for (got, want) in actual.rows_of(0).zip(expected.rows_of(0)) {
                    assert_eq!(got, want, "{name} {format:?}");
                }
                assert_eq!((dst[0], dst[len + 1]), (0xac, 0xac));
                assert!(dst[1..=len]
                    .chunks(stride)
                    .all(|r| r[row..].iter().all(|&b| b == 0xac)));
            }
            assert!(direct.next_frame_into(&mut [], 0).unwrap().is_none());
        }
    }
}

#[test]
fn native_lossless_caller_rows_match_the_corpus() {
    for path in corpus() {
        let data = fs::read(&path).unwrap();
        if wpd::api::info(&data).unwrap().coding != wpd::api::Coding::Lossless {
            continue;
        }
        for (format, padding, offset) in [(Format::Rgba, 0, 0), (Format::Bgra, 3, 1)] {
            let mut decoder = Decoder::new();
            decoder.set_format(format).unwrap();
            decoder.open_borrowed(&data).unwrap();
            let frame = decoder.next_frame().unwrap().unwrap();
            let row_bytes = frame.width() as usize * 4;
            let height = frame.height() as usize;
            let expected: Vec<u8> = frame.rows_of(0).flatten().copied().collect();
            decoder.rewind().unwrap();
            let stride = row_bytes + padding;
            let end = offset + (height - 1) * stride + row_bytes;
            let mut dst = vec![0xa5; end + 1];
            let output = decoder
                .next_frame_into(&mut dst[offset..end], stride)
                .unwrap()
                .unwrap();
            assert!(
                output.rows_of(0).eq(expected.chunks_exact(row_bytes)),
                "{}",
                path.display()
            );
            assert!(dst[..offset].iter().chain(&dst[end..]).all(|&b| b == 0xa5));
            assert!(dst[offset..end]
                .chunks(stride)
                .all(|r| r[row_bytes..].iter().all(|&b| b == 0xa5)));
            let (partial, rows) = decoder.partial_frame().unwrap().unwrap();
            assert_eq!(rows as usize, height);
            assert!(partial.rows_of(0).eq(expected.chunks_exact(row_bytes)));
        }
    }
}

#[test]
fn vp8l_transparency_survives_an_unset_vp8x_alpha_flag() {
    // Four RGBA (210, 100, 40, 80) pixels. The expected values come from
    // WebPDecode with MODE_RGBA, including its rounding when scaling to 1x1.
    let data = b"RIFF\x30\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0\x01\0\0\x01\0\0VP8L\x11\0\0\0\x2f\x01\x40\x00\x10\x07\x50\xb2\x4a\x17\xa5\x50\x81\x88\xe8\x7f\0\0";
    for (scale, rgba) in [
        (None, [210, 100, 40, 80]),
        (Some((1, 1)), [210, 99, 41, 80]),
    ] {
        for format in [Format::Rgba, Format::Bgra] {
            let mut expected = rgba;
            if format == Format::Bgra {
                expected.swap(0, 2);
            }
            let mut decoder = Decoder::new();
            decoder.set_format(format).unwrap();
            decoder
                .set_options(Options {
                    scale,
                    ..Default::default()
                })
                .unwrap();
            decoder.open_borrowed(data).unwrap();
            let mut dst = [0; 16];
            let frame = decoder.next_frame_into(&mut dst, 8).unwrap().unwrap();
            assert!(frame.rows_of(0).all(|row| row
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == expected)));
        }
    }
}

#[test]
#[cfg(not(miri))]
fn short_animation_buffer_allows_retry_with_a_different_alpha_format() {
    let bytes = fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("wpd-test-data/dispose_bg_fullframe.webp"),
    )
    .unwrap();
    for mode in [Animation::Composited, Animation::Subframe] {
        for skip in [0, 1] {
            let mut reference = Decoder::new();
            let mut retry = Decoder::new();
            for d in [&mut reference, &mut retry] {
                d.set_format(Format::Rgba).unwrap();
                d.set_animation(mode).unwrap();
                d.open_borrowed(&bytes).unwrap();
                for _ in 0..skip {
                    assert!(d.next_frame().unwrap().is_some());
                }
            }
            assert!(matches!(
                retry.next_frame_into(&mut [], 0),
                Err(wpd::api::Error::BufferTooSmall)
            ));
            for d in [&mut reference, &mut retry] {
                d.set_format(Format::RgbaPre).unwrap();
            }
            while let Some(expected) = reference.next_frame().unwrap() {
                let actual = retry.next_frame().unwrap().unwrap();
                assert_eq!(actual.timestamp(), expected.timestamp());
                assert!(actual.rows_of(0).eq(expected.rows_of(0)));
            }
            assert!(retry.next_frame().unwrap().is_none());
        }
    }
}

#[test]
#[cfg(not(miri))]
fn short_stream_buffer_allows_retry_with_a_different_filter() {
    let bytes = fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("wpd-test-data/lossy.webp"),
    )
    .unwrap();
    let options = Options {
        bypass_filtering: true,
        ..Options::default()
    };
    let mut reference = Decoder::new();
    reference.set_format(Format::Bgra).unwrap();
    reference.set_options(options).unwrap();
    reference.open_borrowed(&bytes).unwrap();
    let expected = reference.next_frame().unwrap().unwrap();

    let mut retry = Decoder::new();
    retry.set_format(Format::Bgra).unwrap();
    retry.open_stream().unwrap();
    retry.append(&bytes[..20]).unwrap();
    assert!(retry.next_frame_into(&mut [], 0).unwrap().is_none());
    let end = bytes.len() - 1;
    retry.append(&bytes[20..end]).unwrap();
    assert!(matches!(
        retry.next_frame_into(&mut [], 0),
        Err(wpd::api::Error::BufferTooSmall)
    ));
    retry.append(&bytes[end..]).unwrap();
    retry.end_of_stream().unwrap();
    retry.set_options(options).unwrap();
    let got = retry.next_frame().unwrap().unwrap();
    assert!(got.rows_of(0).eq(expected.rows_of(0)));
}
