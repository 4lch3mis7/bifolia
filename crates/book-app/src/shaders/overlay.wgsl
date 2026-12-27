// Tiny GPU 2D vector shader rendering highlights and smoothed pen ribbons
// into per-page `1024x1440` `Rgba8Unorm` overlay textures.

struct VertexInput {
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    // Map normalized top-left page UV [0, 1]^2 to NDC [-1, 1]^2.
    let x = in.uv.x * 2.0 - 1.0;
    let y = 1.0 - in.uv.y * 2.0;
    out.clip_position = vec4<f32>(x, y, 0.0, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return in.color;
}
