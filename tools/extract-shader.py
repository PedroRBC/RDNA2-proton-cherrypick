#!/usr/bin/env python3
"""Extract shader containers by their logged 16-digit BLAKE3 hash.

Usage: extract-shader.py SOURCE OUT_DIR HASH...
       extract-shader.py KNOWN_SHADERS OUT_DIR --list

SOURCE can be known-shaders.bin or the title's shaders.rpf (requires the
Python blake3 package). Keep the extracted containers outside the repository.
"""

import argparse
import mmap
import struct
import zlib
from pathlib import Path

STAGES = ("vertex", "pixel", "domain", "hull", "geometry", "compute", "amplification", "mesh")
HEADER = struct.Struct("<B32sI")
MARKER = b"\xe7\xdc\x0d\x00"
RECORD = struct.Struct("<IIII")


def book(data):
    at = 0
    while at + HEADER.size <= len(data):
        stage, digest, size = HEADER.unpack_from(data, at)
        start = at + HEADER.size
        at = start + size
        if at > len(data):
            break
        yield digest.hex()[:16], STAGES[stage] if stage < len(STAGES) else str(stage), data[start:at]


def archive(data):
    try:
        from blake3 import blake3
    except ImportError as err:
        raise SystemExit("install the Python blake3 package to scan shaders.rpf") from err

    at = data.find(MARKER, 4)
    while at != -1 and at + 12 <= len(data):
        size, _, copy, unpacked = RECORD.unpack_from(data, at - 4)
        if size == copy and 12 <= size <= len(data) - at and 32 <= unpacked <= 64 << 20:
            try:
                stream = zlib.decompressobj(-15)
                payload = stream.decompress(data[at + 12:at + size], unpacked + 1)
                if stream.eof and len(payload) == unpacked and payload.startswith(b"DXBC"):
                    yield blake3(payload).hexdigest()[:16], "shader", payload
            except zlib.error:
                pass
        at = data.find(MARKER, at + 4)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("out_dir", type=Path)
    parser.add_argument("hashes", nargs="*")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args()

    if args.list == bool(args.hashes):
        parser.error("supply shader hashes or --list")
    out = args.out_dir.resolve()
    if not args.list:
        if any((p / ".git").exists() or (p / ".victory-root").exists() for p in (out, *out.parents)):
            parser.error("put extracted shaders outside Git checkouts")
        out.mkdir(parents=True, exist_ok=True)

    missing = {h.lower() for h in args.hashes}
    walk = archive if args.source.suffix.lower() == ".rpf" else book
    with args.source.open("rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for digest, stage, payload in walk(data):
            if args.list:
                print(digest, stage, len(payload))
            elif digest in missing:
                path = out / f"{digest}.{stage}.bin"
                path.write_bytes(payload)
                print(path, len(payload))
                missing.remove(digest)
                if not missing:
                    break
    if missing:
        raise SystemExit("not found: " + ", ".join(sorted(missing)))


if __name__ == "__main__":
    main()
