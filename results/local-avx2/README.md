# Local AVX2 results for PR 43

The three native release binaries use Rust 1.100.1 with the workspace release
profile, the default Cargo features and one shared Intel Core i7-13700K. The
assembly baseline is `6fa9de20df3eacc5259751573c220ea6a7b03e5b`, the earlier PR
is `e82259d0625b90692861007f45d54ecfc1b86be6`, and the tuned PR is
`e9ced5ba47ebc57f510c26ad2d8da32eef700aa7`. All timings below compare whole
decoder invocations with an AVX2 CPU mask. Lower elapsed times are better.

## Results

| Output          | Earlier PR vs assembly, median | Tuned PR vs assembly, median | Change in sum of per-file times | Files at or faster than assembly |
| --------------- | -----------------------------: | ---------------------------: | ------------------------------: | -------------------------------: |
| Automatic       |                          +2.2% |                        -6.9% |                           -4.1% |                            55/65 |
| RGBA (bilinear) |                          +2.1% |                        -6.4% |                           -3.2% |                            54/65 |
| Point           |                          +2.2% |                        -6.0% |                           -2.2% |                            52/65 |
| Three-tap       |                          +1.4% |                        -6.5% |                           -3.6% |                            54/65 |
| Lanczos-5       |                          +1.1% |                        -6.3% |                           -3.8% |                            57/65 |
| 512 × 384 RGBA  |                          +4.4% |                        -7.3% |                           -8.1% |                            46/65 |
| rgb             |                          +3.5% |                        -4.5% |                           -1.2% |                            52/65 |
| bgr             |                          +3.3% |                        -4.2% |                           -2.0% |                            52/65 |
| rgbA            |                         +11.4% |                        -5.1% |                           -0.8% |                            52/65 |
| Argb            |                         +11.9% |                        -6.1% |                           -2.7% |                            55/65 |
| rgbA4444        |                         +19.4% |                        -4.9% |                           -0.2% |                            55/65 |
| bgrA4444        |                         +17.0% |                        -3.8% |                           -0.9% |                            53/65 |
| argb            |                          +2.6% |                        -6.6% |                           -3.4% |                            54/65 |
| bgra            |                          +2.5% |                        -5.4% |                           -2.9% |                            51/65 |
| bgrA            |                         +11.8% |                        -4.5% |                           -2.9% |                            54/65 |
| rgb565          |                          +6.9% |                        +0.0% |                           -1.5% |                            32/65 |
| rgba4444        |                          +8.5% |                        -5.6% |                           -3.0% |                            53/65 |
| bgr565          |                          +6.8% |                        -0.0% |                           -1.3% |                            33/65 |
| bgra4444        |                          +8.7% |                        -4.5% |                           -2.2% |                            52/65 |
| yuv420p         |                         +14.6% |                       -10.5% |                           -4.5% |                            57/65 |
| yuva420p        |                         +15.6% |                        -7.7% |                           -0.9% |                            58/65 |

With four decoder threads, automatic output changed by -6.8% and RGBA by -6.5%
at the median.

The longer paired runs measured 6.195 → 4.355 ms (-30.1%) for the scaled
gradient and 2.104 → 1.752 ms (-16.9%) for the four-thread partial-alpha
animation. The single-thread lossy still in RGBA measured 3.934 → 4.113 ms
(+4.5%), and the lossy still with alpha measured 1.214 → 1.281 ms (+5.5%) in
point sampling. Four-thread RGBA on the alpha still measured 1.638 → 1.553 ms
(-9.9%). The lossless still in YUV420 measured 2.506 → 2.491 ms (-0.5%), and the
gradient in YUVA420 measured 7.026 → 8.992 ms (+27.8%). Each percentage is a
median of paired ratios. Millisecond figures are medians of per-decode times for
each build, so the ratio of the two displayed times may differ slightly.

![Automatic and RGBA elapsed time distributions](decode-time.png)

![All 17 output formats](all-formats.png)

![Single-thread results across the default, chroma and resize configurations](output-options.png)

![Packed and premultiplied formats](packed-outputs.png)

![Planar and remaining packed formats](additional-outputs.png)

![Longer paired confirmation runs for selected files](confirmation.png)

## Coverage and method

The media were all 68 WebP files tracked at
`54b2d0e2876c4ca223e29a47c1871bad1ac6ad56` in the local test-data checkout and
five additional local WebP files. Sixty-five files decoded successfully and
eight returned errors. The CSVs identify every input. All 73 were included in
the output comparisons. Only the 65 decodable files appear in timing graphs.

Each row in a timing samples CSV records the wall time in milliseconds for a
batch of repeated end-to-end decodes. The shared repeat count in that row
applies to each binary. The timer includes process startup once per batch. The
baseline calibrated batch size to at least 25 ms, with a cap of 65,536 decodes.
All six three-binary trial orders occur equally often, in seeded random order.
`0` means assembly, `1` means the earlier PR and `2` means the tuned PR.
Automatic and RGBA outputs ran 12 trials per file on logical CPU 2. The four
extra output options ran six trials per file on logical CPU 6. The six packed
formats ran six trials per file on CPU 4. Nine more formats ran six trials per
file on CPU 12, completing all 17 supported output formats. The four-thread
automatic and RGBA runs used CPUs 0, 8, 10 and 14 and 12 trials per file.

The confirmation runs use 20 pairs per case with each order occurring ten times.
Batches target at least 80 ms, capped at 131,072 decodes. In these two-binary
CSVs, `0` means assembly and `1` means the tuned PR. The graphs and tables
weight each file equally unless described as a sum. Interquartile ranges show
the middle half of paired observations.

Correctness compared status and decoded frame digests, plus decoder diagnostics
on errors. [Single-thread comparisons](output-comparisons.csv) cover 23
configurations at scalar, SSE2 and AVX2, yielding 5,037 matches.
[Four-thread comparisons](four-thread-outputs.csv) compare four-thread AVX2 to
single-thread AVX2 assembly and add 1,679 matches.
[Numeric mask comparisons](mask-comparisons.csv) add 4,672 automatic and RGBA
checks across all 32 x86 mask combinations.
[AArch64 NEON comparisons](aarch64-comparisons.csv) add 1,679 checks from a
locally emulated release decoder against the AArch64 assembly build. The 23
configurations cover 17 output formats, three alternate chroma modes, two resize
dimensions and incremental input. All 237 native Meson tests and 360 checkasm
cases passed. Stylecheck passed and the AArch64 target cross-compiled on this
machine. All performance timings are native x86-64. The native release CLI grew
from 1,623,768 to 2,313,152 bytes. The forward planar alpha checkasm kernel
improved from roughly 353–359 ticks on d36508b to about 21 ticks per 256
samples, compared with 19 on assembly. The planar converter adds 256 KiB of
read-only alpha-weighted gamma values and 32 KiB of interpolated gamma values.

## Review

Two GPT-6.2 Sol High reviewers independently reviewed the PR head with fresh
context. The command for each was `$review 43`. The final round reported zero P1
findings. Earlier reviews identified packed-output and VP8 transform regressions
that are covered by the measurements above.

Two VP8L predictor kernels remain slower than assembly on nonzero residuals.
Release checkasm runs on the reference CPU showed about 2.2× as many cycles for
the single-row mode 11 select predictor and 1.5× for mode 13. An earlier review
measured four lossless fixtures end to end, all faster after migration. Other
individual AVX2 predictors also remained slower in checkasm.

## Reproduction

Build each named revision in a separate checkout with
`cargo +stable build --locked --release -p wpd-tool`. Substitute binary paths
and the corpus directory below. Single- and four-thread timing suites used
distinct physical cores. The longer confirmations started after the default and
four-thread suites finished on their respective cores. Both AArch64 binaries
were statically linked for aarch64-unknown-linux-musl.

```sh
python3 compare.py "$base" "$earlier" "$tuned" "$media" default-samples.csv 2 default
python3 compare.py "$base" "$earlier" "$tuned" "$media" options-samples.csv 6 options
python3 compare.py "$base" "$earlier" "$tuned" "$media" packed-samples.csv 4 packed
python3 compare.py "$base" "$earlier" "$tuned" "$media" formats-samples.csv 12 formats
python3 compare.py "$base" "$earlier" "$tuned" "$media" four-thread-samples.csv 0,8,10,14 four-threads
python3 confirm.py "$base" "$tuned" "$media" confirmation-samples.csv 2
python3 confirm.py "$base" "$tuned" "$media" confirmation-four-samples.csv 0,8,10,14 4
python3 verify.py "$base" "$tuned" "$media" output-comparisons.csv
python3 verify.py "$base" "$tuned" "$media" four-thread-outputs.csv 4
python3 verify.py "$base" "$tuned" "$media" mask-comparisons.csv masks
QEMU_AARCH64=qemu-aarch64 python3 verify.py "$arm_base" "$arm_tuned" "$media" aarch64-comparisons.csv aarch64
python3 plot.py . e9ced5b
python3 supplement.py .
```

The two plotting scripts require Matplotlib. The other scripts use the Python
standard library. Each graph is also available as SVG.
