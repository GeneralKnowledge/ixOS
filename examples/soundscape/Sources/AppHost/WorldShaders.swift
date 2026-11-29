#if os(iOS)
/// The Experience's GPU worlds as Metal source (docs/visual-engine.md),
/// compiled on the phone when a world opens, because a Linux build can't
/// compile `.metal` files ahead of time. One library, one fragment function
/// a world: Bloom, Flow and Tunnel. Each reads the same inputs, the scene
/// frame from Rust's `SceneDirector` plus the pulse, the touch and the
/// palette, and only decides how things look.
///
/// Keep the helpers to what Metal and GLSL share (no arrays, no `fmod`),
/// so the source can be turned into GLSL for previews on Linux.
enum WorldShader {
    static let source = """
    #include <metal_stdlib>
    using namespace metal;

    struct VOut {
        float4 position [[position]];
        float2 uv;
    };

    // One triangle that covers the screen.
    vertex VOut world_vertex(uint id [[vertex_id]]) {
        float2 p = float2(float((id << 1) & 2), float(id & 2));
        VOut out;
        out.position = float4(p * 2.0 - 1.0, 0.0, 1.0);
        out.uv = float2(p.x, 1.0 - p.y);
        return out;
    }

    // a: time, aspect, bass, mid. b: treble, energy, pulse, calm.
    // c: touch x, touch y, touch strength, travel. d: glow, hue.
    // lo, hi: the eight bands. age, power: four shockwaves.
    // pa, pb, pc, pd: the palette (offset, amount, frequency, phase).
    struct Inputs {
        float4 a;
        float4 b;
        float4 c;
        float4 d;
        float4 lo;
        float4 hi;
        float4 age;
        float4 power;
        float4 pa;
        float4 pb;
        float4 pc;
        float4 pd;
    };

    static float hash(float2 p) {
        p = fract(p * float2(123.34, 456.21));
        p += dot(p, p + 45.32);
        return fract(p.x * p.y);
    }

    static float noise(float2 p) {
        float2 i = floor(p);
        float2 f = fract(p);
        float2 u = f * f * (3.0 - 2.0 * f);
        return mix(mix(hash(i), hash(i + float2(1.0, 0.0)), u.x),
                   mix(hash(i + float2(0.0, 1.0)), hash(i + float2(1.0, 1.0)), u.x), u.y);
    }

    static float layered(float2 p, int octaves) {
        float value = 0.0;
        float amplitude = 0.5;
        float2x2 turn = float2x2(float2(1.6, 1.2), float2(-1.2, 1.6));
        for (int i = 0; i < octaves; i++) {
            value += amplitude * noise(p);
            p = turn * p;
            amplitude *= 0.5;
        }
        return value;
    }

    // A colour from the palette (a cosine palette), moved on by the hue.
    static float3 tint(float t, float4 pa, float4 pb, float4 pc, float4 pd, float hue) {
        return saturate(pa.xyz + pb.xyz * cos(6.28318 * (pc.xyz * t + pd.xyz + hue)));
    }

    // 1 at 0, falling away on both sides (a Gaussian; pow can't take a
    // negative base).
    static float bell(float x) {
        return exp(-x * x);
    }

    // The band level x of the way from the lowest band (0) to the highest (1).
    static float band(float x, float4 lo, float4 hi) {
        float at = clamp(x, 0.0, 1.0) * 7.0;
        float4 w0 = max(1.0 - abs(at - float4(0.0, 1.0, 2.0, 3.0)), 0.0);
        float4 w1 = max(1.0 - abs(at - float4(4.0, 5.0, 6.0, 7.0)), 0.0);
        return dot(lo, w0) + dot(hi, w1);
    }

    // Rings moving out from the centre at `speed`, one for each shockwave,
    // fading as they go.
    static float shockwaves(float r, float speed, float width, float4 age, float4 power) {
        float sum = 0.0;
        for (int i = 0; i < 4; i++) {
            float d = (r - age[i] * speed) / width;
            sum += power[i] * exp(-d * d) * exp(-age[i] * 1.2);
        }
        return sum;
    }

    // Points of light scattered one to a cell; `amount` of them lit.
    static float sparks(float2 p, float time, float amount) {
        float2 cell = floor(p);
        float2 f = fract(p) - 0.5;
        float h = hash(cell);
        float2 jitter = float2(hash(cell + 3.1), hash(cell + 7.7)) - 0.5;
        float2 d = f - jitter * 0.7;
        float lit = step(h, amount);
        float twinkle = 0.5 + 0.5 * sin(time * 3.0 + h * 40.0);
        return lit * twinkle * exp(-dot(d, d) * 180.0);
    }

    // A finger swirls the picture around it.
    static float2 swirled(float2 p, float2 centre, float strength) {
        float2 d = p - centre;
        float angle = strength * exp(-dot(d, d) * 1.5) * 2.5;
        float s = sin(angle);
        float c = cos(angle);
        return centre + float2(c * d.x - s * d.y, s * d.x + c * d.y);
    }

    // Dark at the corners, and a gentle swell with the pulse.
    static float3 finish(float3 colour, float2 uv, float aspect, float pulse, float calm) {
        colour *= 1.0 + (pulse - 0.5) * mix(0.12, 0.03, calm);
        float edge = length((uv - 0.5) * float2(aspect, 1.0));
        colour *= 1.0 - smoothstep(0.3, 1.2, edge);
        return colour;
    }

    // Flow: colour fields warped through layered noise (domain warping),
    // over a deeper, slower layer. Bass warps further, mid adds detail,
    // treble lights the ridges and the sparks, energy brightens and moves
    // the field along, and each shockwave pushes it outward.
    fragment float4 flow_fragment(VOut in [[stage_in]], constant Inputs &k [[buffer(0)]]) {
        float time = k.a.x;
        float aspect = k.a.y;
        float bass = k.a.z;
        float mid = k.a.w;
        float treble = k.b.x;
        float energy = k.b.y;
        float calm = k.b.w;
        float travel = k.c.w;
        float glow = k.d.x;
        float hue = k.d.y;

        float2 scale = float2(aspect, 1.0) * 3.0;
        float2 p = (in.uv - 0.5) * scale;
        p = swirled(p, (k.c.xy - 0.5) * scale, k.c.z);

        float r = length(p);
        float wave = shockwaves(r, 1.6, 0.35, k.age, k.power);
        p += p / max(r, 0.001) * wave * 0.35;

        int octaves = 4 + int(clamp(mid, 0.0, 1.0) * 2.0);
        float2 along = float2(travel * 0.35, travel * 0.12);
        float slow = time * 0.05;
        float2 q = float2(layered(p + along + slow, octaves),
                          layered(p + along + float2(5.2, 1.3) - slow, octaves));
        float warp = 1.5 + bass * 2.5;
        float2 w = float2(layered(p + warp * q + float2(1.7, 9.2) + 0.015 * time, octaves),
                          layered(p + warp * q + float2(8.3, 2.8) - 0.0126 * time, octaves));
        float f = layered(p + warp * w, octaves);

        // The deeper layer drifts at a third of the speed, for depth.
        float g = layered(p * 0.5 + float2(-travel * 0.12, 3.1) + q * 0.8, 4);
        float3 deep = tint(g * 0.8 + 0.5, k.pa, k.pb, k.pc, k.pd, hue) * g * g;

        float3 colour = tint(f + length(q) * 0.5, k.pa, k.pb, k.pc, k.pd, hue);
        colour *= 0.3 + 0.9 * f * f + 0.25 * energy;
        colour += deep * 0.45 * (1.0 - f);
        float ridge = pow(saturate(1.0 - abs(f - 0.5) * 6.0), 6.0);
        colour += ridge * (treble * mix(0.6, 0.15, calm) + glow * 0.7);
        float lit = sparks(p * 2.5 + float2(0.0, -travel * 0.8), time, treble * 0.5);
        colour += tint(0.2, k.pa, k.pb, k.pc, k.pd, hue) * lit * mix(1.2, 0.4, calm);
        colour += tint(r * 0.1 + 0.6, k.pa, k.pb, k.pc, k.pd, hue) * wave * 0.4;

        return float4(finish(colour, in.uv, aspect, k.b.z, calm), 1.0);
    }

    // Bloom: a twelve-fold kaleidoscope of petals that you travel into
    // (louder is faster), with the Flower of Life turning over it and a
    // dim colour field behind. Each ring of petals follows its own band,
    // bass at the centre and highs at the edge; petal tips sparkle with
    // the highs, and shockwaves ripple outward.
    fragment float4 bloom_fragment(VOut in [[stage_in]], constant Inputs &k [[buffer(0)]]) {
        float time = k.a.x;
        float aspect = k.a.y;
        float bass = k.a.z;
        float mid = k.a.w;
        float treble = k.b.x;
        float energy = k.b.y;
        float pulse = k.b.z;
        float calm = k.b.w;
        float travel = k.c.w;
        float glow = k.d.x;
        float hue = k.d.y;

        float2 scale = float2(aspect, 1.0) * 2.0;
        float2 p = (in.uv - 0.5) * scale;
        p = swirled(p, (k.c.xy - 0.5) * scale, k.c.z);
        p /= 1.0 + (pulse - 0.5) * mix(0.06, 0.015, calm);
        float r = length(p) + 0.0001;
        float angle = atan2(p.y, p.x) + travel * 0.04;

        // Fold the angle into twelve mirrored segments: 0 at a segment's
        // middle, 1 at its edges.
        float seg = 6.28318 / 12.0;
        float fold = angle - seg * floor(angle / seg);
        float s = abs(fold - seg * 0.5) / (seg * 0.5);

        // Rings of petals in log-polar space: travelling moves them out.
        float u = log(r) * 2.2 - travel * 0.6;
        float ring = floor(u);
        float f = fract(u);
        float odd = ring - 2.0 * floor(ring * 0.5);
        float side = mix(s, 1.0 - s, odd);
        float level = band(r * 0.9, k.lo, k.hi);
        float petal = length(float2((f - 0.5) / 0.48, side / 0.95));
        float fill = 1.0 - smoothstep(0.55, 1.0, petal);
        float outline = bell((petal - 1.0) * 12.0);
        float vein = bell(side * 18.0) * fill;
        float t = ring * 0.11 + side * 0.15 + r * 0.2;
        float3 colour = tint(t, k.pa, k.pb, k.pc, k.pd, hue) * fill * (0.12 + 0.7 * level);
        colour += tint(t + 0.3, k.pa, k.pb, k.pc, k.pd, hue) * outline * (0.2 + 0.8 * level + glow * 0.6);
        colour += tint(t + 0.15, k.pa, k.pb, k.pc, k.pd, hue) * vein * 0.25 * level;

        // Seeds at the petal tips, lit by the highs.
        float2 tip = float2((f - 0.97) * 6.0, side * 2.2);
        float seed = exp(-dot(tip, tip) * 8.0);
        float twinkle = 0.6 + 0.4 * sin(time * 2.0 + ring * 1.7);
        colour += tint(0.9, k.pa, k.pb, k.pc, k.pd, hue) * seed * treble * twinkle * mix(1.2, 0.5, calm);

        // The Flower of Life: circles on a triangular lattice, turning
        // the other way, inside the inner part of the picture.
        float spin = -travel * 0.03 + time * 0.01;
        float cs = cos(spin);
        float sn = sin(spin);
        float2 fp = float2(cs * p.x - sn * p.y, sn * p.x + cs * p.y);
        float radius = 0.27 * (0.97 + 0.06 * pulse);
        float2 lattice = float2(fp.x - fp.y * 0.57735, fp.y * 1.1547) / radius;
        float2 base = floor(lattice);
        float nearest = 10.0;
        for (int i = -1; i <= 2; i++) {
            for (int j = -1; j <= 2; j++) {
                float2 cell = base + float2(float(i), float(j));
                float2 centre = float2(cell.x + cell.y * 0.5, cell.y * 0.866025) * radius;
                if (length(centre) < radius * 2.05) {
                    nearest = min(nearest, abs(length(fp - centre) - radius));
                }
            }
        }
        float lines = bell(nearest * 120.0);
        colour += tint(0.55, k.pa, k.pb, k.pc, k.pd, hue) * lines * (0.25 + 0.7 * mid + glow * 0.4);

        // A shimmering field behind, and light at the centre from the bass.
        float n = layered(p * 1.5 + float2(travel * 0.1, time * 0.02), 4);
        colour += tint(n + 0.4, k.pa, k.pb, k.pc, k.pd, hue) * n * n * 0.22 * (0.5 + energy);
        colour += tint(0.05, k.pa, k.pb, k.pc, k.pd, hue) * exp(-r * r * 10.0) * (0.15 + 0.8 * bass);

        float wave = shockwaves(r, 0.9, 0.05, k.age, k.power);
        colour += tint(t + 0.5, k.pa, k.pb, k.pc, k.pd, hue) * wave;

        return float4(finish(colour, in.uv, aspect, pulse, calm), 1.0);
    }

    // Tunnel: a flight down a tunnel whose walls are a folding fractal
    // (Kali's set). Louder is faster; the mids reshape the fractal, the
    // bands light ribs along the walls by direction, the highs sparkle,
    // and shockwaves fly past as rings. A finger moves the far end.
    fragment float4 tunnel_fragment(VOut in [[stage_in]], constant Inputs &k [[buffer(0)]]) {
        float time = k.a.x;
        float aspect = k.a.y;
        float bass = k.a.z;
        float mid = k.a.w;
        float treble = k.b.x;
        float energy = k.b.y;
        float calm = k.b.w;
        float travel = k.c.w;
        float glow = k.d.x;
        float hue = k.d.y;

        float2 scale = float2(aspect, 1.0) * 2.0;
        float2 p = (in.uv - 0.5) * scale;
        p -= (k.c.xy - 0.5) * scale * k.c.z * 0.5;
        float r = length(p) + 0.001;
        float angle = atan2(p.y, p.x);

        float z = 0.35 / r + travel * 0.9;
        float turn = angle + travel * 0.08 + sin(z * 0.4) * 0.35;

        // The wall's fractal (Kali's set, as in Star Nest), tiled along the
        // tunnel so it never ends: how far each fold moves the point.
        float3 q = float3(cos(turn) * 0.9, sin(turn) * 0.9, z * 0.18);
        q = abs(fract(q * 0.5) - 0.5);
        float shape = 0.53 + 0.08 * mid;
        float total = 0.0;
        float previous = 0.0;
        for (int i = 0; i < 10; i++) {
            q = abs(q) / dot(q, q) - shape;
            float m = length(q);
            total += abs(m - previous);
            previous = m;
        }
        float fractal = saturate(total * 0.05);
        fractal *= fractal;
        float3 colour = tint(fractal * 0.6 + z * 0.02, k.pa, k.pb, k.pc, k.pd, hue)
            * fractal * (0.5 + 0.9 * energy);

        // Ribs of light along the walls, each direction its own band.
        float facing = abs(fract(angle / 6.28318 * 2.0) * 2.0 - 1.0);
        float level = band(facing, k.lo, k.hi);
        float rib = bell((fract(z * 1.5) - 0.5) * 7.0);
        colour += tint(z * 0.05 + 0.5, k.pa, k.pb, k.pc, k.pd, hue) * rib * (0.08 + 0.6 * level + glow * 0.4);

        // Sparks on the walls from the highs.
        float lit = sparks(float2(turn * 3.0, z * 2.0), time, treble * 0.45);
        colour += tint(0.85, k.pa, k.pb, k.pc, k.pd, hue) * lit * mix(1.3, 0.5, calm);

        // Far away is dark, with a light at the end from the bass.
        colour *= smoothstep(0.02, 0.4, r);
        colour += tint(0.1, k.pa, k.pb, k.pc, k.pd, hue) * exp(-r * r * 40.0) * (0.2 + 0.8 * bass);

        // Shockwaves come towards you as rings.
        float rings = 0.0;
        for (int i = 0; i < 4; i++) {
            float at = 0.04 * exp(k.age[i] * 1.8);
            float d = (r - at) / (at * 0.12 + 0.01);
            rings += k.power[i] * exp(-d * d) * exp(-k.age[i] * 0.8);
        }
        colour += tint(0.3, k.pa, k.pb, k.pc, k.pd, hue) * rings * 0.8;

        return float4(finish(colour, in.uv, aspect, k.b.z, calm), 1.0);
    }
    """
}
#endif
