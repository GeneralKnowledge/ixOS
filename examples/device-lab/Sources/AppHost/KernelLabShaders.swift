/// Metal source for Kernel Lab, compiled on the phone with
/// `makeLibrary(source:)` (Linux can't compile `.metal` files). Plain text,
/// so this file imports nothing.
///
/// Every kernel computes `dst[c * rows + row] = sum_k W[row][k] * x[c * K + k]`
/// for `NC` activation columns, reading each weight once. The weights are
/// ternary (-1, 0, +1) with one fp16 scale per 128, stored three ways:
///
/// - Q2_0: llama.cpp b12596's block (64 weights: fp16 scale + 16 bytes of
///   2-bit codes, code q means (q - 1) * d). `kq2` is llama.cpp's
///   `kernel_mul_mv_q2_0_f32` (8 rows per simdgroup, 2 simdgroups), with a
///   loop over columns added; at NC = 1 it does the same work in the same order.
/// - Ternary AoS: 128 weights in 28 bytes (26 bytes of base-3 trits, 5 per
///   byte and 4 in the last two, then the fp16 scale), the 27B's PTQ1_0 size.
/// - Ternary planes: the same 28 bytes split so neighbouring lanes read
///   neighbouring blocks: A = 16 bytes, B = 8 bytes, C = 2 bytes + scale.
///
/// - PrismML's own PTQ1_0 kernels (their fork of llama.cpp), on the AoS
///   blocks, which are exactly their `block_ptq1_0`.
///
/// Trit order inside a block: byte j < 16 holds elements s*16 + j, byte
/// 16 + j (j < 8) holds 80 + s*8 + j, byte 24 + k holds 120 + 2s + k, for
/// s = 0..4 (0..3 in the last two bytes). A byte b decodes as
/// `v = b; repeat { v *= 3; trit = v >> 8; v &= 255 }`, two bytes at a time
/// in 16-bit halves of a 32-bit word.
enum KernelLabShaders {
    static let source = #"""
#include <metal_stdlib>
using namespace metal;

#define FOR_UNROLL(x) _Pragma("clang loop unroll(full)") for (x)

struct KArgs {
    uint K;      // weights per row
    uint rows;   // rows of the matrix
    uint nb;     // 128-weight blocks per row
    uint total;  // fill kernels: blocks to write (all copies)
};

// ---------------------------------------------------------------- fill
inline uint khash(uint x) {
    x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; x ^= x >> 16;
    return x;
}
inline uint trit_at(uint row, uint k, uint K) { return khash(row * K + k + 12345u) % 3u; }
inline half scale_at(uint row, uint blk) {
    return half(0.01f + 0.01f * float(khash(row * 977u + blk * 7919u + 1u) & 1023u) / 1023.0f);
}

// One thread per Q2_0 block (64 weights) of every copy.
kernel void fill_q2(constant KArgs & a [[buffer(0)]],
                    device uchar * dst [[buffer(1)]],
                    uint g [[thread_position_in_grid]]) {
    if (g >= a.total) return;
    const uint per_row = a.K / 64u;
    const uint b = g % (a.rows * per_row);
    const uint row = b / per_row;
    const uint j = b % per_row;
    device uchar * blk = dst + (ulong)g * 18ul;
    *((device half *) blk) = scale_at(row, j / 2u);
    for (uint i = 0; i < 16u; i++) {
        uint q = 0;
        for (uint e = 0; e < 4u; e++) {
            q |= trit_at(row, j * 64u + i * 4u + e, a.K) << (e * 2u);
        }
        blk[2u + i] = uchar(q);
    }
}

inline uint enc5(uint row, uint base, uint stride, uint K) {
    uint s = 0;
    for (uint t = 0; t < 5u; t++) s = s * 3u + trit_at(row, base + t * stride, K);
    return (s * 256u + 242u) / 243u;
}
inline uint enc4(uint row, uint base, uint stride, uint K) {
    uint s = 0;
    for (uint t = 0; t < 4u; t++) s = s * 3u + trit_at(row, base + t * stride, K);
    return (s * 256u + 80u) / 81u;
}

// One thread per 128-weight block of every copy; writes planes and AoS.
kernel void fill_t(constant KArgs & a [[buffer(0)]],
                   device uint4 * pa [[buffer(1)]],
                   device uint2 * pb [[buffer(2)]],
                   device uint  * pc [[buffer(3)]],
                   device uint  * aos [[buffer(4)]],
                   uint g [[thread_position_in_grid]]) {
    if (g >= a.total) return;
    const uint b = g % (a.rows * a.nb);
    const uint row = b / a.nb;
    const uint ib = b % a.nb;
    const uint k0 = ib * 128u;
    uint w[7];
    for (uint q = 0; q < 4u; q++) {
        uint v = 0;
        for (uint i = 0; i < 4u; i++) v |= enc5(row, k0 + q * 4u + i, 16u, a.K) << (i * 8u);
        w[q] = v;
    }
    for (uint q = 0; q < 2u; q++) {
        uint v = 0;
        for (uint i = 0; i < 4u; i++) v |= enc5(row, k0 + 80u + q * 4u + i, 8u, a.K) << (i * 8u);
        w[4u + q] = v;
    }
    const uint qh = enc4(row, k0 + 120u, 2u, a.K) | (enc4(row, k0 + 121u, 2u, a.K) << 8u);
    w[6] = qh | (uint(as_type<ushort>(scale_at(row, ib))) << 16u);
    pa[g] = uint4(w[0], w[1], w[2], w[3]);
    pb[g] = uint2(w[4], w[5]);
    pc[g] = w[6];
    for (uint i = 0; i < 7u; i++) aos[(ulong)g * 7ul + i] = w[i];
}

// ---------------------------------------------------------------- Q2_0 (llama.cpp)
#define QK2_0 64
typedef struct {
    half d;
    uchar qs[QK2_0 / 4];
} block_q2_0;

#define NR0_Q2 8
#define NSG_Q2 2

inline float q2_dot(device const block_q2_0 * qb, float sumy, thread const float * yl, int il) {
    device const uchar * qs = qb->qs + (il / 4);
    const uchar b0 = qs[0];
    const uchar b1 = qs[1];
    const uchar b2 = qs[2];
    const uchar b3 = qs[3];
    float lo = 0.0f;
    lo += select(0.0f, yl[ 0], bool(b0 & 0x01));
    lo += select(0.0f, yl[ 1], bool(b0 & 0x04));
    lo += select(0.0f, yl[ 2], bool(b0 & 0x10));
    lo += select(0.0f, yl[ 3], bool(b0 & 0x40));
    lo += select(0.0f, yl[ 4], bool(b1 & 0x01));
    lo += select(0.0f, yl[ 5], bool(b1 & 0x04));
    lo += select(0.0f, yl[ 6], bool(b1 & 0x10));
    lo += select(0.0f, yl[ 7], bool(b1 & 0x40));
    lo += select(0.0f, yl[ 8], bool(b2 & 0x01));
    lo += select(0.0f, yl[ 9], bool(b2 & 0x04));
    lo += select(0.0f, yl[10], bool(b2 & 0x10));
    lo += select(0.0f, yl[11], bool(b2 & 0x40));
    lo += select(0.0f, yl[12], bool(b3 & 0x01));
    lo += select(0.0f, yl[13], bool(b3 & 0x04));
    lo += select(0.0f, yl[14], bool(b3 & 0x10));
    lo += select(0.0f, yl[15], bool(b3 & 0x40));
    float hi = 0.0f;
    hi += select(0.0f, yl[ 0], bool(b0 & 0x02));
    hi += select(0.0f, yl[ 1], bool(b0 & 0x08));
    hi += select(0.0f, yl[ 2], bool(b0 & 0x20));
    hi += select(0.0f, yl[ 3], bool(b0 & 0x80));
    hi += select(0.0f, yl[ 4], bool(b1 & 0x02));
    hi += select(0.0f, yl[ 5], bool(b1 & 0x08));
    hi += select(0.0f, yl[ 6], bool(b1 & 0x20));
    hi += select(0.0f, yl[ 7], bool(b1 & 0x80));
    hi += select(0.0f, yl[ 8], bool(b2 & 0x02));
    hi += select(0.0f, yl[ 9], bool(b2 & 0x08));
    hi += select(0.0f, yl[10], bool(b2 & 0x20));
    hi += select(0.0f, yl[11], bool(b2 & 0x80));
    hi += select(0.0f, yl[12], bool(b3 & 0x02));
    hi += select(0.0f, yl[13], bool(b3 & 0x08));
    hi += select(0.0f, yl[14], bool(b3 & 0x20));
    hi += select(0.0f, yl[15], bool(b3 & 0x80));
    return qb->d * (lo + 2.0f * hi - sumy);
}

template<int NC>
kernel void kq2(constant KArgs & a [[buffer(0)]],
                device const char * src0 [[buffer(1)]],
                device const float * x [[buffer(4)]],
                device float * dst [[buffer(5)]],
                uint tg [[threadgroup_position_in_grid]],
                ushort tiisg [[thread_index_in_simdgroup]],
                ushort sgitg [[simdgroup_index_in_threadgroup]]) {
    const int nb = a.K / QK2_0;
    const int first_row = (tg * NSG_Q2 + sgitg) * NR0_Q2;
    const ulong row_bytes = (ulong)nb * sizeof(block_q2_0);

    device const block_q2_0 * ax[NR0_Q2];
    for (int row = 0; row < NR0_Q2; ++row) {
        ax[row] = (device const block_q2_0 *) (src0 + (ulong)(first_row + row) * row_bytes);
    }

    float yl[NC][16];
    float sumf[NR0_Q2][NC];
    for (int r = 0; r < NR0_Q2; r++) FOR_UNROLL (int c = 0; c < NC; c++) sumf[r][c] = 0.0f;

    const short ix = tiisg / 4;
    const short il = (tiisg % 4) * 16;

    for (int ib = ix; ib < nb; ib += 32 / 4) {
        float sumy[NC];
        FOR_UNROLL (int c = 0; c < NC; c++) {
            device const float * yb = x + (ulong)c * a.K + ib * QK2_0 + il;
            sumy[c] = 0.0f;
            FOR_UNROLL (short i = 0; i < 16; i++) {
                yl[c][i] = yb[i];
                sumy[c] += yb[i];
            }
        }
        FOR_UNROLL (short row = 0; row < NR0_Q2; row++) {
            FOR_UNROLL (int c = 0; c < NC; c++) {
                sumf[row][c] += q2_dot(ax[row] + ib, sumy[c], yl[c], il);
            }
        }
    }

    for (int row = 0; row < NR0_Q2; ++row) {
        FOR_UNROLL (int c = 0; c < NC; c++) {
            const float tot = simd_sum(sumf[row][c]);
            if (tiisg == 0 && (uint)(first_row + row) < a.rows) {
                dst[(ulong)c * a.rows + first_row + row] = tot;
            }
        }
    }
}

typedef decltype(kq2<1>) kq2_t;
template [[host_name("kq2_c1")]] kernel kq2_t kq2<1>;
template [[host_name("kq2_c2")]] kernel kq2_t kq2<2>;
template [[host_name("kq2_c3")]] kernel kq2_t kq2<3>;
template [[host_name("kq2_c5")]] kernel kq2_t kq2<5>;

// ---------------------------------------------------------------- ternary
// One lane per 128-weight block, R rows per simdgroup, 4 simdgroups.
#define NSG_T 4

// MODE 0: planes, arithmetic decode. 1: planes, byte table. 2: AoS, arithmetic. 3: planes, raw read.
template<int MODE>
inline uint load_words(device const uint * wa, device const uint * wb, device const uint * wc, ulong i, thread uint * w) {
    if (MODE == 2) {
        device const uint * p = wa + i * 7ul;
        for (int k = 0; k < 7; k++) w[k] = p[k];
    } else {
        const uint4 va = ((device const uint4 *) wa)[i];
        const uint2 vb = ((device const uint2 *) wb)[i];
        w[0] = va.x; w[1] = va.y; w[2] = va.z; w[3] = va.w;
        w[4] = vb.x; w[5] = vb.y;
        w[6] = wc[i];
    }
    return 0;
}

template<int MODE, int R, int NC>
kernel void kt(constant KArgs & a [[buffer(0)]],
               device const uint * wa [[buffer(1)]],
               device const uint * wb [[buffer(2)]],
               device const uint * wc [[buffer(3)]],
               device const float * x [[buffer(4)]],
               device float * dst [[buffer(5)]],
               threadgroup uint * lut [[threadgroup(0)]],
               uint tg [[threadgroup_position_in_grid]],
               ushort lane [[thread_index_in_simdgroup]],
               ushort sg [[simdgroup_index_in_threadgroup]],
               ushort tid [[thread_index_in_threadgroup]]) {
    if (MODE == 1) {
        // byte -> its 5 trits, 2 bits each (trit s at bits 2s); the first 4
        // are also the decode of a 4-trit byte.
        for (uint b = tid; b < 256u; b += 32u * NSG_T) {
            uint v = b, packed = 0;
            for (uint s = 0; s < 5u; s++) { v *= 3u; packed |= (v >> 8) << (2u * s); v &= 255u; }
            lut[b] = packed;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }

    const uint row0 = (tg * NSG_T + sg) * R;
    float sumf[R][NC];
    FOR_UNROLL (int r = 0; r < R; r++) FOR_UNROLL (int c = 0; c < NC; c++) sumf[r][c] = 0.0f;

    for (uint ib = lane; ib < a.nb; ib += 32u) {
        uint w[R][7];
        FOR_UNROLL (int r = 0; r < R; r++) load_words<MODE>(wa, wb, wc, (ulong)(row0 + r) * a.nb + ib, w[r]);

        if (MODE == 3) {
            FOR_UNROLL (int r = 0; r < R; r++) {
                const uint v = w[r][0] ^ w[r][1] ^ w[r][2] ^ w[r][3] ^ w[r][4] ^ w[r][5] ^ w[r][6];
                sumf[r][0] += float(v & 0xffu);
            }
            continue;
        }

        device const float * xb = x + (ulong)ib * 128ul;
        float acc[R][NC];
        float sx[NC];
        FOR_UNROLL (int c = 0; c < NC; c++) {
            sx[c] = 0.0f;
            FOR_UNROLL (int r = 0; r < R; r++) acc[r][c] = 0.0f;
        }

        // Words 0..5: 4 bytes of 5 trits each. Word q < 4 covers elements
        // s*16 + 4q + (0..3); words 4, 5 cover 80 + s*8 + 4(q-4) + (0..3).
        FOR_UNROLL (int q = 0; q < 6; q++) {
            uint e[R], o[R], l[R][4];
            FOR_UNROLL (int r = 0; r < R; r++) {
                if (MODE == 1) {
                    l[r][0] = lut[w[r][q] & 0xffu];
                    l[r][1] = lut[(w[r][q] >> 8) & 0xffu];
                    l[r][2] = lut[(w[r][q] >> 16) & 0xffu];
                    l[r][3] = lut[w[r][q] >> 24];
                } else {
                    e[r] = w[r][q] & 0x00ff00ffu;
                    o[r] = (w[r][q] >> 8) & 0x00ff00ffu;
                }
            }
            FOR_UNROLL (int s = 0; s < 5; s++) {
                const uint k = q < 4 ? (uint)(s * 16 + q * 4) : (uint)(80 + s * 8 + (q - 4) * 4);
                float4 xv[NC];
                FOR_UNROLL (int c = 0; c < NC; c++) {
                    xv[c] = *((device const float4 *) (xb + (ulong)c * a.K + k));
                    sx[c] += xv[c].x + xv[c].y + xv[c].z + xv[c].w;
                }
                FOR_UNROLL (int r = 0; r < R; r++) {
                    float4 t;
                    if (MODE == 1) {
                        const uint sh = 2u * (uint)s;
                        t = float4(float((l[r][0] >> sh) & 3u), float((l[r][1] >> sh) & 3u),
                                   float((l[r][2] >> sh) & 3u), float((l[r][3] >> sh) & 3u));
                    } else {
                        e[r] *= 3u; o[r] *= 3u;
                        const uint te = (e[r] >> 8) & 0x00030003u;
                        const uint to = (o[r] >> 8) & 0x00030003u;
                        e[r] &= 0x00ff00ffu; o[r] &= 0x00ff00ffu;
                        t = float4(float(te & 3u), float(to & 3u), float(te >> 16), float(to >> 16));
                    }
                    FOR_UNROLL (int c = 0; c < NC; c++) acc[r][c] += dot(t, xv[c]);
                }
            }
        }
        // Word 6: bytes 24, 25 hold 4 trits each, elements 120 + 2s + (0, 1); then the scale.
        {
            uint e[R], o[R];
            FOR_UNROLL (int r = 0; r < R; r++) { e[r] = w[r][6] & 0xffu; o[r] = (w[r][6] >> 8) & 0xffu; }
            FOR_UNROLL (int s = 0; s < 4; s++) {
                float2 xv[NC];
                FOR_UNROLL (int c = 0; c < NC; c++) {
                    xv[c] = *((device const float2 *) (xb + (ulong)c * a.K + 120u + 2u * (uint)s));
                    sx[c] += xv[c].x + xv[c].y;
                }
                FOR_UNROLL (int r = 0; r < R; r++) {
                    float2 t;
                    if (MODE == 1) {
                        const uint sh = 2u * (uint)s;
                        t = float2(float((lut[e[r]] >> sh) & 3u), float((lut[o[r]] >> sh) & 3u));
                    } else {
                        const uint ve = e[r] * 3u, vo = o[r] * 3u;
                        t = float2(float(ve >> 8), float(vo >> 8));
                        e[r] = ve & 0xffu; o[r] = vo & 0xffu;
                    }
                    FOR_UNROLL (int c = 0; c < NC; c++) acc[r][c] += dot(t, xv[c]);
                }
            }
        }
        FOR_UNROLL (int r = 0; r < R; r++) {
            const float d = float(as_type<half>(ushort(w[r][6] >> 16)));
            FOR_UNROLL (int c = 0; c < NC; c++) sumf[r][c] += d * (acc[r][c] - sx[c]);
        }
    }

    FOR_UNROLL (int r = 0; r < R; r++) {
        FOR_UNROLL (int c = 0; c < NC; c++) {
            const float tot = simd_sum(sumf[r][c]);
            if (lane == 0 && row0 + r < a.rows) dst[(ulong)c * a.rows + row0 + r] = tot;
        }
    }
}

typedef decltype(kt<0, 4, 1>) kt_t;
template [[host_name("kt_planes_c1")]] kernel kt_t kt<0, 4, 1>;
template [[host_name("kt_planes_c2")]] kernel kt_t kt<0, 4, 2>;
template [[host_name("kt_planes_c3")]] kernel kt_t kt<0, 4, 3>;
template [[host_name("kt_planes_c5")]] kernel kt_t kt<0, 4, 5>;
template [[host_name("kt_table_c1")]] kernel kt_t kt<1, 4, 1>;
template [[host_name("kt_table_c2")]] kernel kt_t kt<1, 4, 2>;
template [[host_name("kt_table_c3")]] kernel kt_t kt<1, 4, 3>;
template [[host_name("kt_table_c5")]] kernel kt_t kt<1, 4, 5>;
template [[host_name("kt_aos_c1")]] kernel kt_t kt<2, 4, 1>;
template [[host_name("kt_aos_c2")]] kernel kt_t kt<2, 4, 2>;
template [[host_name("kt_aos_c3")]] kernel kt_t kt<2, 4, 3>;
template [[host_name("kt_aos_c5")]] kernel kt_t kt<2, 4, 5>;
template [[host_name("kt_raw_c1")]] kernel kt_t kt<3, 4, 1>;
// ---------------------------------------------------------------- PrismML's PTQ1_0 kernels
// From PrismML-Eng/llama.cpp (MIT, ggml-metal/kernels/mul_mv.metal at cefef7c):
// kernel_mul_mv_ptq1_0_f32_sn (their 1-column default on Apple GPUs) and
// kernel_mul_mv_ptq1_0_multicol, with ggml's kargs swapped for KArgs, the
// trit table built in place (same values as their ptq1_0_lut), and rows past
// the end clamped. Their block is the AoS layout above, byte for byte.

template<int nr0>
kernel void kp_sn(constant KArgs & a [[buffer(0)]],
                  device const char * src0 [[buffer(1)]],
                  device const float * x [[buffer(4)]],
                  device float * dst [[buffer(5)]],
                  threadgroup char * shmem [[threadgroup(0)]],
                  uint tg [[threadgroup_position_in_grid]],
                  ushort tiitg [[thread_index_in_threadgroup]],
                  ushort tiisg [[thread_index_in_simdgroup]],
                  ushort sgitg [[simdgroup_index_in_threadgroup]],
                  ushort nsg [[simdgroups_per_threadgroup]]) {
    threadgroup ushort * lut  = (threadgroup ushort *) shmem;
    threadgroup float  * sums = (threadgroup float  *) (shmem + 256*sizeof(ushort));

    for (short i = tiitg; i < 256; i += 32*nsg) {
        uint v = (uint) i, packed = 0;
        for (uint s = 0; s < 5u; s++) { v *= 3u; packed |= (v >> 8) << (2u * s); v &= 255u; }
        lut[i] = (ushort) packed;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    const int nb        = a.nb;
    const int first_row = tg*nr0;
    const uint rowb = a.nb * 28u;
    device const char * base = src0 + (ulong) first_row*rowb;
    const int nrow_valid = (int) a.rows - first_row;

    device const float * y = x;

    const short ix = tiisg/8;
    const short it = tiisg%8;

    const short  nq = it >> 1;
    const ushort mq = (ushort) (3u << (2*nq));
    const float  sq = (float) (1u << (24 - 2*nq));

    float c[16];
    float sumf[nr0] = { 0.f };

    for (int ib = ix + 4*sgitg; ib < nb; ib += 4*nsg) {
        device const float * yb = y + ib*128;
        float sumy = 0.f;

        FOR_UNROLL (short n = 0; n < 5; n++) {
            const float s  = (float) (1u << (24 - 2*n));
            const float v0 = yb[n*16 + 2*it + 0];
            const float v1 = yb[n*16 + 2*it + 1];
            const float v2 = yb[80 + n*8 + it];
            sumy += (v0 + v1) + v2;
            c[2*n + 0] = v0*s;
            c[2*n + 1] = v1*s;
            c[10 + n]  = v2*s;
        }
        {
            const float v = yb[120 + it];
            sumy += v;
            c[15] = v*sq;
        }

        const uint ob = (uint) ib*28u;
        FOR_UNROLL (short row = 0; row < nr0; row++) {
            device const char * pb = base + ((uint) min((int) row, nrow_valid - 1)*rowb + ob);

            const ushort b01 = *((device const ushort *) (pb + 2*it));
            const ushort b2p = *((device const ushort *) (pb + 16 + 2*(it >> 1)));
            const uint   qx  = *((device const uint   *) (pb + 24));
            const uint   w01 = (uint) lut[b01 & 0xFF] | ((uint) lut[b01 >> 8] << 16);
            const ushort w2  = lut[(b2p >> (8*(it & 1))) & 0xFF];
            const ushort wq  = lut[(qx >> (8*(it & 1))) & 0xFF] & mq;

            float acc = 0.f;
            FOR_UNROLL (short n = 0; n < 5; n++) {
                const half2 h01 = as_type<half2>(w01 & (0x00030003u << (2*n)));
                const half  h2  = as_type<half>((ushort) (w2 & (3u << (2*n))));
                acc = fma((float) h01[0], c[2*n + 0], acc);
                acc = fma((float) h01[1], c[2*n + 1], acc);
                acc = fma((float) h2,     c[10 + n],  acc);
            }
            acc = fma((float) as_type<half>(wq), c[15], acc);

            sumf[row] += (float) as_type<half>((ushort) (qx >> 16)) * (acc - sumy);
        }
    }

    FOR_UNROLL (short row = 0; row < nr0; row++) {
        const float t = simd_sum(sumf[row]);
        if (tiisg == 0) {
            sums[sgitg*nr0 + row] = t;
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    if (sgitg == 0 && tiisg < nr0 && (uint) (first_row + tiisg) < a.rows) {
        float t = 0.f;
        for (short s = 0; s < nsg; s++) {
            t += sums[s*nr0 + tiisg];
        }
        dst[first_row + tiisg] = t;
    }
}

typedef struct {
    uchar qs[24];
    uchar qh[2];
    half d;
} block_ptq1_0;

template<int nr1>
inline void ptq1_0_dot_multicol(device const block_ptq1_0 * qb,
        thread const float (&yl)[nr1][17], thread const float (&sumy)[nr1], short it,
        thread float (&sumf)[nr1]) {
    float acc[nr1] = {};
    FOR_UNROLL (short byte = 0; byte < 3; ++byte) {
        const float u = (float) qb->qs[byte < 2 ? 2*it + byte : 16 + it] * (1.0f/256.0f);
        const float g[5] = {floor(3.0f*u), floor(9.0f*u), floor(27.0f*u), floor(81.0f*u), floor(243.0f*u)};
        FOR_UNROLL (short col = 0; col < nr1; ++col) {
            FOR_UNROLL (short n = 0; n < 5; ++n) {
                acc[col] += g[n] * yl[col][5*byte + n];
            }
        }
    }
    const float u = (float) qb->qh[it & 1] * (1.0f/256.0f);
    const float p0 = yl[0][16];
    const float trit = floor(3.0f*p0*u) - 3.0f*floor(p0*u);
    const float d = (float) qb->d;
    FOR_UNROLL (short col = 0; col < nr1; ++col) {
        acc[col] += trit * yl[col][15];
        sumf[col] += (acc[col] - sumy[col]) * d;
    }
}

#define NSG_PMC 2

template<int nr0, int nr1>
kernel void kp_mc(constant KArgs & a [[buffer(0)]],
                  device const char * src0 [[buffer(1)]],
                  device const float * x [[buffer(4)]],
                  device float * dst [[buffer(5)]],
                  uint tg [[threadgroup_position_in_grid]],
                  ushort tiisg [[thread_index_in_simdgroup]],
                  ushort sgitg [[simdgroup_index_in_threadgroup]]) {
    const int nb = a.nb;
    const int first_row = (tg * NSG_PMC + sgitg) * nr0;
    const ulong rowb = (ulong) a.nb * 28ul;

    device const block_ptq1_0 * ax[nr0];
    for (int row = 0; row < nr0; ++row) {
        ax[row] = (device const block_ptq1_0 *) (src0 + (ulong) min(first_row + row, (int) a.rows - 1)*rowb);
    }

    float yl[nr1][17];
    float sumf[nr0][nr1] = {};

    const short ix = (tiisg/8);
    const short it = (tiisg%8);

    device const float * yb = x + ix*128;

    {
        const float pow3f[4] = {1.0f, 3.0f, 9.0f, 27.0f};
        FOR_UNROLL (short col = 0; col < nr1; ++col) {
            yl[col][16] = pow3f[it >> 1];
        }
    }

    for (int ib = ix; ib < nb; ib += 32/8) {
        float sumy[nr1] = {};
        FOR_UNROLL (short col = 0; col < nr1; ++col) {
            device const float * yc = yb + (ulong) col * a.K;

            FOR_UNROLL (short k = 0; k < 2; ++k) {
                const short m = 2*it + k;
                float y[5];
                FOR_UNROLL (short n = 0; n < 5; ++n) {
                    y[n]  = yc[n*16 + m];
                    sumy[col] += y[n];
                }
                FOR_UNROLL (short n = 0; n < 4; ++n) {
                    yl[col][5*k + n] = y[n] - 3.0f*y[n+1];
                }
                yl[col][5*k + 4] = y[4];
            }
            {
                float y[5];
                FOR_UNROLL (short n = 0; n < 5; ++n) {
                    y[n]  = yc[80 + n*8 + it];
                    sumy[col] += y[n];
                }
                FOR_UNROLL (short n = 0; n < 4; ++n) {
                    yl[col][10 + n] = y[n] - 3.0f*y[n+1];
                }
                yl[col][14] = y[4];
            }
            {
                const float v = yc[120 + it];
                yl[col][15] = v;
                sumy[col] += v;
            }
        }

        FOR_UNROLL (short row = 0; row < nr0; row++) {
            ptq1_0_dot_multicol<nr1>(ax[row] + ib, yl, sumy, it, sumf[row]);
        }

        yb += 128 * (32/8);
    }

    for (int row = 0; row < nr0; ++row) {
        FOR_UNROLL (short col = 0; col < nr1; ++col) {
            const float tot = simd_sum(sumf[row][col]);
            if (tiisg == 0 && (uint) (first_row + row) < a.rows) {
                dst[(ulong) col*a.rows + first_row + row] = tot;
            }
        }
    }
}

typedef decltype(kp_sn<8>) kp_sn_t;
template [[host_name("kp_c1")]] kernel kp_sn_t kp_sn<8>;
typedef decltype(kp_mc<4, 2>) kp_mc_t;
template [[host_name("kp_c2")]] kernel kp_mc_t kp_mc<4, 2>;
template [[host_name("kp_c3")]] kernel kp_mc_t kp_mc<4, 3>;
template [[host_name("kp_c5")]] kernel kp_mc_t kp_mc<4, 5>;
"""#
}
