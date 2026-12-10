// The layer the compositor reads: plain colour and alpha from the blended (colour times alpha) target of
// `three_d_raster.wgsl`. Where nothing was drawn it is the clear colour, as in the software layer.
struct Frame { clear: vec4<f32>, scale: u32, width: u32, pad1: u32, pad2: u32 }
@group(0) @binding(0) var blended: texture_2d<f32>;
@group(0) @binding(1) var<uniform> frame: Frame;
@vertex
fn vs_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i32(i & 1u) * 4 - 1), f32(i32(i >> 1u) * 4 - 1), 0.5, 1.0);
}
@fragment
fn fs_resolve(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = textureLoad(blended, vec2<i32>(position.xy), 0);
    if p.a == 0.0 { return frame.clear; }
    return vec4<f32>(clamp(p.rgb / p.a, vec3<f32>(0.0), vec3<f32>(1.0)), p.a);
}
