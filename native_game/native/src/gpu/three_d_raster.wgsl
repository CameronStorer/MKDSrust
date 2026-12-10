// 3D through the graphics chip's own triangle rasterizer (`three_d_raster.rs`): the same per-pixel rules as
// `three_d.wgsl`, with the depth buffer, stencil and blending doing what that shader's per-pixel loop does.
// One instance is one triangle (`Triangle` in three_d.rs): its plane equations are flat inputs, evaluated at the pixel
// centre exactly as the compute rasterizer does; the vertex positions ride in spare components.
struct Frame { clear: vec4<f32>, scale: u32, width: u32, pad1: u32, pad2: u32 }
@group(0) @binding(0) var texels: texture_2d_array<u32>;
@group(0) @binding(1) var<uniform> frame: Frame;

struct Tri {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) a_pos: vec4<f32>,
    @location(1) @interpolate(flat) a_color: vec4<f32>,
    @location(2) @interpolate(flat) a_uv: vec4<f32>,
    @location(3) @interpolate(flat) b_pos: vec4<f32>,
    @location(4) @interpolate(flat) b_color: vec4<f32>,
    @location(5) @interpolate(flat) b_uv: vec4<f32>,
    @location(6) @interpolate(flat) c_pos: vec4<f32>,
    @location(7) @interpolate(flat) c_color: vec4<f32>,
    @location(8) @interpolate(flat) c_uv: vec4<f32>,
    @location(9) @interpolate(flat) flags: vec4<u32>,
}

@vertex
fn vs(
    @builtin(vertex_index) corner: u32,
    @location(0) e0: vec4<f32>, @location(1) e1: vec4<f32>, @location(2) e2: vec4<f32>,
    @location(3) a_pos: vec4<f32>, @location(4) a_color: vec4<f32>, @location(5) a_uv: vec4<f32>,
    @location(6) b_pos: vec4<f32>, @location(7) b_color: vec4<f32>, @location(8) b_uv: vec4<f32>,
    @location(9) c_pos: vec4<f32>, @location(10) c_color: vec4<f32>, @location(11) c_uv: vec4<f32>,
    @location(12) flags: vec4<u32>,
) -> Tri {
    // Corner positions in DS pixels: x in the edges' fourth components, y in the colours'.
    var p = vec2<f32>(e0.w, a_color.w);
    if corner == 1u { p = vec2<f32>(e1.w, b_color.w); }
    if corner == 2u { p = vec2<f32>(e2.w, c_color.w); }
    var o: Tri;
    o.position = vec4<f32>(p.x / f32(frame.width) * 2.0 - 1.0, 1.0 - p.y / 192.0 * 2.0, 0.5, 1.0);
    o.a_pos = a_pos; o.a_color = a_color; o.a_uv = a_uv;
    o.b_pos = b_pos; o.b_color = b_color; o.b_uv = b_uv;
    o.c_pos = c_pos; o.c_color = c_color; o.c_uv = c_uv;
    o.flags = flags;
    return o;
}

fn unpack(v: u32) -> vec4<f32> {
    return vec4<f32>(f32(v >> 24u), f32((v >> 16u) & 255u), f32((v >> 8u) & 255u), f32(v & 255u)) / 255.0;
}
fn wrap(v: i32, size: i32, repeat: bool, flip: bool) -> u32 {
    if !repeat { return u32(clamp(v, 0, size - 1)); }
    // Sizes are powers of two.
    let m = v & (size * select(1, 2, flip) - 1);
    return u32(select(m, 2 * size - 1 - m, flip && m >= size));
}
fn replacement_axis(v: i32, wrapped: u32, sub: u32, size: u32, factor: u32, repeat: bool, flip: bool) -> u32 {
    if !repeat {
        if v < 0 { return 0u; }
        if v >= i32(size) { return size * factor - 1u; }
    }
    var part = min(sub, factor - 1u);
    let m = v & i32(size * 2u - 1u);
    if repeat && flip && m >= i32(size) { part = factor - 1u - part; }
    return wrapped * factor + part;
}

// The depth buffer's value for the software depth `z` (0 at the near plane, past 1 beyond the far plane, which the
// console does not clip): z / (1 + z) keeps the order of every depth inside 0..1.
fn depth_of(z: f32) -> f32 {
    let p = max(z, 0.0);
    return p / (1.0 + p);
}

struct Shaded { color: vec4<f32>, depth: f32, opaque: bool, drawn: bool }

fn shade(t: Tri) -> Shaded {
    var s: Shaded;
    s.drawn = false;
    let pixel = t.position.xy / f32(frame.scale);
    let attr = t.flags.x;
    let z = t.a_pos.z + pixel.x * t.b_pos.z + pixel.y * t.c_pos.z;
    // "Equal" polygons (decals on a surface) pass within a tolerance: they are tested slightly nearer.
    s.depth = depth_of(z - select(0.0, 0.0001, (attr & (1u << 14u)) != 0u));
    let iw = t.a_pos.w + pixel.x * t.b_pos.w + pixel.y * t.c_pos.w;
    if iw <= 0.0 { return s; }
    var rgb = (t.a_color.xyz + pixel.x * t.b_color.xyz + pixel.y * t.c_color.xyz) / iw;
    var alpha = f32((attr >> 16u) & 31u) / 31.0;
    var opaque = ((attr >> 16u) & 31u) == 31u;
    let shadow = ((attr >> 4u) & 3u) == 3u;
    let reg = t.flags.y;
    if ((reg >> 26u) & 7u) != 0u {
        let coord = (t.a_uv.xy + pixel.x * t.b_uv.xy + pixel.y * t.c_uv.xy) / iw;
        let uv = vec2<i32>(floor(coord));
        let width = 8u << ((reg >> 20u) & 7u); let height = 8u << ((reg >> 23u) & 7u);
        let x = wrap(uv.x, i32(width), (reg & (1u << 16u)) != 0u, (reg & (1u << 18u)) != 0u);
        let y = wrap(uv.y, i32(height), (reg & (1u << 17u)) != 0u, (reg & (1u << 19u)) != 0u);
        let factor = u32(t.a_uv.z);
        var at = t.flags.z + y * width + x;
        if factor > 1u {
            let sub = vec2<u32>(floor(fract(coord) * f32(factor)));
            let sx = replacement_axis(uv.x, x, sub.x, width, factor, (reg & (1u << 16u)) != 0u, (reg & (1u << 18u)) != 0u);
            let sy = replacement_axis(uv.y, y, sub.y, height, factor, (reg & (1u << 17u)) != 0u, (reg & (1u << 19u)) != 0u);
            at = t.flags.z + sy * width * factor + sx;
        }
        let texel = textureLoad(texels, vec2<i32>(i32(at & 1023u), i32((at >> 10u) & 1023u)), i32(at >> 20u), 0).r;
        if (texel & 255u) == 0u { return s; }
        let c = unpack(texel);
        if ((attr >> 4u) & 3u) == 1u || shadow { rgb = c.rgb * c.a + rgb * (1.0 - c.a); }
        else { rgb *= c.rgb; alpha *= c.a; opaque = opaque && (texel & 255u) == 255u; }
    }
    s.color = vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), alpha);
    s.opaque = opaque;
    s.drawn = true;
    return s;
}

struct Out { @location(0) color: vec4<f32>, @builtin(frag_depth) depth: f32 }

// A polygon's opaque pixels: written whole, with their depth.
@fragment
fn fs_opaque(t: Tri) -> Out {
    let s = shade(t);
    if !s.drawn || !s.opaque { discard; }
    return Out(vec4<f32>(s.color.rgb, 1.0), s.depth);
}
// A polygon's translucent pixels: blended over what is there (the target holds colour times alpha).
@fragment
fn fs_translucent(t: Tri) -> Out {
    let s = shade(t);
    if !s.drawn || s.opaque { discard; }
    return Out(s.color, s.depth);
}
// Shadow polygons: every drawn pixel is blended.
@fragment
fn fs_blend(t: Tri) -> Out {
    let s = shade(t);
    if !s.drawn { discard; }
    return Out(s.color, s.depth);
}
// Shadow masks and stencil bookkeeping: depth and stencil only.
@fragment
fn fs_depth(t: Tri) -> @builtin(frag_depth) f32 {
    let pixel = t.position.xy / f32(frame.scale);
    let z = t.a_pos.z + pixel.x * t.b_pos.z + pixel.y * t.c_pos.z;
    return depth_of(z - select(0.0, 0.0001, (t.flags.x & (1u << 14u)) != 0u));
}

// A triangle over the whole target (stencil clears, and the final copy).
@vertex
fn vs_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i32(i & 1u) * 4 - 1), f32(i32(i >> 1u) * 4 - 1), 0.5, 1.0);
}
@fragment
fn fs_nothing() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}
