"""Hash complete decoded byte streams and compare the two binaries directly."""
import argparse
import csv
import hashlib
import subprocess
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("baseline", type=Path)
parser.add_argument("candidate", type=Path)
parser.add_argument("media", type=Path)
parser.add_argument("output", type=Path)
args = parser.parse_args()

def decode(binary, media, fmt):
    with subprocess.Popen([binary.resolve(), "--cpumask", "avx2", "--threads", "1",
                           "-f", fmt, "--muxer", "raw", media, "-"],
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
        checksum = hashlib.sha256()
        size = 0
        while block := process.stdout.read(1 << 16):
            checksum.update(block)
            size += len(block)
        code = process.wait()
        return code, size, checksum.hexdigest()

with args.output.open("w") as file:
    writer = csv.writer(file)
    writer.writerow(("media","format","exit_code","bytes","assembly_sha256","pr_sha256"))
    for media in sorted(args.media.rglob("*.webp")):
        for fmt in ("argb","yuva420p"):
            a, b = (decode(binary, media, fmt) for binary in (args.baseline,args.candidate))
            assert a == b and (a[0] or a[1]), (media,fmt,a,b)
            writer.writerow((media.relative_to(args.media),fmt,a[0],a[1],a[2],b[2]))
