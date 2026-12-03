# Whole-decoder benchmarks for PR 43

PR 43 replaces 23 handwritten assembly files with Rust SIMD kernels using
`fearless_simd` 1.3.0. VP8 row decoding, coefficient parsing, range decoding,
plane allocation and alpha writes were also tuned on this machine.

## Results on the reference machine

The Intel Core i7-13700K used AVX2 and the default Cargo release profile with
Rust 1.100.1. Times include the full CLI decode. A negative percentage means
less elapsed time than the handwritten assembly at
`6fa9de20df3eacc5259751573c220ea6a7b03e5b`. The earlier PR was
`e9ced5ba47ebc57f510c26ad2d8da32eef700aa7`. The measured PR was
`7b759f5ca4310bff0abfc0c362d2fb0e0ec31fbb`.

| Output    | Threads | Median change across files | Change in sum of per-file median times | Files faster out of 65 |
| --------- | ------: | -------------------------: | -------------------------------------: | ---------------------: |
| auto      |       1 |                     -8.45% |                                 -5.97% |                     61 |
| rgba      |       1 |                     -7.34% |                                 -4.62% |                     59 |
| auto      |       4 |                     -8.68% |                                 -9.76% |                     60 |
| rgba      |       4 |                     -8.25% |                                 -2.88% |                     60 |
| point     |       1 |                     -7.56% |                                 -4.51% |                     58 |
| three-tap |       1 |                     -7.74% |                                 -5.53% |                     60 |
| Lanczos-5 |       1 |                     -7.54% |                                 -5.14% |                     60 |
| scale     |       1 |                     -8.58% |                                 -9.05% |                     52 |
| rgb       |       1 |                     -5.76% |                                 -3.88% |                     59 |
| bgr       |       1 |                     -5.70% |                                 -4.09% |                     57 |
| rgbA      |       1 |                     -6.71% |                                 -4.66% |                     58 |
| Argb      |       1 |                     -7.12% |                                 -4.65% |                     60 |
| rgbA4444  |       1 |                     -6.24% |                                 -4.28% |                     62 |
| bgrA4444  |       1 |                     -5.72% |                                 -4.44% |                     63 |
| argb      |       1 |                     -8.07% |                                 -5.24% |                     63 |
| bgra      |       1 |                     -6.64% |                                 -4.72% |                     59 |
| bgrA      |       1 |                     -6.14% |                                 -4.46% |                     57 |
| rgb565    |       1 |                     -2.14% |                                 -3.99% |                     51 |
| rgba4444  |       1 |                     -6.70% |                                 -4.96% |                     61 |
| bgr565    |       1 |                     -1.92% |                                 -3.98% |                     50 |
| bgra4444  |       1 |                     -5.75% |                                 -4.51% |                     61 |
| yuv420p   |       1 |                    -12.96% |                                 -5.99% |                     63 |
| yuva420p  |       1 |                     -8.35% |                                 -2.05% |                     62 |

## Lossy inputs

Each cell is the median change in elapsed time over 20 paired, single-thread
trials.

| File                    | Automatic | RGBA bilinear | RGBA point |
| ----------------------- | --------: | ------------: | ---------: |
| `lossy.webp`            |    -2.36% |        -0.37% |     +0.14% |
| `a_lossy.webp`          |    -1.60% |        -1.43% |     -0.58% |
| `simplelf-lossy.webp`   |    -3.59% |        -2.89% |     -2.09% |
| `anim_yuv.webp`         |    -6.96% |        -6.28% |     -5.67% |
| `a_lossy_cached.webp`   |   -13.63% |        -6.27% |     -5.08% |
| `a_lossy_gradient.webp` |   -13.11% |       -12.10% |    -11.69% |
| `anim_yuva.webp`        |    -5.95% |        -3.27% |     -2.59% |

The four-thread confirmation found a regression for `a_lossy.webp` in automatic
output (+7.4%) and RGBA (+7.8%). The larger `lossy.webp` decoded to RGBA in 2.8%
less time with four threads.

![Lossy results and interquartile ranges](lossy.png)

## Remaining regressions

The 2048 × 2048 lossless gradient took 6.845 ms with assembly and 8.833 ms with
the PR to decode to YUVA420 (+29.2% median paired change). The same image
resized to 512 × 384 RGBA fell from 5.897 to 4.111 ms (−30.3%). The six-trial
output-format sweep found `palette4bpp_rgb.webp` 11.2% slower in RGB565 and
BGR565. Earlier kernel-level tests also found slower VP8L predictors 11 and 13
with nonzero residuals. The x86-64 release CLI is 2,463,832 bytes against
1,623,768 bytes for assembly.

![Planar output and resizing](planar.png)

![Full-corpus default outputs](corpus.png)

![All output formats](formats.png)

## Correctness and review

All 73 WebP files in the local test-data checkout were checked, including 68
tracked at `54b2d0e2876c4ca223e29a47c1871bad1ac6ad56` and five additional local
files. Sixty-five decoded successfully. All output frame MD5s, error statuses
and compared diagnostics agreed with the corresponding assembly executable.

| Comparisons                                                             | Checks |
| ----------------------------------------------------------------------- | -----: |
| [Scalar, SSE2 and AVX2 across 23 configurations](native.csv)            |  5,037 |
| [AVX2 with four threads against single-thread assembly](four-check.csv) |  1,679 |
| [All 32 numeric CPU masks in automatic and RGBA output](masks.csv)      |  4,672 |
| [AArch64 NEON via QEMU across 23 configurations](aarch64.csv)           |  1,679 |

All 237 Meson tests and 360 checkasm cases passed. The all-features Cargo
workspace tests, Rust 1.89 workspace check and repository stylecheck passed. Two
fresh GPT-6.2 Sol High reviewers independently reviewed the measured commit with
`$review 43` as the entire task prompt. Both reported zero P1 findings.

## Reproduction and interpretation

[compare.py](compare.py) times the three release builds in balanced, seeded
random order on every decodable file. Each row contains one elapsed time in
milliseconds per binary for a batch of repeated decodes to `/dev/null`. Batch
lengths are calibrated against assembly, targeting at least 25 ms. Order codes
use 0 for assembly, 1 for the earlier PR, and 2 for the measured PR.

- [Default](default.csv) and [four-thread](four.csv) runs use 12 trials per file
  and format. One-thread runs use logical CPU 2 and four-thread runs use CPUs 0,
  8, 10 and 14.
- [Chroma filters and resize](options.csv), [packed formats](packed.csv) and
  [remaining formats](formats.csv) use six trials per file and format. These
  suites run on CPUs 2, 4 and 6, respectively.
- [confirm.py](confirm.py) uses the two endpoint binaries, a target of at least
  80 ms, and 20 trials split evenly between the two possible orders. The
  [single-thread results](focused.csv) use CPU 6 and the
  [four-thread results](four-focused.csv) use CPUs 0, 8, 10 and 14.
- [verify.py](verify.py) compares every output frame, or status and decoder
  diagnostics for rejected input. Configurations cover 17 output formats, three
  alternative filters, two resize geometries and incremental input.
- [plot.py](plot.py) reads the raw timings and regenerates the PNG and SVG
  graphs and per-file summary CSVs using Python and Matplotlib. Each file's
  percentage is the median of the paired head/baseline time ratios minus one,
  expressed as a percentage. Each per-file time is the median duration for that
  binary divided by the number of decodes. These two estimators can differ,
  particularly when threaded timing is variable. All speed measurements came
  from this x86-64 machine. AArch64 was checked locally under emulation for
  correctness.
