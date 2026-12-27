// Cook-Torrance PBR solid scene shader with procedural walnut wood, woven cover,
// striated page stack edges, silk ribbon, and 3x3 PCF soft shadows.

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

// Walnut wood grain oriented along the X-axis with domain-warped fBM + plank seams.
fn walnut_sample(xz: vec2<f32>) -> vec3<f32> {
    let plank_idx = floor(xz.y * 0.72 + 20.0);
    let plank_hash = hash21(vec2<f32>(plank_idx, 13.7));

    // Domain warp stretched along X for realistic walnut grain bands.
    let warp_coord = vec2<f32>(xz.x * 0.55 + plank_hash * 11.0, xz.y * 2.8);
    let warp = fbm(warp_coord) * 2.2 + fbm(warp_coord * 3.1) * 0.45;
    let rings = sin((xz.y * 7.5 + warp * 3.2 + plank_hash * 6.28)) * 0.5 + 0.5;
    let fine_pores = value_noise(vec2<f32>(xz.x * 65.0, xz.y * 14.0));

    let height = rings * 0.78 + fine_pores * 0.22;
    let dark_walnut = vec3<f32>(0.045, 0.025, 0.015);
    let rich_walnut = vec3<f32>(0.135, 0.078, 0.044);
    var col = mix(dark_walnut, rich_walnut, pow(height, 1.15));

    // Subtle plank-to-plank tone variation & crisp plank seam grooves.
    col *= mix(0.86, 1.14, plank_hash);
    let seam_dist = abs(fract(xz.y * 0.72 + 0.5) - 0.5);
    let seam = smoothstep(0.0, 0.016, seam_dist);
    col *= mix(0.45, 1.0, seam);

    // Return (r, g, b) — height & seam encoded separately when needed via walnut_height.
    return col;
}

fn walnut_height(xz: vec2<f32>) -> f32 {
    let plank_idx = floor(xz.y * 0.72 + 20.0);
    let plank_hash = hash21(vec2<f32>(plank_idx, 13.7));
    let warp_coord = vec2<f32>(xz.x * 0.55 + plank_hash * 11.0, xz.y * 2.8);
    let warp = fbm(warp_coord) * 2.2 + fbm(warp_coord * 3.1) * 0.45;
    let rings = sin((xz.y * 7.5 + warp * 3.2 + plank_hash * 6.28)) * 0.5 + 0.5;
    let pores = value_noise(vec2<f32>(xz.x * 65.0, xz.y * 14.0));
    let seam_dist = abs(fract(xz.y * 0.72 + 0.5) - 0.5);
    let seam = smoothstep(0.0, 0.016, seam_dist);
    return (rings * 0.65 + pores * 0.35) * seam;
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
            sum += textureSampleCompare(shadow_map, shadow_sampler, clamp(uv + offset, vec2<f32>(0.0), vec2<f32>(1.0)), depth);
        }
    }
    return select(1.0, sum / 9.0, in_bounds);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let base_n = normalize(in.normal);
    let l = normalize(scene.light_dir.xyz);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);

    // Must sample shadow map in uniform control flow before material branching.
    let pcf_shadow = sample_shadow_pcf(in.world_pos, base_n, l);

    var n = base_n;
    var albedo = vec3<f32>(0.5);
    var roughness = 0.5;
    var f0 = vec3<f32>(0.04);
    var radial_falloff = 1.0;

    if in.material_id < 0.5 {
        // Walnut desk: domain-warped fBM grain + normal bump + spatially varying roughness.
        albedo = walnut_sample(in.world_pos.xz);
        let eps = 0.008;
        let h0 = walnut_height(in.world_pos.xz);
        let hx = walnut_height(in.world_pos.xz + vec2<f32>(eps, 0.0));
        let hz = walnut_height(in.world_pos.xz + vec2<f32>(0.0, eps));
        let bump_strength = 0.025;
        n = normalize(vec3<f32>((h0 - hx) / eps * bump_strength, 1.0, (h0 - hz) / eps * bump_strength));
        roughness = mix(0.45, 0.25, h0);

        // Soft contact AO around the book footprint + smooth desk lamp radial falloff.
        let sx = smoothstep(1.22, 1.62, abs(in.world_pos.x));
        let sz = smoothstep(0.76, 1.12, abs(in.world_pos.z));
        let contact_ao = mix(0.42, 1.0, max(sx, sz));
        albedo *= contact_ao;

        let lamp_xz = scene.lamp_pos.xz * 0.35;
        let d_lamp = length(in.world_pos.xz - lamp_xz);
        radial_falloff = 1.0 - smoothstep(1.3, 5.2, d_lamp) * 0.72;
    } else if in.material_id < 1.5 {
        // Woven linen/cloth hardcover with fine crosshatch bump.
        let wx = sin(in.world_pos.x * 260.0);
        let wz = sin(in.world_pos.z * 260.0);
        let weave = wx * wz;
        let cloth_var = fbm(in.world_pos.xz * 12.0) * 0.04;
        albedo = vec3<f32>(0.085, 0.058, 0.048) + vec3<f32>(weave * 0.010 + cloth_var);
        if abs(base_n.y) > 0.7 {
            n = normalize(base_n + vec3<f32>(wx * 0.05, 0.0, wz * 0.05));
        }
        roughness = 0.76;
    } else if in.material_id < 2.5 {
        // Layered page-block edges: fine striations + warm tonal variation.
        let sheets = sin(in.uv.y * 460.0) * 0.5 + 0.5;
        let bundle = sin(in.uv.y * 92.0) * 0.5 + 0.5;
        let grain = value_noise(vec2<f32>(in.uv.x * 24.0, in.uv.y * 220.0)) * 0.06;
        let edge_shade = mix(0.70, 0.96, sheets * 0.72 + bundle * 0.28) - grain;
        let bottom_ao = mix(0.82, 1.0, smoothstep(0.0, 0.04, in.uv.y));
        albedo = vec3<f32>(0.85, 0.79, 0.69) * edge_shade * bottom_ao;
        roughness = 0.90;
    } else {
        // Burgundy silk bookmark ribbon.
        let weave = sin(in.uv.x * 75.0) * sin(in.uv.y * 240.0);
        albedo = vec3<f32>(0.38, 0.055, 0.065) + vec3<f32>(weave * 0.015);
        roughness = 0.38;
        f0 = vec3<f32>(0.06);
    }

    let h = normalize(l + v);
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 0.001);
    let ndh = max(dot(n, h), 0.0);
    let hdv = max(dot(h, v), 0.0);

    // Cook-Torrance specular + Lambertian energy-conserving diffuse.
    let d = distribution_ggx(ndh, roughness);
    let g = geometry_schlick_ggx(ndl, roughness) * geometry_schlick_ggx(ndv, roughness);
    let f = fresnel_schlick(hdv, f0);
    let spec = (d * g * f) / max(4.0 * ndv * ndl, 0.001);
    let kd = vec3<f32>(1.0) - f;
    let diffuse = kd * albedo / PI;

    let direct = (diffuse + spec) * scene.light_color.rgb * ndl * pcf_shadow * radial_falloff;

    // Cool hemisphere skylight fill + subtle warm bounce so shadowed zones remain legible.
    let hemi = n.y * 0.5 + 0.5;
    let sky_cool = scene.ambient_color.rgb * vec3<f32>(0.85, 0.98, 1.20);
    let ground_warm = scene.ambient_color.rgb * vec3<f32>(1.15, 0.92, 0.78);
    let ambient = mix(ground_warm, sky_cool, hemi) * albedo * mix(0.45, 1.0, radial_falloff);

    return vec4<f32>(ambient + direct, 1.0);
}
