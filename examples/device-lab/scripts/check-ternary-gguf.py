#!/usr/bin/env python3
"""Can a Ternary-Bonsai Q2_0 GGUF be repacked losslessly into a 1.75-bit ternary format?

Reads every Q2_0 tensor (ggml type 42: 64 weights = fp16 scale + 16 bytes of 2-bit codes,
code q means (q - 1) * d) and checks the two facts a lossless repack to PTQ1_0-style blocks
(128 trits = 26 bytes + one fp16 scale = 28 bytes) depends on:

  1. codes: only 0, 1, 2 appear (weights -d, 0, +d); code 3 (+2d) never does;
  2. scales: each pair of 64-blocks along a row (one 128 group) has the same fp16 scale.

Prints one line per tensor type, a per-tensor table for any tensor that fails, the byte
count now and after a repack, and a verdict. Needs only python3 and numpy. Run it on the
machine that has the model, for example:

    python3 -I check-ternary-gguf.py ~/models/Ternary-Bonsai-2-9B-Q2_0.gguf
"""
import struct
import sys

import numpy as np

Q2_0 = 42
# block size, bytes per block, for the types a Bonsai GGUF holds (others are reported as unknown)
TYPES = {0: ("F32", 1, 4), 1: ("F16", 1, 2), 8: ("Q8_0", 32, 34), 2: ("Q4_0", 32, 18),
         30: ("BF16", 1, 2), 41: ("Q1_0", 128, 18), 42: ("Q2_0", 64, 18), 35: ("TQ2_0", 256, 66),
         34: ("TQ1_0", 256, 54)}
SCALAR = {0: "B", 1: "b", 2: "H", 3: "h", 4: "I", 5: "i", 6: "f", 7: "?", 10: "Q", 11: "q", 12: "d"}


class Reader:
    def __init__(self, f):
        self.f = f

    def get(self, fmt):
        size = struct.calcsize("<" + fmt)
        return struct.unpack("<" + fmt, self.f.read(size))

    def string(self):
        (n,) = self.get("Q")
        return self.f.read(n).decode("utf-8", "replace")

    def value(self, vtype):
        if vtype in SCALAR:
            return self.get(SCALAR[vtype])[0]
        if vtype == 8:
            return self.string()
        if vtype == 9:
            (etype, n) = self.get("IQ")
            return [self.value(etype) for _ in range(n)]
        raise ValueError(f"unknown GGUF value type {vtype}")


def main(path):
    with open(path, "rb") as f:
        r = Reader(f)
        magic, version = r.get("4sI")
        if magic != b"GGUF" or version < 2:
            sys.exit(f"{path}: not a GGUF v2+ file")
        n_tensors, n_kv = r.get("QQ")
        meta = {}
        for _ in range(n_kv):
            key = r.string()
            (vtype,) = r.get("I")
            val = r.value(vtype)
            if not isinstance(val, list):
                meta[key] = val
        alignment = int(meta.get("general.alignment", 32))
        infos = []
        for _ in range(n_tensors):
            name = r.string()
            (nd,) = r.get("I")
            dims = r.get("Q" * nd)
            ttype, offset = r.get("IQ")
            infos.append((name, dims, ttype, offset))
        data_start = (f.tell() + alignment - 1) // alignment * alignment

        print(f"{path}\narchitecture={meta.get('general.architecture')} tensors={n_tensors}")
        by_type = {}
        failures = []
        total_now = total_after = 0
        code_hist = np.zeros(4, dtype=np.int64)
        for name, dims, ttype, offset in infos:
            n = int(np.prod(dims))
            tname, bs, bb = TYPES.get(ttype, (f"type{ttype}", None, None))
            nbytes = n // bs * bb if bs else 0
            total_now += nbytes
            t = by_type.setdefault(tname, [0, 0])
            t[0] += 1
            t[1] += nbytes
            if ttype != Q2_0:
                total_after += nbytes
                continue
            # Read a few rows at a time (about 16 MB), so even the 27B's output head stays small in RAM.
            row = dims[0]
            pairs_ok = row % 128 == 0
            row_bytes = row // 64 * 18
            n_rows = nbytes // row_bytes
            step = max(1, (16 << 20) // row_bytes)
            hist = np.zeros(4, dtype=np.int64)
            unequal = 0
            f.seek(data_start + offset)
            for start in range(0, n_rows, step):
                count = min(step, n_rows - start)
                raw = np.frombuffer(f.read(count * row_bytes), dtype=np.uint8).reshape(-1, 18)
                qs = raw[:, 2:]
                for s in (0, 2, 4, 6):
                    hist += np.bincount(((qs >> s) & 3).ravel(), minlength=4)
                if pairs_ok:
                    dd = raw[:, :2].copy().view(np.uint16).reshape(count, row // 64)
                    unequal += int(np.count_nonzero(dd[:, 0::2] != dd[:, 1::2]))
            code_hist += hist
            total_after += n // 128 * 28 if pairs_ok else nbytes
            if hist[3] or unequal or not pairs_ok:
                failures.append((name, dims, int(hist[3]), unequal, pairs_ok))

        for tname, (count, nbytes) in sorted(by_type.items(), key=lambda kv: -kv[1][1]):
            print(f"  {tname:6s} {count:4d} tensors {nbytes / 1e9:7.3f} GB")
        frac = code_hist / max(1, code_hist.sum())
        print("Q2_0 codes: " + "  ".join(f"{c}:{frac[c]:.4f}" for c in range(4)))
        if failures:
            print("FAILING TENSORS (name, dims, code-3 count, unequal 64-block scale pairs, row%128 ok):")
            for fl in failures[:40]:
                print("  ", *fl)
            if len(failures) > 40:
                print(f"   ... {len(failures) - 40} more")
        print(f"bytes now {total_now / 1e9:.3f} GB, after 1.75-bit repack {total_after / 1e9:.3f} GB "
              f"({total_after / max(1, total_now):.3f}x)")
        print("VERDICT: " + ("LOSSLESS repack possible" if not failures else
                             f"NOT lossless for {len(failures)} tensors"))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
