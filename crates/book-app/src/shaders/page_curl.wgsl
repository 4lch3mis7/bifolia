// 3D page-curl shader with finite-difference surface normals and dual-face texture sampling.

struct SceneUniform {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_dir: vec4<f32>,
    light_color: vec4<f32>,
    ambient_color: vec4<f32>,
};

struct PageUniform {
    // x: page_width, y: page_height, z: base_y_right, w: base_y_left
    dims: vec4<f32>,
    // x: curl_t in [0.0, 1.0] (0 = flat right, 1 = flat left)
    // y: curl_strength (0 = static resting page with gentle spine arch, 1 = full turning curl)
    // z: drag_bias in [-1.0, 1.0] (shifts twist between top and bottom corners)
    // w: spine_arch_height
    curl: vec4<f32>,
    // rgb: paper tint multiplier, w: gutter shadow strength
    paper_tint: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> scene: SceneUniform;

@group(1) @binding(0)
var<uniform> page: PageUniform;
@group(1) @binding(1)
var front_tex: texture_2d<f32>;
@group(1) @binding(2)
var back_tex: texture_2d<f32>;
@group(1) @binding(3)
var page_sampler: sampler;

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

fn curl_position(u: f32, v: f32) -> vec3<f32> {
    let page_w = page.dims.x;
    let page_h = page.dims.y;
    let y_right = page.dims.z;
    let y_left = page.dims.w;

    let t = clamp(page.curl.x, 0.0, 1.0);
    let curl_strength = page.curl.y;
    let drag_bias = page.curl.z;
    let arch_h = page.curl.w;

    // Interpolate spine seating height smoothly as the page turns from right stack to left stack.
    let base_y = mix(y_right, y_left, t);

    // Base hinge angle: 0 on right (+X), PI on left (-X).
    let base_theta = t * PI;

    // Conical corner twist: when flipping, the dragged corner leads slightly behind/ahead.
    let v_centered = v - 0.5;
    let lift = sin(base_theta) * curl_strength;
    let corner_twist = drag_bias * v_centered * u * lift * 0.42;

    // Subtle cylindrical curl wave along u so the middle of the page arches naturally.
    let bend = u * u * lift * 0.65;
    let theta = clamp(base_theta - bend + corner_twist, 0.0, PI);

    let radius = u * page_w;
    let x = cos(theta) * radius;
    var y = base_y + sin(theta) * radius;

    // Resting book gutter curve: pages bow softly upward out of the spine crevice.
    let resting_arch = sin(clamp(u, 0.0, 1.0) * PI * 0.92) * arch_h * (1.0 - lift * 0.6);
    y += resting_arch;

    // Extra billowing lift on turning sheet so it clears the stack cleanly with zero z-fighting.
    y += lift * (0.015 + 0.045 * u * (1.0 - u));

    // Tiny longitudinal curl ripple along z proportional to lift.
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

    // One-sided finite differences stay safely inside the domain and avoid boundary flips.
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

    // For flat right page (t = 0): p_u ≈ (+1, 0, 0), p_v ≈ (0, 0, +1) -> cross(p_v, p_u) ≈ (0, +1, 0).
    let n = normalize(cross(p_v, p_u));

    var out: VertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(p, 1.0);
    out.world_pos = p;
    out.normal = n;
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_main(
    in: VertexOutput,
    @builtin(front_facing) is_front: bool,
) -> @location(0) vec4<f32> {
    var albedo: vec3<f32>;
    var n = normalize(in.normal);

    if is_front {
        albedo = textureSample(front_tex, page_sampler, in.uv).rgb;
    } else {
        // Mirror horizontally so the back face reads left-to-right when turned over to the left stack.
        let back_uv = vec2<f32>(1.0 - in.uv.x, in.uv.y);
        albedo = textureSample(back_tex, page_sampler, back_uv).rgb;
        n = -n;
    }

    albedo *= page.paper_tint.rgb;

    // Subtle ambient occlusion darkening in the center spine gutter.
    let gutter_ao = mix(1.0 - page.paper_tint.w, 1.0, smoothstep(0.0, 0.14, in.uv.x));
    let lift_factor = sin(clamp(page.curl.x, 0.0, 1.0) * PI) * page.curl.y;
    let ao = mix(gutter_ao, 1.0, lift_factor * 0.55);

    let l = normalize(scene.light_dir.xyz);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let h = normalize(l + v);

    let ndl = max(dot(n, l), 0.0);
    let ambient = scene.ambient_color.rgb * albedo * ao;
    let diffuse = scene.light_color.rgb * albedo * ndl * ao * 0.90;
    let spec = scene.light_color.rgb * pow(max(dot(n, h), 0.0), 36.0) * 0.05 * (0.4 + lift_factor * 0.6);

    return vec4<f32>(ambient + diffuse + spec, 1.0);
}
