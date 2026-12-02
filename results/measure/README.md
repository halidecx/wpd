# Reproducing the native x86-64 comparisons

Build the two revisions on the same machine with stable Rust 1.100.1 and
`cargo build --release --locked -p wpd-tool`. Run the scripts with Python 3, the
paths to both CLI binaries, and the directory containing the WebP files. The
benchmark searches subdirectories. The public media revision is
`54b2d0e2876c4ca223e29a47c1871bad1ac6ad56`. The published x86 measurements also
include five local fixtures.

```sh
python3 compare-output.py   /path/to/assembly/wpd /path/to/pr/wpd wpd-test-data parity.csv
python3 compare-timing.py   /path/to/assembly/wpd /path/to/pr/wpd wpd-test-data timing.csv 2
python3 compare-output-options.py /path/to/assembly/wpd /path/to/pr/wpd wpd-test-data options.csv 6
```

The final argument to each timing script selects a logical CPU. Both decoders
use one thread. Each sample times a fresh CLI process with repeated decodes. For
each input and output configuration, the recorded ratio is the median of paired
PR-to-assembly elapsed times. The corpus median weights each decodable file
equally. Inputs that both versions reject appear in the output comparisons.
