// Depth-only shadow pass vertex shader for curved and turning book pages.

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
    dims: vec4<f32>,
    curl: vec4<f32>,
    paper_tint: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> scene: SceneUniform;

@group(1) @binding(0)
var<uniform> page: PageUniform;

struct VertexInput {
    @location(0) uv: vec2<f32>,
};

const PI: f32 = 3.14159265;

fn resting_arch(u: f32, arch_h: f32) -> f32 {
    let s = clamp(u, 0.0, 1.0);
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
fn vs_main(in: VertexInput) -> @builtin(position) vec4<f32> {
    let p = curl_position(in.uv.x, in.uv.y);
    return scene.light_view_proj * vec4<f32>(p, 1.0);
}
