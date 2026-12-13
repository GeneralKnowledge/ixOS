# Custom Metal kernels for Bonsai on the iPhone: feasibility and plan

Status: **proposal, 2026-12-07**, waiting for Reuben's go-ahead before any large change.
Phone: iPhone 15 Pro Max (A17 Pro GPU, 6 cores, LPDDR5 about 51 GB/s). Sibling work in the
1060 lab (GeneralKnowledge/1060, `experiments/llmasm/bonsai`, `experiments/lowbit/k1`) is
where the kernel lessons come from. The thread "Bring engine improvements to the ixOS AI lab"
owns MTP, the laptop model over Tailscale, the sampler fix and prefill measurement; this plan
doesn't touch those.

## 1. Short answer

- **Worth doing, for the 9B.** On the phone the 9B already reads its 2.56 GB of weights at
  about 94% of the memory bandwidth (18.7 tok/s), so a better Q2_0 kernel can't help. The
  only way to go faster per token is to read fewer bytes. Bonsai's weights are ternary, and
  Q2_0 stores them at 2.25 bits per weight. A 128-weight ternary block (26 bytes of base-3
  trits plus one fp16 scale, the PTQ1_0 layout the 27B uses) is **1.75 bits per weight, 22%
  fewer bytes**: 2.56 GB becomes about 1.99 GB. At the same bandwidth that is **about 24 tok/s
  (+28%)**, 21 to 24 to be safe. The 4B (29.3 tok/s, about 69% of bandwidth, so partly
  overhead-bound) would gain less, about +15 to 20%. It also lowers memory by about 0.55 GB on
  the 9B, which leaves room for a longer context or the MTP head.
- **It stacks with MTP.** MTP checks several tokens per weight pass; this makes each pass
  cheaper.
- **The risk is the decode, not the bandwidth.** Base-3 unpacking costs more arithmetic per
  weight than 2-bit masks. On the GTX 1060 the first PTQ1_0 kernels were decode-bound (50 to
  71 GB/s against 115 for Q2_0) until the access pattern was fixed (planes repack, activations
  staged in shared memory, 4 rows per warp: 117 to 131 GB/s). How much spare ALU the A17
  Pro GPU has at 51 GB/s is unknown, so **the first step is a 1-minute on-phone benchmark of
  the kernel alone** (section 4), with nothing in llama.cpp changed.
- **Output can stay identical in value.** If the Q2_0 file only uses codes 0, 1, 2 and each
  128-weight group shares one scale (as Bonsai is trained), the repack is lossless: every
  weight keeps its exact value and only the summation order changes. So greedy text should
  match Q2_0 exactly or split only at near-ties, which is the rule for becoming the default.
  `scripts/check-ternary-gguf.py` checks those two facts on the real file (section 5, step 0).
  **Confirmed 2026-12-08 on the laptop:** the 4B (1.201 to 0.939 GB) and, from the 1060 lab's
  family test, the 9B (2.557 to 1.997 GB) and 27B (7.626 to 5.947 GB) convert exactly, every tensor.

## 2. What the code says

| Fact | Where | Consequence |
|---|---|---|
| Device Lab links llama.cpp **b12596's prebuilt XCFramework** | `examples/device-lab/Package.swift` | Its Metal kernels are fixed: the release is built with `GGML_METAL_EMBED_LIBRARY=ON`, which embeds the `.metal` **source** and compiles it on the phone at load (`newLibraryWithSource`). There is no file or environment variable to swap kernels in that mode. A custom kernel inside llama.cpp means building llama.cpp ourselves. |
| Q2_0 = 64 weights in 18 bytes (2.25 bpw), code q means (q-1)*d | `ggml-common.h`, `ggml-quants.c` | Ternary uses 3 of the 4 codes, so a quarter of every 2-bit code is wasted, plus a scale per 64 instead of per 128. |
| Metal Q2_0 mat-vec: 8 rows per simdgroup, 2 simdgroups, per-bit `select` adds | `kernels/mul_mv.metal` | Already near the bandwidth on the 9B. It is the baseline the benchmark copies verbatim. |
| **TQ1_0 is refused on Metal** (`supports_op` returns false for mul_mat and get_rows) and is 256 weights per scale | `ggml-metal-device.m` | Stock TQ1_0 can't be used: it would fall back to the CPU, and one scale per 256 doesn't hold Bonsai's per-128 scales losslessly. We need our own type with PTQ1_0's 128-weight block. |
| Adding a type to Metal = a `dequantize_*` function plus template lines for `mul_mm` (prefill), `get_rows` (embedding), `mul_mv_ext` (2 to 5 tokens, MTP) and our own `mul_mv` | `kernels/*.metal`, `ggml-metal-device.cpp` | About 300 to 500 lines of patch in ggml, mostly mechanical. The CPU side needs `to_float`/`from_float` and a vec_dot for a laptop check. |
| Soundscape compiles Metal **source** on the phone (`makeLibrary(source:)`), proven on this iPhone | ledger `metal-rendering.toml` | A standalone compute benchmark needs no Mac and no llama.cpp change. |
| Device Lab's first build already cross-compiles **numpy's C code for iOS on Linux** with xtool's Darwin SDK (`ld64.lld`, `llvm-ar`) | `docs/linux-setup.md` | Building ggml and llama.cpp (C, C++ and a few Objective-C `.m` files) for iOS on Linux with clang and the same SDK is plausible. Embed mode only needs `.incbin` of the Metal source, which clang's assembler supports, so no Apple `metal` compiler is needed. Unproven until it links. |

## 3. Kernel design candidates

All read the same ternary weights; they differ in layout and decode. Each is a variant in the
benchmark, so the phone picks the winner.

| Variant | Layout | Decode per byte (5 weights) | Why it might win |
|---|---|---|---|
| **R: raw read** | 28-byte blocks | none (sums bytes) | The bandwidth ceiling for 1.75 bpw. Not a real kernel. |
| **Q2: llama.cpp Q2_0** | stock Q2_0 | 2-bit select adds | Baseline: should reproduce about 90% of bandwidth on the phone. |
| **A: arithmetic base-3** | PTQ1_0 block as is | `v *= 3; t = v >> 8; v &= 255` five times | Simplest, same as the 1060 fork's decode. Likely ALU-bound. |
| **P: planes** | repacked: trit k of every byte in a block grouped so one 32-bit load feeds 4 lanes of the same position | same arithmetic, better loads | The 1060 lesson: access pattern beat decode cost (63 to 72 GB/s became 130 to 145). |
| **L: byte table** | as A or P | 256-entry table in threadgroup memory: byte to 5 signed weights packed as `char` or `half` | Swaps 15 integer ops for one threadgroup read per byte. |
| **T: partial-sum table** (T-MAC style) | as P | per 5-activation group, a 243-entry table of partial dot products, built once per threadgroup and K-tile, reused across all rows in the threadgroup | About one lookup-add per 5 weights. Costs threadgroup memory (16 groups x 243 halves = 7.8 KB per 80-activation tile) and bank conflicts; worth one try. |

Shared choices, from the 1060 work: several rows per simdgroup (4 or 8), the activation slice
staged once in threadgroup memory, 16-byte aligned rows after repack, fp32 accumulation, and
the scale applied once per 128-weight block.

## 4. Quick on-phone benchmark ("Kernel Lab")

A small screen in Device Lab (Tools, next to AI Lab) that compiles the variants from Metal
source on the phone and runs them on random ternary weights at the 9B's real shapes. It
touches no llama.cpp code and no model file.

- **Built (2026-12-12):** Tools → Kernel Lab (`KernelLabModel.swift`, `KernelLabMetal.swift`,
  `KernelLabShaders.swift`, `KernelLabView.swift`). Variants Q2_0 (llama.cpp's kernel), ternary
  planes, ternary byte table, ternary blocks (AoS) and raw read, each at 1, 2, 3 and 5 activation
  columns per weight read (the MTP-verify reuse idea, for the porting plan). Weights are filled on
  the GPU with the same values in every layout; every kernel is checked against a CPU reference on
  64 rows before it is timed. The kernels were run in a CPU emulation in the cloud (error about 1e-7)
  but have not yet compiled with Apple's Metal compiler, which happens on the phone.
- **Shapes** (Bonsai-2-9B, hidden 4096): FFN up/gate 4096 to 12288, FFN down 12288 to 4096,
  a square 4096 x 4096 projection, and the tied output head 4096 to 248,320. Plus the 4B's
  shapes, read from its GGUF.
- **Per variant and shape:** median time over 50 runs after 5 warm-ups (GPU timestamps from
  `MTLCommandBuffer.gpuStartTime/gpuEndTime`), GB/s of weight bytes read, and the largest
  relative error against a CPU reference on the same weights. A wrong kernel shows "FAIL",
  never a speed.
- **The verdict line:** best ternary GB/s against Q2_0 GB/s and against raw read, and the
  projected 9B tok/s (18.7 x Q2_0 time / ternary time, summed over one token's shapes).
- **Output:** on screen, copyable, and logged through `forge device logs` so the laptop can read
  it without anyone typing numbers.
- **Run time:** about a minute; thermal state is shown, and the run refuses to start at
  "serious" so a hot phone doesn't skew it.
- **What the phone step proves:** whether the A17 Pro can decode 1.75-bit ternary at the same
  bandwidth as Q2_0. If the best variant reaches at least about 85% of Q2_0's GB/s while
  reading 22% fewer bytes, the 9B gets at least about +10% and step 2 is worth it. If not, we
  stop here having spent one screen.

Size: one Swift file for the screen and harness, one Metal source string, a CPU reference.
Swift only, so the Rust boundary is a row on the Tools list.

## 5. Plan

| Step | What | Where | Needs |
|---|---|---|---|
| 0 | Run `check-ternary-gguf.py` on the 9B and 4B Q2_0 files: are they ternary with one scale per 128? Prints the bytes after a repack. | laptop, seconds | laptop runner (batched) |
| 1 | Kernel Lab benchmark (section 4) | Device Lab branch, laptop build check | Reuben: install Device Lab, tap Run, 1 minute |
| 2 | Build llama.cpp b12596 ourselves on Linux (`scripts/prepare-llama.sh`: cmake + clang + xtool's iOS SDK, embed mode, static XCFramework, cached by commit), unchanged first, and prove Device Lab still runs the 9B at 18.7 tok/s | laptop, then phone | Reuben: one install and a chat |
| 3 | Patch: new ggml type for the 128-weight ternary block (matching PrismML's PTQ1_0 type id and layout so their files load too), CPU reference, Metal `mul_mv` (step 1's winner), `get_rows`, `mul_mm` and `mul_mv_ext` via `dequantize_*` | laptop | laptop CPU check: 64 greedy tokens Q2_0 vs repacked file, identical |
| 4 | Repack on the phone: Device Lab converts the Q2_0 file it already has into the ternary file (no new download, about 2 GB written, under a minute), only when step 0 said lossless | phone | Reuben: tap Convert |
| 5 | Phone A/B: 9B and 4B, Q2_0 against ternary, tok/s, first-token time, memory, and 64 greedy tokens compared (exact / near-tie / genuine counted separately). Ternary becomes the default only if identical or near-tie | phone | Reuben: one run |

Later kernel wins, once step 2 gives us our own llama.cpp build: prefill (`mul_mm` for the
ternary type, measured against the sibling thread's prefill numbers), fusing the 4B's small
ops where the profile shows dispatch overhead (it sits at 69% of bandwidth), and a ternary
MTP head. Each is its own toggle with the same identical-output rule.

## 5b. Update, 2026-12-13: PrismML already has PTQ1_0 Metal kernels

PrismML's llama.cpp fork (PrismML-Eng/llama.cpp, MIT) defines `GGML_TYPE_PTQ1_0 = 143` with exactly
the block above (24 bytes of 5-trit bytes, 2 bytes of 4-trit bytes, fp16 scale) and ships tuned
Metal kernels for it: a 1-column mat-vec that decodes trits as fp16 subnormals through a byte table
(`kernel_mul_mv_ptq1_0_f32_sn`, written because Apple GPUs can't co-issue integer and float work),
multi-column kernels for 2 to 8 columns, `mul_mm`, `get_rows`. The 1060 lab's `ternary_repack.py`
already writes PTQ1_0 GGUFs from Bonsai's Q2_0 files, losslessly. So:

- **Kernel Lab** now also times PrismML's two kernels on the same blocks and prints ours against theirs.
- **Step 3** (`scripts/build-llama-ios.sh`) builds llama.cpp for the iPhone on Linux into a static
  `Generated/llama/llama.xcframework`; `FORGE_LLAMA_LOCAL=1` makes Device Lab use it. It builds
  upstream b12596 by default; `LLAMA_REPO`/`LLAMA_REF` build any fork, and `scripts/llama-patches/`
  holds patches. Not yet run: the first run on the laptop proves it (or shows what CMake needs).
- **Step 4** becomes porting PrismML's PTQ1_0 type (CPU reference, Metal kernels) onto b12596 as a
  patch, rather than writing the type from scratch, unless Kernel Lab shows our kernel is faster on
  the phone, in which case ours replaces their 1-column kernel in that patch. Building PrismML's fork
  as is was checked and rejected for now: it lacks `llama_set_embeddings_nextn` and
  `llama_get_embeddings_nextn_ith`, which Device Lab's MTP work (PR 542) uses.
- **Step 4, first cut done (2026-12-13):** `scripts/llama-patches/0001-ptq1_0.patch` adds PTQ1_0 to
  b12596. CPU: the type, its quantize/dequantize and its dot product (PrismML's reference code).
  Checked on Linux: quantize then dequantize gives back exactly the Q2_0 values (max difference 0), and a
  4096-wide mat-mul matches Q2_0 within 1.5e-7. Metal, copied from PrismML unchanged: the 1-column
  subnormal kernel (used for 1-token decode, `GGML_METAL_PTQ1_SN=0` turns it off), the generic
  mat-vec, `mul_mv_ext` for 2 to 5 columns, `mul_mm` for prompts, `mul_mv_id`/`mul_mm_id`,
  `get_rows` and copy to f32/f16. Not ported: PrismML's experimental multi-column variants behind
  environment switches. The Metal side compiles only on the phone (the source is embedded and
  compiled at load); the decode helpers were checked by CPU emulation (dequantize exact, dot product
  within 2e-6 of the sum of terms). Proof still needed: the laptop build, then the phone loading a
  PTQ1_0 9B and giving the same tokens as the Q2_0 file.

## 6. Risks

- **Decode cost on the A17 Pro.** Settled by step 1 before anything else.
- **Building llama.cpp on Linux for iOS.** The numpy precedent says C compiles; Objective-C and
  the embed step are the unknowns. Falls back to the prebuilt framework for everything else if
  it fails, so nothing in the app breaks.
- **Bonsai's Q2_0 may not be exactly ternary per 128** (for example the output head or embedding
  quantized differently). Step 0 lists any tensor that isn't; those stay Q2_0 in the repacked
  file, which costs some of the gain.
- **Maintenance.** Our own llama.cpp build means rebasing a patch when we move off b12596.
  The patch is kept small and in one file per area so that is a short job.
