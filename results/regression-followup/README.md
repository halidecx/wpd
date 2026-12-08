# Whole-decoder regression follow-up

The Intel Core i7-13700K ran AVX2 release builds from Rust 1.100.1. The assembly
base was `6fa9de20df3eacc5259751573c220ea6a7b03e5b`, the previously measured
revision was `402f465a22f95bb95880c7620d5a624c4fbe8751`, and the revised PR was
`e3f4f754364fcd9cdc7ceee06ed4ed767656123a`. Lower elapsed times are better.
AArch64 NEON ran locally under QEMU for correctness. All timings use native
x86-64.

## End-to-end timing

Each of the 65 decodable files ran in 23 configurations. 1,495 of the 1,495
estimated median elapsed times were lower than assembly, 0 were higher, and 0
had a 95% paired median interval wholly above zero. In 35 configurations, the
interval included zero. The result closest to baseline was -0.03% on
`palette4bpp_rgb.webp` (Lanczos-5, 1 thread). Its baseline and PR medians were
0.0782 and 0.0780 ms. The paired median interval was -0.42% to +0.23%.

| Output | 1 thread | 4 threads |
| ------ | -------- | --------- |
| auto   | -8.86%   | -9.57%    |
| rgba   | -11.18%  | -10.34%   |

![Whole-corpus decode times](corpus.png)

### Lossy files

Each cell uses a separate 20-pair focused run on one performance core.

| Media                   | Automatic | RGBA    | RGBA point |
| ----------------------- | --------- | ------- | ---------- |
| `lossy.webp`            | -2.70%    | -0.89%  | -0.17%     |
| `a_lossy.webp`          | -1.64%    | -1.44%  | -0.69%     |
| `simplelf-lossy.webp`   | -3.49%    | -2.63%  | -1.95%     |
| `anim_yuv.webp`         | -7.16%    | -6.28%  | -6.07%     |
| `a_lossy_cached.webp`   | -13.95%   | -6.70%  | -6.26%     |
| `a_lossy_gradient.webp` | -13.77%   | -13.14% | -12.67%    |
| `anim_yuva.webp`        | -6.41%    | -3.99%  | -3.37%     |

![Lossy decode times with paired intervals](lossy.png)

### Previously reported regressions

These are all positive median changes in the previous independent outlier and
focused runs. The summary and raw data also cover every positive result from the
much broader previous screen. The first fix at `326d2a2` turned both resize
slowdowns into improvements and exposed the remaining palette and four-thread
cases. Its [intermediate measurements](intermediate) are included in the figure.

| Media                                                       | Output   | Threads | Previous | Revised |
| ----------------------------------------------------------- | -------- | ------- | -------- | ------- |
| `damaged/vp8-3d641847c558f1e8e204ae6b9ae7a39829df71e8.webp` | scale    | 1       | +5.75%   | -45.80% |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` | scale    | 1       | +5.55%   | -39.71% |
| `sweep/gradient.webp`                                       | rgb      | 1       | +3.76%   | -6.23%  |
| `palette4bpp_rgb.webp`                                      | rgb565   | 1       | +2.33%   | -1.73%  |
| `a_lossy.webp`                                              | rgba     | 4       | +1.79%   | -1.19%  |
| `palette4bpp_rgb.webp`                                      | bgr565   | 1       | +1.69%   | -2.49%  |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` | rgba     | 1       | +1.62%   | -7.84%  |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` | auto     | 1       | +1.55%   | -8.63%  |
| `damaged/vp8-05386ead209a72d4411d4d0eadd0f9ed6235730c.webp` | yuva420p | 1       | +0.41%   | -8.18%  |
| `lossy.webp`                                                | point    | 1       | +0.03%   | -0.25%  |

![Change since the previous PR revision](regressions.png)

## Correctness and review

The [manifest](media.csv) records all 73 local WebPs, including eight expected
rejections. All 20,732 comparisons agreed. The differential runner checked
decoded-output MD5s and matched rejection status and diagnostics. An independent
raw-stream check also compared byte counts and SHA-256 digests, including all
frames.

| Verification                                                                   | Comparisons |
| ------------------------------------------------------------------------------ | ----------- |
| [Native scalar, SSE2, AVX2](verify/native.csv)                                 | 5,037       |
| [Four threads against assembly single-threaded](verify/four.csv)               | 1,679       |
| [Every numeric CPU mask](verify/masks.csv)                                     | 4,672       |
| [AArch64 NEON under QEMU](verify/aarch64.csv)                                  | 1,679       |
| [Every output format at 19×13 and 512×384](verify/scale-formats.csv)           | 2,482       |
| [Two threads against single-thread assembly](verify/threads-2.csv)             | 1,679       |
| [Three threads against single-thread assembly](verify/threads-3.csv)           | 1,679       |
| [Five threads against single-thread assembly](verify/threads-5.csv)            | 1,679       |
| [Complete raw ARGB and YUVA420p byte streams (SHA-256)](verify/raw-sha256.csv) | 146         |

All 237 Meson tests, 361 native checkasm tests, default and all-feature Cargo
workspace tests, Rust 1.89 workspace checks and repository stylecheck passed.
Two fresh GPT-6.2 Sol High reviewers found a planar routing defect and scalar
Clippy issue on the preceding revision. After the first fix, two fresh reviewers
received only `$review 43` and returned zero findings. They independently
checked another 1,540 baseline comparisons and 816 comparisons between thread
counts. The C API suite also exposed stale rows after a complete opaque frame
followed partial conversion. The final fix preserves whole-frame readiness and
invalidates the partial buffer’s format. On the final revision, fresh GPT-6.2
Sol High reviewers received only `$review 43`. One verified 3,504 baseline
comparisons and 1,600 SIMD-versus-scalar scaled comparisons. Another checked the
conversion and driver tests and all 361 native checkasm cases.

## Isolated kernels and executable size

Four standalone nonzero-residual VP8L predictor microbenchmarks still take more
cycles than assembly on this host. Eight alternating checkasm runs per
executable used logical CPU 4. The table uses AVX2 where available. The assembly
binary selects its SSE4 implementation for the single-row mode 13 kernel. These
measurements exercise the isolated operations with randomized data. The full
decoder measurements above include the real residuals, dispatch and surrounding
pipeline.

| VP8L predictor     | Assembly cycles | PR cycles | Change   |
| ------------------ | --------------- | --------- | -------- |
| `pred_add_11`      | 965             | 2,705     | +180.19% |
| `pred_add_13`      | 1,204           | 1,835     | +52.31%  |
| `pred_add_pair_11` | 1,626           | 2,711     | +66.78%  |
| `pred_add_pair_13` | 1,695           | 1,968     | +16.09%  |

The native release CLI grew from 1,623,768 to 2,574,640 bytes.
[Raw kernel cycles](micro.csv).

## Reproduction and data

- [Primary results for every configuration](summary.csv),
  [benchmark harness](measure.py), [focused harness](focus.py),
  [differential harness](verify.py), [raw-stream harness](raw.py),
  [analysis and plots](report.py).
- The [screen](screen) ran eight balanced-order pairs per media/configuration
  with a 36 ms target baseline batch. The [confirmation](confirm) ran 24
  balanced-order pairs targeting 95 ms for all 80 configurations flagged by
  either screen or the previous focused runs. The
  [single-thread focused run](focused.csv) and
  [four-thread focused run](four-focused.csv) added 20 pairs with approximately
  100 ms baseline batches. The [long confirmation](repeat) used 64 pairs
  targeting 145 ms, including all positive confirmation or focused results and
  the previously marginal lossy and palette cases.
- Both binaries decoded the same file, options and repeat count to `/dev/null`
  in a randomized, balanced sequence. Wall time includes startup. Assembly
  determined the repeat count, and both binaries warmed up first. Each
  single-thread group had a dedicated physical core. The four-thread group had
  four dedicated physical cores.
- The per-configuration estimate is the median of paired PR/base elapsed-time
  changes. Independent targeted samples supersede exploratory screen samples.
  All targeted samples of a given configuration are pooled. The reported 95%
  intervals use binomial order statistics and describe individual
  configurations. They are not simultaneous confidence intervals for the entire
  corpus. Corpus-level medians weight each file equally.
- From the source repository run
  `python3 measure.py BASE PR wpd-test-data screen --trials 8 --batch 36`, then
  `python3 measure.py BASE PR wpd-test-data confirm --slower screen intermediate/screen intermediate/confirm --previous ../whole-decoder --trials 24 --batch 95`.
  Reproduce plots with `python3 report.py` from this evidence directory with
  Matplotlib installed. The [previous report](../whole-decoder/README.md)
  contains the original timing measurements and input provenance.
