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
    // e: the preset's shape (symmetry, density, detail, haze). f: streaks,
    // eye (1 draws the world as the iris of an eye), face (1 draws a face
    // made of the world).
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
        float4 e;
        float4 f;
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

    // Soft round lights of different sizes, like stars out of focus.
    static float bokeh(float2 p, float time, float amount) {
        float2 cell = floor(p);
        float2 f = fract(p) - 0.5;
        float h = hash(cell + 11.3);
        float2 jitter = float2(hash(cell + 5.9), hash(cell + 2.4)) - 0.5;
        float2 d = f - jitter * 0.6;
        float size = 0.04 + 0.12 * hash(cell + 8.1);
        float lit = step(h, amount);
        float breathe = 0.7 + 0.3 * sin(time * 0.7 + h * 30.0);
        return lit * breathe * exp(-dot(d, d) / (size * size));
    }

    // Fine streaks of light flying out from the centre, each in its own
    // lane, faster as the music travels; `amount` of the lanes are lit.
    static float streaks(float2 p, float travel, float amount) {
        float r = length(p);
        float total = 0.0;
        for (int layer = 0; layer < 2; layer++) {
            float lanes = 110.0 + 80.0 * float(layer);
            float a = atan2(p.y, p.x) / 6.28318 * lanes;
            float lane = floor(a);
            float h = hash(float2(lane, 3.0 + float(layer) * 7.0));
            float across = fract(a) - 0.5;
            float thin = exp(-across * across * 90.0);
            float head = fract(h * 13.7 + travel * (0.2 + 0.3 * h)) * 1.8;
            float behind = head - r;
            float tail = step(0.0, behind) * exp(-behind * (5.0 + 6.0 * h));
            total += step(h, amount) * thin * tail * smoothstep(0.04, 0.35, r) * (0.4 + 0.6 * h);
        }
        return total;
    }

    // The point folded into `count` mirrored slices around the centre
    // (a kaleidoscope); under two folds leaves it as it is.
    static float2 mirrored(float2 p, float count) {
        if (count < 2.0) {
            return p;
        }
        float n = floor(count + 0.5);
        float seg = 6.28318 / n;
        float a = atan2(p.y, p.x);
        a = abs(a - seg * floor(a / seg) - seg * 0.5);
        return length(p) * float2(cos(a), sin(a));
    }

    // Lacy fractal texture (Kali's set in two dimensions): 0 to about 1.
    static float lace(float2 z, float shape) {
        float trap = 10.0;
        float glowing = 0.0;
        for (int i = 0; i < 9; i++) {
            z = abs(z) / max(dot(z, z), 0.0001) - shape;
            float m = length(z);
            trap = min(trap, abs(m - 0.6));
            glowing += exp(-m * 3.0);
        }
        return saturate(exp(-trap * 9.0) * 0.8 + glowing * 0.06);
    }

    // The colour opposite this one, at full strength: the orange lights
    // in a blue sky.
    static float3 opposite(float3 colour) {
        return saturate(float3(1.0) - colour / max(max(colour.r, max(colour.g, colour.b)), 0.05));
    }

    // The eye (`f.y` = 1): the world becomes the iris of an eye a little
    // wider than the screen, with lids, a white, a pupil that opens
    // with the bass, a catchlight and a blink every nine seconds. Where the
    // iris is, in eye space (x across ±aspect, y ±1): a slow wander, or
    // towards a finger.
    static float eye_width(float aspect) {
        return aspect * 1.25;
    }

    static float2 gaze(float time, float4 c, float aspect) {
        float w = eye_width(aspect);
        float2 wander = float2(sin(time * 0.21) + 0.4 * sin(time * 0.53), 0.6 * sin(time * 0.17)) * 0.5;
        float2 finger = clamp((c.xy - 0.5) * 2.0, -1.0, 1.0);
        float2 look = mix(wander, finger, saturate(c.z));
        return look * float2(w * 0.3, w * 0.12);
    }

    // The screen point a world should draw at so that it fills the iris:
    // centred on the iris and zoomed so its rim is about one unit out.
    static float2 eye_uv(float2 uv, float aspect, float time, float4 c, float eye) {
        if (eye < 0.5) {
            return uv;
        }
        float2 e = (uv - 0.5) * float2(aspect, 1.0) * 2.0;
        float2 w = (e - gaze(time, c, aspect)) * (1.1 / (eye_width(aspect) * 0.5));
        return 0.5 + w / (float2(aspect, 1.0) * 2.0);
    }

    static float3 eyed(float3 world, float2 uv, float4 a, float4 b, float4 c, float4 d, float4 f,
                       float4 pa, float4 pb, float4 pc, float4 pd) {
        if (f.y < 0.5) {
            return world;
        }
        float time = a.x;
        float aspect = a.y;
        float bass = a.z;
        float treble = b.x;
        float calm = b.w;
        float glow = d.x;
        float hue = d.y;
        float2 e = (uv - 0.5) * float2(aspect, 1.0) * 2.0;
        float w = eye_width(aspect);
        float h = w * 0.5;

        // The lids: an almond, closing for a fifth of a second every nine.
        // Dim Flashing Lights (calm) keeps the eye open.
        float open = 1.0 - 0.97 * (1.0 - calm) * bell((fract(time / 9.0) - 0.5) * 45.0);
        float across = saturate(1.0 - (e.x / w) * (e.x / w));
        float edge = min(e.y + h * open * across, h * open * across * 0.85 - e.y);
        float inside = smoothstep(-0.006, 0.006, edge);

        // The iris: the world, with fibres running out from the pupil and a
        // dark ring at the rim; the pupil opens with the bass.
        float2 q = e - gaze(time, c, aspect);
        float r = length(q);
        float rim = w * 0.5;
        float pupil = rim * (0.26 + 0.16 * bass - 0.06 * treble);
        float angle = atan2(q.y, q.x);
        float fibres = 1.0 + 0.25 * sin(angle * 70.0 + sin(angle * 13.0) * 2.0) * smoothstep(pupil, rim, r);
        float3 iris = world * fibres * (1.0 - 0.75 * smoothstep(rim * 0.82, rim, r));
        iris *= smoothstep(pupil * 0.96, pupil * 1.12, r);
        iris += tint(0.1, pa, pb, pc, pd, hue) * bell((r - pupil) / (rim * 0.04)) * (0.15 + 0.5 * glow);
        float onIris = 1.0 - smoothstep(rim - 0.004, rim + 0.004, r);

        // The white: dim, shaded towards the corners and under the lids,
        // with faint veins and the iris's shadow.
        float shade = (0.22 + 0.28 * across) * smoothstep(0.0, h * 0.6, edge);
        float3 white = mix(float3(0.82, 0.8, 0.78), tint(0.0, pa, pb, pc, pd, hue), 0.12) * shade;
        float vein = pow(saturate(1.0 - abs(noise(e * 9.0 + 3.0) - 0.5) * 7.0), 4.0) * smoothstep(rim, w * 0.9, r);
        white = mix(white, float3(0.55, 0.12, 0.12) * shade, vein * 0.35);
        white *= 0.6 + 0.4 * smoothstep(rim, rim * 1.25, r);
        float3 colour = mix(white, iris, onIris);

        // A catchlight, and the line of the lashes.
        float2 light = q + float2(0.35, 0.4) * rim;
        colour += float3(1.0) * exp(-dot(light, light) / (rim * rim * 0.012)) * mix(0.8, 0.5, calm);
        colour *= 1.0 - 0.6 * bell(edge / 0.01);

        // Outside: dark, with a glow around the eye and distant stars.
        float3 outside = tint(0.3, pa, pb, pc, pd, hue) * 0.22 * exp(-max(-edge, 0.0) * 9.0) * (0.4 + 0.6 * bass);
        outside += mix(tint(0.6, pa, pb, pc, pd, hue), float3(1.0), 0.4) * bokeh(e * 4.0, time, 0.45) * 0.5;
        return mix(outside, colour, inside);
    }

    // The face (`f.z` = 1): a face made of the world, lit at its rim, with
    // eyes that blink and look around (or towards a finger), brows that
    // lift with the highs, a nose, and a mouth that opens with the music.
    // How far inside an almond (an eye or a mouth) a point is: above 0 inside.
    static float almond(float2 d, float w, float h, float open, float lower) {
        float across = saturate(1.0 - (d.x / w) * (d.x / w));
        return min(d.y + h * open * across, h * open * across * lower - d.y) - max(abs(d.x) - w, 0.0);
    }

    // One eye of the face, over `skin`.
    static float3 face_eye(float3 skin, float3 world, float2 h, float2 centre, float rx, float open, float2 look,
                           float bass, float calm, float4 pa, float4 pb, float4 pc, float4 pd, float hue) {
        float2 d = h - centre;
        float edge = almond(d, 0.27 * rx, 0.13 * rx, open, 0.8);
        float2 q = d - look;
        float r = length(q);
        float rim = 0.115 * rx;
        float pupil = rim * (0.34 + 0.22 * bass);
        float3 white = mix(float3(0.8, 0.78, 0.76), tint(0.0, pa, pb, pc, pd, hue), 0.25) * 0.22;
        float3 iris = (world * 1.3 + tint(0.55, pa, pb, pc, pd, hue) * 0.35) * (1.0 - 0.6 * smoothstep(rim * 0.75, rim, r));
        float3 eye = mix(white, iris, 1.0 - smoothstep(rim - 0.003, rim + 0.003, r));
        eye *= smoothstep(pupil * 0.9, pupil * 1.15, r);
        float2 light = q + float2(0.35, 0.4) * rim;
        eye += float3(1.0) * exp(-dot(light, light) / (rim * rim * 0.03)) * mix(0.8, 0.5, calm);
        float3 colour = mix(skin, eye, smoothstep(-0.003, 0.003, edge));
        // Lashes, and a shadow in the socket.
        colour *= 1.0 - 0.75 * bell(edge / 0.006);
        colour *= 1.0 - 0.35 * exp(-dot(d, d) / (rx * rx * 0.05)) * (1.0 - smoothstep(-0.003, 0.003, edge));
        return colour;
    }

    static float3 faced(float3 world, float2 uv, float4 a, float4 b, float4 c, float4 d, float4 f,
                        float4 pa, float4 pb, float4 pc, float4 pd) {
        if (f.z < 0.5) {
            return world;
        }
        float time = a.x;
        float aspect = a.y;
        float bass = a.z;
        float treble = b.x;
        float energy = b.y;
        float calm = b.w;
        float glow = d.x;
        float hue = d.y;
        float2 e = (uv - 0.5) * float2(aspect, 1.0) * 2.0;

        // The head sways a little; an egg, narrower at the jaw.
        float2 h = e - float2(sin(time * 0.3) * 0.02, -0.06 + sin(time * 0.23) * 0.015);
        float rx = aspect * 0.8;
        float ry = rx * 1.42;
        float jaw = 1.0 - 0.24 * smoothstep(0.0, ry, h.y);
        float2 n = float2(h.x / (rx * jaw), h.y / ry);
        float head = length(n) - 1.0;
        float inside = 1.0 - smoothstep(-0.006, 0.006, head * rx);

        // Lit like a rounded form, brightest at the brow and cheeks.
        float bulge = sqrt(saturate(1.0 - dot(n, n)));
        float3 skin = world * (0.3 + 0.7 * bulge);

        // Faint contour lines over the face, in the opposite colour.
        float lines = pow(saturate(1.0 - abs(fract(bulge * 7.0 + h.y * 2.0) - 0.5) * 12.0), 3.0);
        skin += opposite(tint(0.3, pa, pb, pc, pd, hue)) * lines * 0.08 * (0.4 + glow);

        // Eyes: a blink every nine seconds (none with Dim Flashing Lights),
        // and a look that wanders or follows a finger.
        float open = 1.0 - 0.97 * (1.0 - calm) * bell((fract(time / 9.0) - 0.5) * 45.0);
        float2 wander = float2(sin(time * 0.21) + 0.4 * sin(time * 0.53), 0.6 * sin(time * 0.17)) * 0.5;
        float2 look = mix(wander, clamp((c.xy - 0.5) * 2.0, -1.0, 1.0), saturate(c.z)) * float2(0.1, 0.04) * rx;
        skin = face_eye(skin, world, h, float2(-0.38 * rx, -0.12 * ry), rx, open, look, bass, calm, pa, pb, pc, pd, hue);
        skin = face_eye(skin, world, h, float2(0.38 * rx, -0.12 * ry), rx, open, look, bass, calm, pa, pb, pc, pd, hue);

        // Brows, lifting with the highs.
        float3 line = tint(0.35, pa, pb, pc, pd, hue);
        float2 bl = float2(abs(h.x) - 0.38 * rx, h.y + 0.27 * ry + 0.025 * treble * rx);
        float brow = bell((bl.y + 0.9 * bl.x * bl.x / rx) / 0.012) * saturate(1.0 - abs(bl.x) / (0.3 * rx));
        skin = mix(skin, line * 0.9, brow * 0.8);

        // The nose: a ridge of light and a soft tip.
        float ridge = bell((h.x + 0.02 * rx * (h.y / ry)) / 0.01)
            * smoothstep(-0.1 * ry, 0.0, h.y) * (1.0 - smoothstep(0.2 * ry, 0.24 * ry, h.y));
        skin += line * ridge * 0.45;
        float2 tip = float2(h.x / 1.6, h.y - 0.25 * ry);
        skin += line * bell((length(tip) - 0.06 * rx) / 0.008) * step(0.0, tip.y) * 0.5;

        // The mouth opens with the music's energy (less with Dim Flashing Lights).
        float2 m = h - float2(0.0, 0.5 * ry);
        float wide = 0.27 * rx;
        float gape = 0.01 * rx + mix(0.12, 0.05, calm) * rx * energy;
        float mouth = almond(m, wide, gape, 1.0, 1.4);
        float lips = bell(mouth / 0.008) * saturate(1.0 - abs(m.x) / wide);
        skin = mix(skin, world * 0.2 + tint(0.05, pa, pb, pc, pd, hue) * 0.05, smoothstep(-0.003, 0.003, mouth));
        skin += tint(0.05, pa, pb, pc, pd, hue) * lips * (0.7 + 0.6 * bass);

        // The rim of the head, lit by the bass and each hit; outside, the
        // world faint and far away.
        float3 rimLight = tint(0.3, pa, pb, pc, pd, hue) * bell(head * rx / 0.012) * (0.6 + 0.8 * bass + glow);
        float halo = exp(-max(head, 0.0) * 6.0) * (1.0 - inside);
        float3 outside = world * 0.07 + tint(0.3, pa, pb, pc, pd, hue) * halo * 0.25 * (0.4 + 0.6 * bass);
        outside += mix(tint(0.6, pa, pb, pc, pd, hue), float3(1.0), 0.4) * bokeh(e * 4.0, time, 0.45) * 0.5;
        return mix(outside, skin, inside) + rimLight;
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

        float2 scale = float2(aspect, 1.0) * 3.0 * k.e.y;
        float2 screen = (eye_uv(in.uv, aspect, time, k.c, k.f.y) - 0.5) * scale;
        // In eye mode touch moves the gaze, not the world in the iris.
        float2 p = swirled(screen, (k.c.xy - 0.5) * scale, k.c.z * step(k.f.y, 0.5));
        p = mirrored(p, k.e.x);

        float r = length(p);
        float wave = shockwaves(r, 1.6, 0.35, k.age, k.power);
        p += p / max(r, 0.001) * wave * 0.35;

        int octaves = 4 + int(clamp(mid, 0.0, 1.0) * 2.0);
        float2 along = float2(travel * 0.35, travel * 0.12);
        float slow = time * 0.05;
        float2 q = float2(layered(p + along + slow, octaves),
                          layered(p + along + float2(5.2, 1.3) - slow, octaves));
        float warp = 1.0 + 1.5 * k.e.z + bass * 2.5;
        float2 w = float2(layered(p + warp * q + float2(1.7, 9.2) + 0.015 * time, octaves),
                          layered(p + warp * q + float2(8.3, 2.8) - 0.0126 * time, octaves));
        float f = layered(p + warp * w, octaves);

        // The deeper layer drifts at a third of the speed, for depth.
        float g = layered(p * 0.5 + float2(-travel * 0.12, 3.1) + q * 0.8, 4);
        float3 deep = tint(g * 0.8 + 0.5, k.pa, k.pb, k.pc, k.pd, hue) * g * g;

        float haze = k.e.w;
        float3 colour = tint(f + length(q) * 0.5, k.pa, k.pb, k.pc, k.pd, hue);
        colour *= 0.3 + 0.9 * f * f + 0.25 * energy;
        colour += deep * (0.3 + 0.4 * haze) * (1.0 - f);
        float ridge = pow(saturate(1.0 - abs(f - 0.5) * 6.0), 6.0);
        colour += ridge * (treble * mix(0.6, 0.15, calm) + glow * 0.7);

        // Veins: thin bright filaments where the warp folds over, in the
        // palette's far colour (orange in the cosmos), with the haze.
        float vein = pow(saturate(1.0 - abs(length(w) - 0.75) * 9.0), 5.0);
        float3 accent = opposite(tint(f + 0.2, k.pa, k.pb, k.pc, k.pd, hue));
        colour += accent * vein * haze * (0.3 + 0.7 * mid + glow * 0.5);
        // Stars out of focus, near and far.
        float stars = bokeh(screen * 2.2 + float2(travel * 0.05, 0.0), time, 0.25 * haze)
            + 0.6 * bokeh(screen * 4.5 + float2(-travel * 0.02, 7.0), time, 0.35 * haze);
        colour += mix(accent, float3(1.0), 0.3) * stars * (0.5 + 0.5 * treble);

        float lit = sparks(p * 2.5 + float2(0.0, -travel * 0.8), time, treble * 0.5);
        colour += tint(0.2, k.pa, k.pb, k.pc, k.pd, hue) * lit * mix(1.2, 0.4, calm);
        colour += tint(r * 0.1 + 0.6, k.pa, k.pb, k.pc, k.pd, hue) * wave * 0.4;
        colour += mix(float3(1.0), tint(0.8, k.pa, k.pb, k.pc, k.pd, hue), 0.4)
            * streaks(screen / k.e.y * 0.6, travel, k.f.x * (0.3 + 0.7 * energy)) * mix(0.9, 0.35, calm);

        colour = eyed(colour, in.uv, k.a, k.b, k.c, k.d, k.f, k.pa, k.pb, k.pc, k.pd);
        colour = faced(colour, in.uv, k.a, k.b, k.c, k.d, k.f, k.pa, k.pb, k.pc, k.pd);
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
        float2 p = (eye_uv(in.uv, aspect, time, k.c, k.f.y) - 0.5) * scale;
        p = swirled(p, (k.c.xy - 0.5) * scale, k.c.z * step(k.f.y, 0.5));
        p /= 1.0 + (pulse - 0.5) * mix(0.06, 0.015, calm);
        float r = length(p) + 0.0001;
        float angle = atan2(p.y, p.x) + travel * 0.04;

        // Fold the angle into twelve mirrored segments: 0 at a segment's
        // middle, 1 at its edges.
        float folds = max(floor(k.e.x + 0.5), 3.0);
        float seg = 6.28318 / folds;
        float fold = angle - seg * floor(angle / seg);
        float s = abs(fold - seg * 0.5) / (seg * 0.5);

        // Rings of petals in log-polar space: travelling moves them out.
        float u = log(r) * 2.2 * k.e.y - travel * 0.6;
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
        // Lacy fractal texture in the folded picture, drifting inward as
        // you travel, its shape moved by the mids: the more detail, the
        // more of the picture it fills.
        float detail = k.e.z;
        float2 kp = mirrored(p, folds) * (1.8 + 0.4 * sin(travel * 0.05));
        float texture = lace(kp + float2(0.1 * sin(travel * 0.07), 0.0), 0.75 + 0.08 * mid);
        float3 colour = tint(t, k.pa, k.pb, k.pc, k.pd, hue) * fill * (0.12 + 0.7 * level)
            * mix(1.0, 0.35 + 1.3 * texture, detail);
        colour += tint(texture * 1.4 + r * 0.35 + ring * 0.07, k.pa, k.pb, k.pc, k.pd, hue)
            * texture * detail * (0.45 + 0.8 * level) * (1.0 - fill * 0.4);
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
        colour += tint(0.55, k.pa, k.pb, k.pc, k.pd, hue) * lines * (0.25 + 0.7 * mid + glow * 0.4)
            * (1.0 - 0.6 * detail);

        // A shimmering field behind, and light at the centre from the bass.
        float n = layered(p * 1.5 + float2(travel * 0.1, time * 0.02), 4);
        colour += tint(n + 0.4, k.pa, k.pb, k.pc, k.pd, hue) * n * n * 0.45 * k.e.w * (0.5 + energy);
        colour += tint(0.05, k.pa, k.pb, k.pc, k.pd, hue) * exp(-r * r * 10.0) * (0.15 + 0.8 * bass);

        float wave = shockwaves(r, 0.9, 0.05, k.age, k.power);
        colour += tint(t + 0.5, k.pa, k.pb, k.pc, k.pd, hue) * wave;
        colour += mix(float3(1.0), tint(0.9, k.pa, k.pb, k.pc, k.pd, hue), 0.35)
            * streaks(p, travel, k.f.x * (0.3 + 0.7 * energy)) * mix(1.4, 0.5, calm);

        colour = eyed(colour, in.uv, k.a, k.b, k.c, k.d, k.f, k.pa, k.pb, k.pc, k.pd);
        colour = faced(colour, in.uv, k.a, k.b, k.c, k.d, k.f, k.pa, k.pb, k.pc, k.pd);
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
        float2 p = (eye_uv(in.uv, aspect, time, k.c, k.f.y) - 0.5) * scale;
        p -= (k.c.xy - 0.5) * scale * k.c.z * 0.5 * step(k.f.y, 0.5);
        float angle = atan2(p.y, p.x);
        float r = length(p) + 0.001;
        // With three or more sides, the tunnel is a polygon.
        if (k.e.x >= 3.0) {
            float sides = floor(k.e.x + 0.5);
            float seg = 6.28318 / sides;
            float a = angle + travel * 0.02;
            float off = a - seg * floor(a / seg) - seg * 0.5;
            r = r * cos(off) / cos(seg * 0.5);
        }

        float z = 0.35 / r + travel * 0.9;
        float turn = angle + travel * 0.08 + sin(z * 0.4) * 0.35;

        // The wall's fractal (Kali's set, as in Star Nest), tiled along the
        // tunnel so it never ends: how far each fold moves the point.
        float3 q = float3(cos(turn) * 0.9, sin(turn) * 0.9, z * 0.18);
        q = abs(fract(q * 0.5) - 0.5);
        float shape = 0.48 + 0.12 * k.e.z + 0.08 * mid;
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
            * fractal * (0.5 + 0.9 * energy) * (0.5 + k.e.w);

        // Ribs of light along the walls, each direction its own band.
        float facing = abs(fract(angle / 6.28318 * 2.0) * 2.0 - 1.0);
        float level = band(facing, k.lo, k.hi);
        float rib = bell((fract(z * 1.5 * k.e.y) - 0.5) * 7.0);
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
        colour += mix(float3(1.0), tint(0.8, k.pa, k.pb, k.pc, k.pd, hue), 0.3)
            * streaks(p, travel * 1.5, k.f.x * (0.3 + 0.7 * energy)) * mix(0.9, 0.35, calm);

        colour = eyed(colour, in.uv, k.a, k.b, k.c, k.d, k.f, k.pa, k.pb, k.pc, k.pd);
        colour = faced(colour, in.uv, k.a, k.b, k.c, k.d, k.f, k.pa, k.pb, k.pc, k.pd);
        return float4(finish(colour, in.uv, aspect, k.b.z, calm), 1.0);
    }
    """
}
#endif
