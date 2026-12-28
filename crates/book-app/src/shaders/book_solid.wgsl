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

// Signed distance to a rounded rectangle centered at the origin in XZ.
fn sd_rounded_box(p: vec2<f32>, half_extents: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half_extents + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// Procedural pebble leather heightfield for hardcover boards (#1F1C1A).
fn leather_pebble(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    var min_d = 1.0;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let neighbor = vec2<f32>(f32(i), f32(j));
            let rnd = vec2<f32>(
                hash21(cell + neighbor),
                hash21(cell + neighbor + vec2<f32>(37.2, 17.5)),
            );
            let diff = neighbor + rnd * 0.72 + vec2<f32>(0.14) - f;
            min_d = min(min_d, dot(diff, diff));
        }
    }
    return 1.0 - clamp(sqrt(min_d) * 1.35, 0.0, 1.0);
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
            let offset = vec2<f32>(f32(x), f32(y)) * texel * 2.15;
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

    // Sample all textures and compute screen-space derivatives in uniform control flow.
    let pcf_shadow = sample_shadow_pcf(in.world_pos, base_n, l);
    // Horizontal grain: U runs left-to-right (world X), V runs top-to-bottom (world Z).
    let desk_uv = in.world_pos.xz * vec2<f32>(0.24, 0.30);
    let walnut_albedo = textureSample(walnut_albedo_tex, walnut_sampler, desk_uv).rgb;
    let walnut_n_raw = textureSample(walnut_normal_tex, walnut_sampler, desk_uv).rgb * 2.0 - 1.0;
    let walnut_rough = textureSample(walnut_roughness_tex, walnut_sampler, desk_uv).r;
    let sheet_count = clamp(in.uv.y, 4.0, 260.0);
    let sheet_phase = in.uv.x * sheet_count;
    let sheet_phase_fw = fwidth(sheet_phase);
    let bundle_phase = in.uv.x * clamp(sheet_count * 0.24, 3.0, 48.0);
    let bundle_fw = fwidth(bundle_phase);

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

        // Analytical soft rounded-rect contact shadow grounding the widened hardcover firmly on the desk.
        let book_d = sd_rounded_box(in.world_pos.xz - vec2<f32>(0.02, 0.03), vec2<f32>(1.42, 0.87), 0.08);
        let contact_tight = smoothstep(-0.02, 0.14, book_d);
        let contact_wide = smoothstep(-0.05, 0.42, book_d);
        let contact_ao = mix(0.18, 1.0, contact_tight) * mix(0.58, 1.0, contact_wide);
        // Subtle analytical contact shadow under the draped silk ribbon tail resting on the desk.
        let tail_s = clamp((in.world_pos.z - 0.81) / 0.14, 0.0, 1.0);
        let tail_x = 0.004 + 0.052 * pow(tail_s, 1.5);
        let tail_d = abs(in.world_pos.x - tail_x);
        let tail_z_mask = smoothstep(0.79, 0.84, in.world_pos.z) * (1.0 - smoothstep(0.92, 0.98, in.world_pos.z));
        let ribbon_ao = 1.0 - (1.0 - smoothstep(0.006, 0.032, tail_d)) * tail_z_mask * 0.42;
        albedo *= contact_ao * ribbon_ao;

        // Slightly widened warm desk-lamp pool so horizontal walnut grain & contact shadow
        // remain subtly visible instead of falling off to pure black at the top edge.
        let pool_center = vec2<f32>(-0.10, -0.10);
        let d_pool = length((in.world_pos.xz - pool_center) * vec2<f32>(0.82, 0.96));
        radial_falloff = mix(1.0, 0.24, smoothstep(1.15, 4.35, d_pool));
    } else if in.material_id < 1.5 {
        // Thick dark charcoal-brown pebble-grain leather hardcover boards (#1F1C1A linear).
        let lp = in.world_pos.xz * 78.0;
        let p0 = leather_pebble(lp);
        let px = leather_pebble(lp + vec2<f32>(0.18, 0.0));
        let pz = leather_pebble(lp + vec2<f32>(0.0, 0.18));
        let macro_var = fbm(in.world_pos.xz * 8.0) * 0.008;
        albedo = vec3<f32>(0.014, 0.012, 0.011) + vec3<f32>(p0 * 0.007 + macro_var);
        if abs(base_n.y) > 0.5 {
            n = normalize(base_n + vec3<f32>((p0 - px) * 0.24, 0.0, (p0 - pz) * 0.24));
        }
        roughness = mix(0.68, 0.54, p0);
        f0 = vec3<f32>(0.036);
    } else if in.material_id < 2.5 {
        // Archive.org-style layered fore-edges: crisp AA parchment/sepia/umber striations
        // strictly parallel to the outer page edge with signature-bundle depth.
        // `in.uv.x` is depth s ∈ [0 (active top page), 1 (bottom sheet on hardcover)].
        let sheet_idx = floor(sheet_phase);
        let sheet_frac = fract(sheet_phase);
        let leaf_aa = 1.0 - smoothstep(0.45, 1.35, sheet_phase_fw);
        let leaf_groove = 1.0 - smoothstep(0.0, 0.28, sheet_frac) * (1.0 - smoothstep(0.72, 1.0, sheet_frac));

        // Coarser signature-gathering grooves remain legible at 100% zoom on 300+ page books,
        // while individual leaves resolve sharply when zoomed in.
        let bundle_idx = floor(bundle_phase);
        let bundle_frac = fract(bundle_phase);
        let bundle_aa = 1.0 - smoothstep(0.45, 1.35, bundle_fw);
        let bundle_groove = 1.0 - smoothstep(0.0, 0.22, bundle_frac) * (1.0 - smoothstep(0.78, 1.0, bundle_frac));

        let parchment_lin = vec3<f32>(0.738, 0.578, 0.342); // #DFC89E
        let sepia_lin = vec3<f32>(0.328, 0.205, 0.091);     // #9B7D55
        let umber_lin = vec3<f32>(0.195, 0.112, 0.048);     // #7A5E3E

        // Organic per-sheet brightness variation so stacked signatures never look like a barcode.
        let jitter_fine = hash21(vec2<f32>(sheet_idx * 1.73, 7.13));
        let jitter_sig = hash21(vec2<f32>(bundle_idx * 2.41, 13.7));
        let leaf_col = mix(parchment_lin * (0.86 + jitter_fine * 0.24), sepia_lin, leaf_groove * 0.78);
        let avg_leaf = mix(parchment_lin, sepia_lin, 0.34) * (0.84 + jitter_sig * 0.30);
        var edge_col = mix(avg_leaf, leaf_col, leaf_aa);
        edge_col = mix(edge_col, umber_lin, bundle_groove * bundle_aa * 0.62);

        // Subtle paper fiber noise + sharp separation shadow where active top page overhangs
        // the fanned stack (~1.5–4% seam) + gradual downward darkening toward hardcover.
        let fiber = value_noise(vec2<f32>(in.world_pos.z * 42.0 + in.world_pos.x * 42.0, sheet_idx * 0.6)) * 0.035;
        let seam_ao = mix(0.30, 1.0, smoothstep(0.0, 0.04, in.uv.x));
        let lip_ao = mix(0.76, 1.0, smoothstep(0.0, 0.16, in.uv.x));
        let bottom_ao = mix(1.0, 0.62, smoothstep(0.40, 1.0, in.uv.x));

        albedo = max(edge_col - vec3<f32>(fiber), vec3<f32>(0.02)) * seam_ao * lip_ao * bottom_ao;
        roughness = 0.88;
        f0 = vec3<f32>(0.025);
    } else if in.material_id < 3.5 {
        // Antique burgundy / oxblood silk ribbon (#5C1720 base, #78232E satin highlight)
        // with lengthwise woven-silk micro-striations and spine gutter AO.
        let oxblood_base = vec3<f32>(0.107, 0.0085, 0.0145);   // #5C1720 linear
        let oxblood_satin = vec3<f32>(0.188, 0.0168, 0.0273);  // #78232E linear
        let rib = sin(in.uv.x * 135.0) * 0.5 + 0.5;
        let weft = sin(in.uv.y * 420.0) * 0.5 + 0.5;
        let weave = (rib * 0.72 + weft * 0.28) - 0.5;
        let crown_sheen = pow(max(1.0 - abs(in.uv.x - 0.5) * 2.0, 0.0), 1.6);
        let view_sheen = pow(max(dot(n, v), 0.0), 2.5);
        let satin_mix = clamp(crown_sheen * 0.45 + view_sheen * 0.25, 0.0, 0.85);
        // Darken smoothly inside the deep center gutter and right beneath the top headband.
        let gutter_ao = mix(0.28, 1.0, smoothstep(0.0, 0.65, in.uv.y));
        let top_tuck_ao = mix(0.45, 1.0, smoothstep(0.0, 0.08, in.uv.y));
        let silk_col = mix(oxblood_base, oxblood_satin, satin_mix) + vec3<f32>(weave * 0.014);
        albedo = max(silk_col, vec3<f32>(0.01)) * gutter_ao * top_tuck_ao;
        roughness = mix(0.44, 0.34, satin_mix) + weave * 0.03;
        f0 = vec3<f32>(0.048);
    } else {
        // Muted antique burgundy & unbleached linen woven headband / tailband.
        let stripe_wave = sin((in.uv.x + in.uv.y * 0.32) * 56.5);
        let stripe = smoothstep(-0.25, 0.25, stripe_wave);
        let linen = vec3<f32>(0.52, 0.41, 0.28);       // warm unbleached linen (linear)
        let burgundy = vec3<f32>(0.084, 0.011, 0.015); // muted antique burgundy (linear)
        let thread = sin(in.uv.x * 180.0) * 0.045 + 0.955;
        let seam_ao = mix(0.58, 1.0, smoothstep(0.0, 0.25, in.uv.y) * smoothstep(0.0, 0.25, 1.0 - in.uv.y));
        albedo = mix(linen, burgundy, stripe) * thread * seam_ao;
        roughness = 0.84;
        f0 = vec3<f32>(0.028);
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
