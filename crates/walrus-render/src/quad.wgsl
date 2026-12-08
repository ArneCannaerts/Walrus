// Textured / solid quad with premultiplied alpha.
//
// Each instance is a unit quad mapped to clip space by a 2x3 affine transform
// computed on the CPU. Solid colours sample a 1x1 white texture.

struct Instance {
    @location(0) xform: vec4<f32>,   // a b c d  (clip = [a c; b d] * corner + offset)
    @location(1) offset: vec4<f32>,  // tx ty opacity flags
    @location(2) uv: vec4<f32>,      // u0 v0 du dv
    @location(3) color: vec4<f32>,   // premultiplied tint
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) flags: u32,
    @location(3) @interpolate(flat) uv_rect: vec4<f32>, // u0 v0 u1 v1
};

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: Instance) -> VsOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let p = vec2<f32>(
        inst.xform.x * corner.x + inst.xform.z * corner.y + inst.offset.x,
        inst.xform.y * corner.x + inst.xform.w * corner.y + inst.offset.y,
    );
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = inst.uv.xy + corner * inst.uv.zw;
    out.color = inst.color * inst.offset.z;
    out.flags = u32(inst.offset.w);
    out.uv_rect = vec4<f32>(inst.uv.xy, inst.uv.xy + inst.uv.zw);
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var uv = in.uv;
    if ((in.flags & 4u) != 0u) {
        // Keep the bilinear footprint inside the crop rectangle.
        let half_texel = 0.5 / vec2<f32>(textureDimensions(tex));
        let lo = min(in.uv_rect.xy, in.uv_rect.zw) + half_texel;
        let hi = max(in.uv_rect.xy, in.uv_rect.zw) - half_texel;
        uv = clamp(uv, lo, max(lo, hi));
    }
    var s = textureSample(tex, samp, uv);
    if ((in.flags & 8u) != 0u) {
        // A glyph's coverage (one channel) tints the colour.
        s = vec4<f32>(s.r);
    }
    if ((in.flags & 2u) != 0u) {
        s.a = 1.0;
    }
    if ((in.flags & 1u) != 0u) {
        // Straight-alpha sRGB texels (video): linearize and premultiply.
        s = vec4<f32>(srgb_to_linear(s.rgb) * s.a, s.a);
    }
    return s * in.color;
}
