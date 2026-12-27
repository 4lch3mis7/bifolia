// Solid scene shader: walnut wood desk, textured cover boards, world-scaled page stack striations,
// and silk bookmark ribbon.

struct SceneUniform {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_dir: vec4<f32>,
    light_color: vec4<f32>,
    ambient_color: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> scene: SceneUniform;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) material_id: f32, // 0 = desk, 1 = cover, 2 = page stack edges, 3 = bookmark ribbon
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) material_id: f32,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.normal = normalize(in.normal);
    out.uv = in.uv;
    out.material_id = in.material_id;
    return out;
}

fn hash21(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(123.34, 456.21));
    let r = q + dot(q, q + 45.32);
    return fract(r.x * r.y);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i), hash21(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(hash21(i + vec2<f32>(0.0, 1.0)), hash21(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}

fn wood_color(pos: vec2<f32>) -> vec3<f32> {
    let n1 = noise(pos * vec2<f32>(1.2, 6.0));
    let n2 = noise(pos * vec2<f32>(3.0, 16.0)) * 0.35;
    let grain = sin((pos.y * 12.0 + n1 * 4.5 + n2 * 1.5)) * 0.5 + 0.5;
    let dark_walnut = vec3<f32>(0.078, 0.048, 0.031);
    let mid_walnut = vec3<f32>(0.155, 0.098, 0.062);
    let base = mix(dark_walnut, mid_walnut, grain);

    let plank_seam = smoothstep(0.0, 0.02, abs(fract(pos.y * 0.65 + 0.5) - 0.5));
    return base * mix(0.68, 1.0, plank_seam);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let l = normalize(scene.light_dir.xyz);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let h = normalize(l + v);

    let ndl = max(dot(n, l), 0.0);
    var albedo = vec3<f32>(0.5);
    var spec_strength = 0.08;
    var shininess = 24.0;

    if in.material_id < 0.5 {
        // Wooden desk with soft contact shadow under the book footprint.
        albedo = wood_color(in.world_pos.xz);
        let shadow_x = smoothstep(1.22, 1.55, abs(in.world_pos.x));
        let shadow_z = smoothstep(0.75, 1.08, abs(in.world_pos.z));
        let contact = mix(0.30, 1.0, max(shadow_x, shadow_z));
        albedo *= contact;
        spec_strength = 0.10;
        shininess = 32.0;
    } else if in.material_id < 1.5 {
        // Warm dark linen/leather hardcover binding.
        let weave_u = sin(in.world_pos.x * 160.0) * 0.5 + 0.5;
        let weave_v = sin(in.world_pos.z * 160.0) * 0.5 + 0.5;
        let weave = (weave_u + weave_v) * 0.012;
        albedo = vec3<f32>(0.095, 0.068, 0.056) + vec3<f32>(weave);
        spec_strength = 0.09;
        shininess = 18.0;
    } else if in.material_id < 2.5 {
        // Layered page-block edges using world-scaled UV coordinates for uniform sheet density.
        let sheet_freq = 440.0;
        let sheets = sin(in.uv.y * sheet_freq) * 0.5 + 0.5;
        let bundle = sin(in.uv.y * 85.0) * 0.5 + 0.5;
        let grain = noise(vec2<f32>(in.uv.x * 24.0, in.uv.y * 220.0)) * 0.06;
        let edge_shade = mix(0.72, 0.96, sheets * 0.72 + bundle * 0.28) - grain;
        // Subtle warm darkening toward the bottom cover contact.
        let bottom_ao = mix(0.84, 1.0, smoothstep(0.0, 0.04, in.uv.y));
        albedo = vec3<f32>(0.86, 0.80, 0.70) * edge_shade * bottom_ao;
        spec_strength = 0.02;
        shininess = 10.0;
    } else {
        // Burgundy silk bookmark ribbon with subtle woven sheen.
        let weave = sin(in.uv.x * 60.0) * sin(in.uv.y * 220.0) * 0.02;
        albedo = vec3<f32>(0.42, 0.065, 0.075) + vec3<f32>(weave);
        spec_strength = 0.20;
        shininess = 32.0;
    }

    let ambient = scene.ambient_color.rgb * albedo;
    let diffuse = scene.light_color.rgb * albedo * ndl * 0.92;
    let spec = scene.light_color.rgb * pow(max(dot(n, h), 0.0), shininess) * spec_strength;
    return vec4<f32>(ambient + diffuse + spec, 1.0);
}
