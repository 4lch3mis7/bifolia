// Fullscreen ACES Filmic tone mapping, vignette, and linear-to-sRGB output pass.

struct PostUniform {
    // x: exposure, y: vignette_strength, z: needs_manual_srgb (1.0 if swapchain is non-sRGB, 0.0 if hardware sRGB), w: unused
    params: vec4<f32>,
};

@group(0) @binding(0)
var hdr_tex: texture_2d<f32>;
@group(0) @binding(1)
var hdr_sampler: sampler;
@group(0) @binding(2)
var<uniform> post: PostUniform;

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VertexOutput {
    // Fullscreen triangle covering NDC [-1, 1]^2.
    let x = f32((vid << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vid & 2u) * 2.0 - 1.0;
    var out: VertexOutput;
    out.clip_position = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

// Narkowicz (2015) ACES Filmic approximation.
fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let hdr = textureSample(hdr_tex, hdr_sampler, in.uv).rgb * post.params.x;

    // Gentle studio vignette framing the desk.
    let centered = in.uv - vec2<f32>(0.5, 0.5);
    let dist = dot(centered, centered);
    let vignette = 1.0 - smoothstep(0.16, 0.62, dist) * post.params.y;

    var mapped = aces_filmic(hdr * vignette);

    if post.params.z > 0.5 {
        mapped = pow(mapped, vec3<f32>(1.0 / 2.2));
    }

    return vec4<f32>(mapped, 1.0);
}
