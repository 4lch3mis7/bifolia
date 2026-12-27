// Cook-Torrance PBR solid scene shader with CPU-generated seamless 1024x1024
// horizontal dark walnut textures, woven cover, striated page edges, silk ribbon,
// and 3x3 PCF soft shadows.

struct SceneUniform {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_dir: vec4<f32>,
    light_color: vec4<f32>,
    ambient_color: vec4<f32>,
    lamp_pos: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> scene: SceneUniform;
@group(0) @binding(1)
var shadow_map: texture_depth_2d;
@group(0) @binding(2)
var shadow_sampler: sampler_comparison;

@group(1) @binding(0)
var walnut_albedo_tex: texture_2d<f32>;
@group(1) @binding(1)
var walnut_normal_tex: texture_2d<f32>;
@group(1) @binding(2)
var walnut_roughness_tex: texture_2d<f32>;
@group(1) @binding(3)
var walnut_sampler: sampler;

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

const PI: f32 = 3.14159265;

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
    let q = fract(p * vec2<f32>(127.1, 311.7));
    let r = q + dot(q, q + 34.23);
    return fract(r.x * r.y);
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i), hash21(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(hash21(i + vec2<f32>(0.0, 1.0)), hash21(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}

fn fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var val = 0.0;
    var amp = 0.5;
    for (var i = 0; i < 4; i++) {
        val += amp * value_noise(p);
        p = p * 2.03 + vec2<f32>(17.1, 31.7);
        amp *= 0.5;
    }
    return val;
}

// Cook-Torrance microfacet BRDF terms.
fn distribution_ggx(ndh: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
    return a2 / max(PI * denom * denom, 0.0001);
}

fn geometry_schlick_ggx(ndv: f32, roughness: f32) -> f32 {
    let r = roughness + 1.0;
    let k = (r * r) / 8.0;
    return ndv / max(ndv * (1.0 - k) + k, 0.0001);
}

fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

fn sample_shadow_pcf(world_pos: vec3<f32>, n: vec3<f32>, l: vec3<f32>) -> f32 {
    let bias = max(0.0018 * (1.0 - max(dot(n, l), 0.0)), 0.00045);
    let biased_pos = world_pos + n * bias;
    let light_clip = scene.light_view_proj * vec4<f32>(biased_pos, 1.0);
    let proj = light_clip.xyz / light_clip.w;
    let uv = vec2<f32>(proj.x * 0.5 + 0.5, 0.5 - proj.y * 0.5);
    let depth = proj.z;

    let in_bounds = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && depth <= 1.0;
    let texel = 1.0 / 2048.0;
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let offset = vec2<f32>(f32(x), f32(y)) * texel * 1.45;
            sum += textureSampleCompare(
                shadow_map,
                shadow_sampler,
                clamp(uv + offset, vec2<f32>(0.0), vec2<f32>(1.0)),
                depth,
            );
        }
    }
    return select(1.0, sum / 9.0, in_bounds);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let base_n = normalize(in.normal);
    let l = normalize(scene.light_dir.xyz);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);

    // Sample all textures unconditionally in uniform control flow.
    let pcf_shadow = sample_shadow_pcf(in.world_pos, base_n, l);
    // Horizontal grain: U runs left-to-right (world X), V runs top-to-bottom (world Z).
    let desk_uv = in.world_pos.xz * vec2<f32>(0.24, 0.30);
    let walnut_albedo = textureSample(walnut_albedo_tex, walnut_sampler, desk_uv).rgb;
    let walnut_n_raw = textureSample(walnut_normal_tex, walnut_sampler, desk_uv).rgb * 2.0 - 1.0;
    let walnut_rough = textureSample(walnut_roughness_tex, walnut_sampler, desk_uv).r;

    var n = base_n;
    var albedo = vec3<f32>(0.5);
    var roughness = 0.65;
    var f0 = vec3<f32>(0.032);
    var radial_falloff = 1.0;

    if in.material_id < 0.5 {
        // Rich dark espresso-walnut desk with muted roughness (0.55–0.70) and zero harsh glare.
        albedo = walnut_albedo;
        n = normalize(vec3<f32>(walnut_n_raw.x * 0.45, 1.0, walnut_n_raw.y * 0.45));
        roughness = clamp(walnut_rough, 0.55, 0.70);
        f0 = vec3<f32>(0.028);

        // Soft contact AO around the book footprint.
        let sx = smoothstep(1.20, 1.58, abs(in.world_pos.x));
        let sz = smoothstep(0.78, 1.12, abs(in.world_pos.z));
        let contact_ao = mix(0.38, 1.0, max(sx, sz));
        albedo *= contact_ao;

        // Smooth radial desk-lamp pool centered over the upper-middle of the book,
        // falling off into deep warm darkness near the viewport corners.
        let pool_center = vec2<f32>(0.0, -0.22);
        let d_pool = length((in.world_pos.xz - pool_center) * vec2<f32>(0.88, 1.08));
        radial_falloff = mix(1.0, 0.14, smoothstep(0.85, 3.35, d_pool));
    } else if in.material_id < 1.5 {
        // Woven dark cloth/linen hardcover boards.
        let wx = sin(in.world_pos.x * 260.0);
        let wz = sin(in.world_pos.z * 260.0);
        let weave = wx * wz;
        let cloth_var = fbm(in.world_pos.xz * 12.0) * 0.03;
        albedo = vec3<f32>(0.055, 0.036, 0.028) + vec3<f32>(weave * 0.008 + cloth_var);
        if abs(base_n.y) > 0.7 {
            n = normalize(base_n + vec3<f32>(wx * 0.045, 0.0, wz * 0.045));
        }
        roughness = 0.78;
        f0 = vec3<f32>(0.03);
    } else if in.material_id < 2.5 {
        // Layered page-block edges: warm striations + bottom contact darkening.
        let sheets = sin(in.uv.y * 460.0) * 0.5 + 0.5;
        let bundle = sin(in.uv.y * 92.0) * 0.5 + 0.5;
        let grain = value_noise(vec2<f32>(in.uv.x * 24.0, in.uv.y * 220.0)) * 0.06;
        let edge_shade = mix(0.68, 0.96, sheets * 0.72 + bundle * 0.28) - grain;
        let bottom_ao = mix(0.76, 1.0, smoothstep(0.0, 0.04, in.uv.y));
        albedo = vec3<f32>(0.72, 0.59, 0.42) * edge_shade * bottom_ao;
        roughness = 0.90;
        f0 = vec3<f32>(0.025);
    } else {
        // Deep burgundy silk bookmark ribbon.
        let weave = sin(in.uv.x * 75.0) * sin(in.uv.y * 240.0);
        albedo = vec3<f32>(0.34, 0.042, 0.052) + vec3<f32>(weave * 0.012);
        roughness = 0.42;
        f0 = vec3<f32>(0.05);
    }

    let h = normalize(l + v);
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 0.001);
    let ndh = max(dot(n, h), 0.0);
    let hdv = max(dot(h, v), 0.0);

    let d = distribution_ggx(ndh, roughness);
    let g = geometry_schlick_ggx(ndl, roughness) * geometry_schlick_ggx(ndv, roughness);
    let f = fresnel_schlick(hdv, f0);
    let spec = (d * g * f) / max(4.0 * ndv * ndl, 0.001);
    let kd = vec3<f32>(1.0) - f;
    let diffuse = kd * albedo / PI;

    let direct = (diffuse + spec) * scene.light_color.rgb * ndl * pcf_shadow * radial_falloff;

    let hemi = n.y * 0.5 + 0.5;
    let sky_cool = scene.ambient_color.rgb * vec3<f32>(0.85, 0.98, 1.18);
    let ground_warm = scene.ambient_color.rgb * vec3<f32>(1.12, 0.92, 0.78);
    let ambient = mix(ground_warm, sky_cool, hemi) * albedo * mix(0.28, 1.0, radial_falloff);

    return vec4<f32>(ambient + direct, 1.0);
}
