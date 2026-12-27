// Solid scene shader: procedural walnut wood desk, hardcover boards, and stacked page blocks.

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
    @location(3) material_id: f32, // 0.0 = desk, 1.0 = leather cover, 2.0 = page stack edges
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
    let dark_walnut = vec3<f32>(0.085, 0.052, 0.034);
    let mid_walnut = vec3<f32>(0.165, 0.105, 0.068);
    let base = mix(dark_walnut, mid_walnut, grain);

    // Subtle plank seam lines along Z.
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
        let contact = mix(0.32, 1.0, max(shadow_x, shadow_z));
        albedo *= contact;
        spec_strength = 0.10;
        shininess = 32.0;
    } else if in.material_id < 1.5 {
        // Dark leather hardcover binding.
        let grain = noise(in.world_pos.xz * 45.0) * 0.04;
        albedo = vec3<f32>(0.10, 0.075, 0.062) + vec3<f32>(grain);
        spec_strength = 0.14;
        shininess = 20.0;
    } else {
        // Stacked page block edges: fine horizontal paper striations.
        let stripe = sin(in.uv.y * 190.0) * 0.5 + 0.5;
        let fine = noise(vec2<f32>(in.uv.x * 12.0, in.uv.y * 80.0)) * 0.06;
        let edge_shade = mix(0.78, 0.96, stripe) - fine;
        albedo = vec3<f32>(0.88, 0.84, 0.76) * edge_shade;
        spec_strength = 0.03;
        shininess = 12.0;
    }

    let ambient = scene.ambient_color.rgb * albedo;
    let diffuse = scene.light_color.rgb * albedo * ndl * 0.92;
    let spec = scene.light_color.rgb * pow(max(dot(n, h), 0.0), shininess) * spec_strength;
    return vec4<f32>(ambient + diffuse + spec, 1.0);
}
