// Mask coverage.
//
// Each instance covers the whole target (the pass's scissor limits it to the
// region being masked) and writes one mask's coverage; fixed-function
// blending folds it into the coverage already there (add, subtract,
// intersect, difference). The coverage layer has a single channel.
// `fs_apply` then multiplies the masked content by it. Instances reuse the
// quad shader's vertex layout:
//
//   a: pixel -> local linear part (m00 m10 m01 m11), local = M * pixel + b.xy
//   b: tx ty opacity flags
//   c, d: per kind (see below)
//
// Kinds (flags & 7):
//   0 rectangle   c = size.xy, radius, feather   d.x = local units per pixel
//   1 ellipse     c = size.xy, -, feather        d.x = local units per pixel
//   2 linear      c = from.xy, to.xy
//   3 radial      c = from.xy, to.xy
//   4 image       c = uv rect (u0 v0 du dv); local is the image's unit square
//   5 layer       local is the layer's normalized position
//   6 sweep       c = centre.xy, start angle, extent (radians)   d.x = local units per pixel

struct Instance {
    @location(0) a: vec4<f32>,
    @location(1) b: vec4<f32>,
    @location(2) c: vec4<f32>,
    @location(3) d: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) a: vec4<f32>,
    @location(1) @interpolate(flat) b: vec4<f32>,
    @location(2) @interpolate(flat) c: vec4<f32>,
    @location(3) @interpolate(flat) d: vec4<f32>,
};

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

const INVERT: u32 = 8u;
const LUMINANCE: u32 = 16u;
const DECODE_SRGB: u32 = 32u;
const OPAQUE: u32 = 64u;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: Instance) -> VsOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    var out: VsOut;
    out.pos = vec4<f32>(corner.x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0);
    out.a = inst.a;
    out.b = inst.b;
    out.c = inst.c;
    out.d = inst.d;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(x: f32) -> f32 {
    return select(1.055 * pow(x, 1.0 / 2.4) - 0.055, x * 12.92, x <= 0.0031308);
}

// Signed distance to a rounded rectangle filling [0, size].
fn rect_distance(p: vec2<f32>, size: vec2<f32>, radius: f32) -> f32 {
    let half = size * 0.5;
    let r = min(radius, min(half.x, half.y));
    let q = abs(p - half) - (half - r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// Approximate signed distance to the ellipse filling [0, size].
fn ellipse_distance(p: vec2<f32>, size: vec2<f32>) -> f32 {
    let ab = max(size * 0.5, vec2<f32>(1e-6));
    let q = p - ab;
    let k0 = length(q / ab);
    let k1 = length(q / (ab * ab));
    return select(k0 * (k0 - 1.0) / k1, -min(ab.x, ab.y), k1 < 1e-9);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let px = in.pos.xy;
    let p = vec2<f32>(in.a.x * px.x + in.a.z * px.y, in.a.y * px.x + in.a.w * px.y) + in.b.xy;
    let flags = u32(in.b.w);
    let kind = flags & 7u;

    // Sampled for every kind (analytic kinds bind a white texel), so the
    // sample stays in uniform control flow.
    let image_uv = in.c.xy + clamp(p, vec2<f32>(0.0), vec2<f32>(1.0)) * in.c.zw;
    var s = textureSample(tex, samp, select(p, image_uv, kind == 4u));
    if ((flags & OPAQUE) != 0u) {
        s.a = 1.0;
    }
    if ((flags & DECODE_SRGB) != 0u) {
        s = vec4<f32>(srgb_to_linear(s.rgb) * s.a, s.a);
    }
    var channel = s.a;
    if ((flags & LUMINANCE) != 0u) {
        // Brightness as seen on screen, over black.
        channel = linear_to_srgb(clamp(dot(s.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0));
    }

    var m = 0.0;
    switch kind {
        case 0u, 1u: {
            var dist = rect_distance(p, in.c.xy, in.c.z);
            if (kind == 1u) {
                dist = ellipse_distance(p, in.c.xy);
            }
            // Soft edge centred on the outline: the feather, or one pixel.
            let width = max(in.c.w, in.d.x);
            m = clamp(0.5 - dist / width, 0.0, 1.0);
        }
        case 2u: {
            let dir = in.c.zw - in.c.xy;
            let t = dot(p - in.c.xy, dir) / max(dot(dir, dir), 1e-12);
            m = 1.0 - clamp(t, 0.0, 1.0);
        }
        case 3u: {
            let t = length(p - in.c.xy) / max(length(in.c.zw - in.c.xy), 1e-6);
            m = 1.0 - clamp(t, 0.0, 1.0);
        }
        case 6u: {
            // Angle from the sector's start edge, clockwise from twelve
            // o'clock, in [0, 2 pi). The edges are soft by one pixel of arc
            // length; a full circle has no edges (and no seam).
            let tau = 6.2831853;
            let q = p - in.c.xy;
            let theta = atan2(q.x, -q.y);
            let turn = theta - in.c.z;
            let a = turn - tau * floor(turn / tau);
            let r = length(q);
            let w = max(in.d.x, 1e-6);
            let edge = in.c.w;
            // Coverage from the start edge's two sides, and the end edge.
            let across = clamp(0.5 + r * a / w, 0.0, 1.0) * clamp(0.5 + r * (edge - a) / w, 0.0, 1.0);
            let wrapped = clamp(0.5 + r * (a - tau) / w, 0.0, 1.0) * clamp(0.5 + r * (edge - (a - tau)) / w, 0.0, 1.0);
            m = select(max(across, wrapped), 1.0, edge >= tau - 1e-4);
            if (edge <= 0.0) {
                m = 0.0;
            }
        }
        case 4u: {
            let inside = all(p >= vec2<f32>(0.0)) && all(p <= vec2<f32>(1.0));
            m = select(0.0, channel, inside);
        }
        default: {
            m = channel;
        }
    }
    if ((flags & INVERT) != 0u) {
        m = 1.0 - m;
    }
    m = m * in.b.z;
    return vec4<f32>(m);
}

// Multiplies the target by the coverage layer bound as `tex`, which shows the
// same region from its top-left corner, so its texels line up with the
// target's pixels.
@fragment
fn fs_apply(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(textureLoad(tex, vec2<i32>(in.pos.xy), 0).r);
}
