// Cook-Torrance PBR 3D page-curl shader with physical resting arch, finite-difference normals,
// procedural paper-fiber micro-grain, analytical gutter AO, and 3x3 PCF soft shadows.

struct SceneUniform {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_dir: vec4<f32>,
    light_color: vec4<f32>,
    ambient_color: vec4<f32>,
    lamp_pos: vec4<f32>,
};

struct PageUniform {
    // x: page_width, y: page_height, z: base_y_right, w: base_y_left
    dims: vec4<f32>,
    // x: curl_t in [0.0, 1.0], y: curl_strength, z: drag_bias, w: spine_arch_height
    curl: vec4<f32>,
    // rgb: paper tint multiplier, w: surface kind (0.0 = PDF page, 1.0 = botanical endpaper)
    paper_tint: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> scene: SceneUniform;
@group(0) @binding(1)
var shadow_map: texture_depth_2d;
@group(0) @binding(2)
var shadow_sampler: sampler_comparison;

@group(1) @binding(0)
var<uniform> page: PageUniform;
@group(1) @binding(1)
var front_tex: texture_2d<f32>;
@group(1) @binding(2)
var back_tex: texture_2d<f32>;
@group(1) @binding(3)
var page_sampler: sampler;
const MAX_SELECTION_RECTS: u32 = 256u;

struct SelectionUniform {
    // x: active rect count (<= MAX_SELECTION_RECTS), yzw: unused padding
    count: vec4<u32>,
    // Each entry holds (u0, v0, u1, v1) in top-left normalized page UV space.
    rects: array<vec4<f32>, 256>,
};

struct InkHighlightRect {
    // (u0, v0, u1, v1) in top-left normalized page UV space.
    uv: vec4<f32>,
    // rgb: linear multiply tint, w: blend strength (0.0 = inactive).
    color: vec4<f32>,
};

struct InkHighlightBuffer {
    count: vec4<u32>,
    rects: array<InkHighlightRect>,
};

@group(1) @binding(4)
var front_hl_tex: texture_2d<f32>;
@group(1) @binding(5)
var back_hl_tex: texture_2d<f32>;
@group(1) @binding(6)
var<uniform> selection: SelectionUniform;
@group(1) @binding(7)
var<storage, read> front_ink: InkHighlightBuffer;
@group(1) @binding(8)
var<storage, read> back_ink: InkHighlightBuffer;

// Reverse scan returns the single topmost highlight (or live drag preview appended last)
// so overlapping rects never compound multiply darkening.
fn sample_ink_highlight(uv: vec2<f32>, is_front: bool) -> vec4<f32> {
    let pad_u = 0.002;
    let pad_v = 0.002;
    if (is_front) {
        let n = front_ink.count.x;
        for (var rev = 0u; rev < n; rev = rev + 1u) {
            let i = n - 1u - rev;
            let h = front_ink.rects[i];
            if (uv.x >= h.uv.x - pad_u && uv.x <= h.uv.z + pad_u && uv.y >= h.uv.y - pad_v && uv.y <= h.uv.w + pad_v) {
                return h.color;
            }
        }
    } else {
        let n = back_ink.count.x;
        for (var rev = 0u; rev < n; rev = rev + 1u) {
            let i = n - 1u - rev;
            let h = back_ink.rects[i];
            if (uv.x >= h.uv.x - pad_u && uv.x <= h.uv.z + pad_u && uv.y >= h.uv.y - pad_v && uv.y <= h.uv.w + pad_v) {
                return h.color;
            }
        }
    }
    return vec4<f32>(1.0, 1.0, 1.0, 0.0);
}

fn selection_coverage(uv: vec2<f32>) -> f32 {
    let n = min(selection.count.x, MAX_SELECTION_RECTS);
    if (n == 0u) {
        return 0.0;
    }
    // Slight vertical padding so adjacent line highlights feel supple and legible.
    let pad_u = 0.002;
    let pad_v = 0.002;
    for (var i = 0u; i < n; i = i + 1u) {
        let r = selection.rects[i];
        if (uv.x >= r.x - pad_u && uv.x <= r.z + pad_u && uv.y >= r.y - pad_v && uv.y <= r.w + pad_v) {
            return 1.0;
        }
    }
    return 0.0;
}

struct VertexInput {
    @location(0) uv: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

const PI: f32 = 3.14159265;

fn resting_arch(u: f32, arch_h: f32) -> f32 {
    let s = clamp(u, 0.0, 1.0);
    // Deep curve plunging smoothly into the center binding crease, rising across u in [0, 0.22],
    // then settling gently to 0 at the outer page edge.
    let crest = pow(max(s, 0.0001), 0.50) * pow(max(1.0 - s, 0.0), 1.42) * 3.15;
    let spine_dip = -0.56 * pow(1.0 - s, 7.0);
    return (crest + spine_dip) * arch_h;
}

fn curl_position(u: f32, v: f32) -> vec3<f32> {
    let page_w = page.dims.x;
    let page_h = page.dims.y;
    let y_right = page.dims.z;
    let y_left = page.dims.w;

    let t = clamp(page.curl.x, 0.0, 1.0);
    let curl_strength = page.curl.y;
    let drag_bias = page.curl.z;
    let arch_h = page.curl.w;

    let base_y = mix(y_right, y_left, t);
    let base_theta = t * PI;
    let v_centered = v - 0.5;
    let lift = sin(base_theta) * curl_strength;
    let corner_twist = drag_bias * v_centered * u * lift * 0.44;
    let bend = u * u * lift * 0.65;
    let theta = clamp(base_theta - bend + corner_twist, 0.0, PI);

    let radius = u * page_w;
    let x = cos(theta) * radius;
    var y = base_y + sin(theta) * radius;
    y += resting_arch(u, arch_h) * (1.0 - lift * 0.72);
    y += lift * (0.012 + 0.042 * u * (1.0 - u));

    let z_base = (v - 0.5) * page_h;
    let z_pull = -drag_bias * lift * u * 0.03 * (0.5 - abs(v_centered));
    let z = z_base + z_pull;

    return vec3<f32>(x, y, z);
}

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    let eps = 0.008;
    let u = in.uv.x;
    let v = in.uv.y;

    let p = curl_position(u, v);

    let p_u = select(
        p - curl_position(u - eps, v),
        curl_position(u + eps, v) - p,
        u + eps <= 1.0,
    );
    let p_v = select(
        p - curl_position(u, v - eps),
        curl_position(u, v + eps) - p,
        v + eps <= 1.0,
    );

    let n = normalize(cross(p_v, p_u));

    var out: VertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(p, 1.0);
    out.world_pos = p;
    out.normal = n;
    out.uv = in.uv;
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
    let bias = max(0.0022 * (1.0 - max(dot(n, l), 0.0)), 0.00065);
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
            let offset = vec2<f32>(f32(x), f32(y)) * texel * 2.1;
            sum += textureSampleCompare(shadow_map, shadow_sampler, clamp(uv + offset, vec2<f32>(0.0), vec2<f32>(1.0)), depth);
        }
    }
    return select(1.0, sum / 9.0, in_bounds);
}

@fragment
fn fs_main(
    in: VertexOutput,
    @builtin(front_facing) is_front: bool,
) -> @location(0) vec4<f32> {
    // Subtle negative LOD bias (-0.45) + 16x anisotropy keeps small body text razor-sharp at 100% zoom.
    let back_uv = vec2<f32>(1.0 - in.uv.x, in.uv.y);
    let front_sample = textureSampleBias(front_tex, page_sampler, in.uv, -0.45).rgb;
    let back_sample = textureSampleBias(back_tex, page_sampler, back_uv, -0.45).rgb;
    let front_hl = textureSample(front_hl_tex, page_sampler, in.uv).rgb;
    let back_hl = textureSample(back_hl_tex, page_sampler, back_uv).rgb;

    let is_endpaper = page.paper_tint.w > 0.5;
    let raw_pdf = clamp(select(back_sample, front_sample, is_front), vec3<f32>(0.0), vec3<f32>(1.0));
    // PDF pages get subtle ink contrast boost (pow 1.15); botanical endpapers keep exact source colors.
    let pdf_ink = select(pow(raw_pdf, vec3<f32>(1.15)), raw_pdf, is_endpaper);
    let hl_sample = select(back_hl, front_hl, is_front);

    let geom_n = normalize(in.normal);
    var n = select(-geom_n, geom_n, is_front);

    // Subtle paper-fiber micro-grain (albedo + micro-normal perturbation) for matte tactile feel.
    let fiber_coord = in.uv * vec2<f32>(420.0, 560.0);
    let f0_n = value_noise(fiber_coord);
    let fx_n = value_noise(fiber_coord + vec2<f32>(1.0, 0.0));
    let fy_n = value_noise(fiber_coord + vec2<f32>(0.0, 1.0));
    let fiber_amp = select(0.036, 0.018, is_endpaper);
    let paper_fiber_grain = 1.0 + (f0_n - 0.5) * fiber_amp;
    n = normalize(n + vec3<f32>((f0_n - fx_n) * 0.045, 0.0, (f0_n - fy_n) * 0.045));

    // Faint warm border darkening on PDF pages; endpapers already bake a gentle turn-in vignette.
    let edge_u = smoothstep(1.0, 0.96, in.uv.x);
    let edge_v = smoothstep(0.0, 0.025, in.uv.y) * smoothstep(1.0, 0.975, in.uv.y);
    let edge_shade = select(mix(0.92, 1.0, edge_u * edge_v), 1.0, is_endpaper);

    // 1. Paper multiply archival ink highlights (committed + live preview) before PDF ink
    //    so dark text and fine Devanagari strokes remain crisp with zero overlap compounding.
    let page_uv = select(back_uv, in.uv, is_front);
    let paper_base = page.paper_tint.rgb * paper_fiber_grain * edge_shade;
    var paper_rgb = paper_base;
    if (!is_endpaper) {
        let ink = sample_ink_highlight(page_uv, is_front);
        if (ink.w > 0.0) {
            paper_rgb *= mix(vec3<f32>(1.0), ink.rgb, ink.w);
        }
    }

    // 2. Multiply PDF ink and Ctrl+F search highlights on top.
    var albedo = paper_rgb * pdf_ink * hl_sample;

    // 3. Fine-press translucent slate-blue ink veil for active UV text selection on top.
    let sel_cov = select(selection_coverage(page_uv), 0.0, is_endpaper);
    if (sel_cov > 0.5) {
        let sel_tint = paper_base * vec3<f32>(0.50, 0.72, 1.06) + vec3<f32>(0.02, 0.08, 0.24);
        let sel_color = sel_tint * pdf_ink;
        albedo = mix(albedo, sel_color, 0.58);
    }

    // Grounded spine-gutter ambient occlusion combined with curved surface normals.
    let gutter_min = select(0.28, 0.44, is_endpaper);
    let gutter_span = select(0.20, 0.16, is_endpaper);
    let gutter_ao = mix(gutter_min, 1.0, smoothstep(0.0, gutter_span, in.uv.x));
    let lift_factor = sin(clamp(page.curl.x, 0.0, 1.0) * PI) * page.curl.y;
    let ao = mix(gutter_ao, 1.0, lift_factor * 0.68);

    let l = normalize(scene.light_dir.xyz);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let h = normalize(l + v);

    let pcf_shadow = sample_shadow_pcf(in.world_pos, n, l);
    let shadow = mix(0.24, 1.0, pcf_shadow);

    // Soft matte paper (roughness = 0.90, metallic = 0.0) so tungsten light warms paper without glare.
    let roughness = 0.90;
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 0.001);
    let ndh = max(dot(n, h), 0.0);
    let hdv = max(dot(h, v), 0.0);

    let d = distribution_ggx(ndh, roughness);
    let g = geometry_schlick_ggx(ndl, roughness) * geometry_schlick_ggx(ndv, roughness);
    let f = fresnel_schlick(hdv, vec3<f32>(0.022));
    let spec = (d * g * f) / max(4.0 * ndv * ndl, 0.001);
    let kd = vec3<f32>(1.0) - f;
    let diffuse = kd * albedo / PI;

    let direct = (diffuse + spec) * scene.light_color.rgb * ndl * shadow * ao;

    // Cool hemisphere ambient fill + subtle warm bounce.
    let hemi = n.y * 0.5 + 0.5;
    let sky_cool = scene.ambient_color.rgb * vec3<f32>(0.88, 0.98, 1.18);
    let ground_warm = scene.ambient_color.rgb * vec3<f32>(1.08, 0.92, 0.80);
    let ambient = mix(ground_warm, sky_cool, hemi) * albedo * ao;

    return vec4<f32>(ambient + direct, 1.0);
}
