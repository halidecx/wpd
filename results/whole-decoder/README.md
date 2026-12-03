# Whole-decoder benchmarks for PR 43

Replace 23 handwritten assembly files with Rust kernels using `fearless_simd`
1.3.0 for AArch64 NEON and x86-64, including AVX2. The C checkasm adapters
exercise the kernels used by the decoder. VP8 now stages modes, coefficients and
reconstruction by macroblock row. Workers size their row buffers on demand. VP8L
builds trivial and two-symbol Huffman trees directly. The VP8 range decoder
defers normalization, and color conversion skips opaque alpha blocks, packs
RGB565 and BGR565 in vectors, and reuses planar output after comparing both
source rows byte for byte.

## Corpus performance

Negative percentages mean less elapsed time than assembly. The median gives each
of the 65 decodable files equal weight. The sum weights larger decodes by their
measured duration.

| Output    | Threads | Median per-file change | Change in sum of per-file times | Files faster |
| --------- | ------: | ---------------------: | ------------------------------: | -----------: |
| auto      |       1 |                -11.85% |                          -5.96% |        64/65 |
| rgba      |       1 |                 -9.86% |                          -4.78% |        61/65 |
| auto      |       4 |                -12.28% |                          -9.01% |        62/65 |
| rgba      |       4 |                -10.58% |                          -7.39% |        64/65 |
| point     |       1 |                -10.37% |                          -4.71% |        62/65 |
| three-tap |       1 |                -10.62% |                          -5.55% |        64/65 |
| Lanczos-5 |       1 |                -10.44% |                          -5.29% |        64/65 |
| scale     |       1 |                 -7.70% |                          -8.84% |        52/65 |
| rgb       |       1 |                 -8.56% |                          -4.14% |        61/65 |
| bgr       |       1 |                 -8.42% |                          -4.70% |        59/65 |
| rgbA      |       1 |                 -9.28% |                          -3.66% |        61/65 |
| Argb      |       1 |                -10.22% |                          -4.94% |        63/65 |
| rgbA4444  |       1 |                 -8.72% |                          -4.45% |        62/65 |
| bgrA4444  |       1 |                 -7.96% |                          -4.55% |        63/65 |
| argb      |       1 |                -11.37% |                          -5.66% |        65/65 |
| bgra      |       1 |                 -9.47% |                          -4.57% |        62/65 |
| bgrA      |       1 |                 -8.58% |                          -4.45% |        62/65 |
| rgb565    |       1 |                 -7.94% |                          -3.75% |        62/65 |
| rgba4444  |       1 |                 -9.57% |                          -4.72% |        62/65 |
| bgr565    |       1 |                 -8.39% |                          -3.94% |        60/65 |
| bgra4444  |       1 |                 -8.58% |                          -4.65% |        61/65 |
| yuv420p   |       1 |                -13.13% |                          -9.25% |        63/65 |
| yuva420p  |       1 |                 -9.37% |                          -7.82% |        63/65 |

![Decode time across the full corpus](corpus.png)

![Performance by output format](formats.png)

## Lossy decoding

Each cell is the median change in 20 paired single-thread trials.

| Lossy file              | Automatic | RGBA bilinear | RGBA point |
| ----------------------- | --------: | ------------: | ---------: |
| `lossy.webp`            |    -2.23% |        -0.29% |     +0.03% |
| `a_lossy.webp`          |    -1.41% |        -1.47% |     -0.60% |
| `simplelf-lossy.webp`   |    -4.48% |        -3.48% |     -2.55% |
| `anim_yuv.webp`         |    -7.21% |        -6.75% |     -6.14% |
| `a_lossy_cached.webp`   |   -13.55% |        -6.20% |     -5.33% |
| `a_lossy_gradient.webp` |   -13.94% |       -12.87% |    -12.58% |
| `anim_yuva.webp`        |    -6.51% |        -3.88% |     -3.24% |

![Lossy results](lossy.png)

![Three tuning checkpoints](tuning.png)

The first two checkpoints in this graph come from the earlier
[SIMD measurements](https://github.com/halidecx/wpd/tree/47e6f40a25d04299a3d5206a529d43dc6b003c6c/results/local-avx2)
and
[row-decoder measurements](https://github.com/halidecx/wpd/tree/9a880b41aa6a262df602fa4af1c85240bb2bfde7/results/lossy-decoder).
Each revision was timed against assembly in its own paired run.

## Confirmation runs and remaining costs

| File                            |   Output | Threads | Assembly → PR and paired change |
| ------------------------------- | -------: | ------: | ------------------------------: |
| `sweep/gradient.webp`           | yuva420p |       1 |       6.945 → 6.262 ms (-9.44%) |
| `sweep/gradient.webp`           |    scale |       1 |      5.953 → 4.196 ms (-29.52%) |
| `lossless.webp`                 |  yuv420p |       1 |       2.495 → 2.493 ms (-0.03%) |
| `huffman_simple_single.webp`    |     auto |       1 |      0.001 → 0.000 ms (-23.72%) |
| `huffman_simple_duplicate.webp` |     auto |       1 |      0.001 → 0.000 ms (-24.71%) |
| `huffman_simple_forms.webp`     |     auto |       1 |      0.001 → 0.001 ms (-26.08%) |
| `palette4bpp_rgb.webp`          |   rgb565 |       1 |       0.026 → 0.026 ms (+2.33%) |
| `palette4bpp_rgb.webp`          |   bgr565 |       1 |       0.026 → 0.026 ms (+1.69%) |
| `anim_rgb.webp`                 |   rgb565 |       1 |       1.166 → 1.102 ms (-5.53%) |
| `a_lossy.webp`                  |     auto |       4 |       0.377 → 0.372 ms (-0.64%) |
| `a_lossy.webp`                  |     rgba |       4 |       0.455 → 0.464 ms (+1.79%) |
| `lossy.webp`                    |     rgba |       4 |       2.105 → 1.993 ms (-5.30%) |

[outliers.py](outliers.py) selected the two largest median regressions in each
broad suite and repeated them independently after the other timings finished.
Each confirmation used 20 paired trials. [Raw outlier timings](outliers.csv).

| File                                                        |   Output | Threads | Broad sweep | Confirmation | Assembly (ms) | PR (ms) |
| ----------------------------------------------------------- | -------: | ------: | ----------: | -----------: | ------------: | ------: |
| `damaged/vp8-3d641847c558f1e8e204ae6b9ae7a39829df71e8.webp` |    scale |       1 |      +6.18% |       +5.75% |        0.5231 |  0.5532 |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` |    scale |       1 |      +5.70% |       +5.55% |        0.6305 |  0.6659 |
| `sweep/gradient.webp`                                       |      rgb |       1 |      +3.34% |       +3.76% |        3.3058 |  3.4285 |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` |     rgba |       1 |      +1.31% |       +1.62% |        0.2271 |  0.2306 |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` |     auto |       1 |      +1.85% |       +1.55% |        0.2063 |  0.2095 |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` | yuva420p |       1 |      +4.70% |       +0.41% |        0.2174 |  0.2182 |
| `palette4bpp_rgb.webp`                                      |     auto |       4 |      +1.41% |       -0.16% |        0.0788 |  0.0786 |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` |     auto |       4 |      +0.32% |       -1.47% |        0.2040 |  0.2008 |
| `damaged/vp8-1106e5ea9977c4e83826977b05a664ba311fd396.webp` |   bgr565 |       1 |      +9.26% |       -5.55% |        1.7042 |  1.6097 |
| `damaged/vp8-fd4b9d6c836f6b8c5d6e6705e4e98261dfabb0be.webp` |     rgbA |       1 |      +6.20% |       -7.83% |        1.9075 |  1.7582 |

![Outlier confirmation](outliers.png)

In the independent outlier confirmation, the largest increase was +5.75% for
`damaged/vp8-3d641847c558f1e8e204ae6b9ae7a39829df71e8.webp` when resized to 512
× 384 RGBA on one thread, from 0.5231 to 0.5532 ms. Prior standalone checkasm
timings also found slower VP8L predictors in modes 11 and 13 on nonzero
residuals. The native release CLI is 2,484,552 bytes, compared with 1,623,768
bytes for the assembly baseline.

![Four-thread confirmation](four-threads.png)

![Planar output and resizing](planar.png)

## Correctness and review

All 73 local WebP files were compared with the corresponding assembly
executable. Sixty-five decoded successfully and eight returned the expected
errors. All 13,067 comparisons matched per-frame MD5s or rejection status and
decoder diagnostics. All 237 Meson tests and 360 native checkasm cases passed,
including RGB565 and BGR565, as did all-features Cargo workspace tests, the Rust
1.89 workspace check and repository stylecheck. AArch64 NEON correctness was
tested locally under QEMU. All performance measurements come from this x86-64
machine.

| Correctness comparisons                                              | Count |
| -------------------------------------------------------------------- | ----: |
| [Native scalar, SSE2 and AVX2](native.csv)                           | 5,037 |
| [Native four threads against single-thread assembly](four-check.csv) | 1,679 |
| [All 32 numeric CPU masks](masks.csv)                                | 4,672 |
| [AArch64 NEON against AArch64 assembly](aarch64.csv)                 | 1,679 |

Two fresh GPT-6.2 Sol High reviewers independently reviewed `402f465a` with
`$review 43` as their entire prompt. Both completed with zero findings. One
additionally compared 1,600 decodes of 64 generated WebP files against assembly,
across dimensions, lossy qualities, lossless encoding, output formats, filters,
scales, CPU masks, streaming and threads. All 1,600 matched.

## Measurement method

The Intel Core i7-13700K ran stable Rust 1.100.1 with the default Cargo release
profile. The handwritten assembly baseline was
`6fa9de20df3eacc5259751573c220ea6a7b03e5b`, the previous PR commit was
`7b759f5ca4310bff0abfc0c362d2fb0e0ec31fbb`, and the measured PR was
`402f465a22f95bb95880c7620d5a624c4fbe8751`. The [input manifest](media.csv)
records sizes and SHA-256 hashes. The corpus consists of the 68 files tracked at
`54b2d0e2876c4ca223e29a47c1871bad1ac6ad56` plus five additional WebP files in
the local checkout.

- [compare.py](compare.py) times three complete CLI releases on every decodable
  file. Each row is one batch of repeated decodes to `/dev/null`. Counts are
  calibrated with assembly, targeting at least 25 ms per batch. The six possible
  execution orders occur equally often in seeded random order. Codes use 0 for
  assembly, 1 for the previous PR and 2 for the measured PR.
- [Default](default.csv) and [four-thread](four.csv) runs use 12 trials per file
  and format. Single-thread runs use logical CPU 2, and four-thread runs use
  CPUs 0, 8, 10 and 14. [Chroma filters and resize](options.csv),
  [packed formats](packed.csv) and [remaining formats](formats.csv) use six
  trials each on CPUs 2, 4 and 6 respectively. The broad timing suites ran
  concurrently on disjoint CPU sets after correctness testing finished. The two
  focused timing suites then ran in sequence.
- [confirm.py](confirm.py) compares assembly and the PR in 20 trials equally
  split between the two possible orders, targeting at least 80 ms per batch. The
  [one-thread results](focused.csv) use CPU 6 and the
  [four-thread results](four-focused.csv) use CPUs 0, 8, 10 and 14.
- [verify.py](verify.py) covers 17 output formats, three alternate filters, two
  resize geometries and incremental input. The four verification CSVs list every
  input and exit status.
- [plot.py](plot.py) regenerates the PNG and SVG graphs and summary CSVs using
  Python and Matplotlib. Per-file changes are medians of paired elapsed time
  ratios, expressed as percentages. Times in milliseconds are separate medians
  of the two binaries' batch times divided by repeat count. Ratios of the
  displayed times can differ from the paired estimator, particularly for
  threaded runs.
