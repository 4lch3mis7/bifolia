use image::RgbaImage;

/// Seamless `1024 × 1024` PBR texture set for the horizontal dark walnut desk,
/// generated once on startup on the CPU with zero external assets.
pub struct WalnutTextures {
    pub albedo: RgbaImage,
    pub normal: RgbaImage,
    pub roughness: RgbaImage,
}

pub const WALNUT_TEX_SIZE: u32 = 1024;

/// Convert an sRGB channel in `0..=255` to linear float `0.0..=1.0`.
#[inline]
fn srgb_u8_to_f32(v: u8) -> f32 {
    v as f32 / 255.0
}

#[inline]
fn tile_hash(ix: i32, iy: i32, px: i32, py: i32, seed: u32) -> f32 {
    let x = ix.rem_euclid(px) as u32;
    let y = iy.rem_euclid(py) as u32;
    let mut h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263))
        .wrapping_add(seed.wrapping_mul(1_442_695_041));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00FF_FFFF) as f32 / 16_777_215.0
}

/// Smooth periodic 2D value noise repeating every `(period_x, period_y)` cells.
fn periodic_noise(u: f32, v: f32, period_x: i32, period_y: i32, seed: u32) -> f32 {
    let x = u * period_x as f32;
    let y = v * period_y as f32;
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);

    let n00 = tile_hash(ix, iy, period_x, period_y, seed);
    let n10 = tile_hash(ix + 1, iy, period_x, period_y, seed);
    let n01 = tile_hash(ix, iy + 1, period_x, period_y, seed);
    let n11 = tile_hash(ix + 1, iy + 1, period_x, period_y, seed);

    let nx0 = n00 + (n10 - n00) * sx;
    let nx1 = n01 + (n11 - n01) * sx;
    nx0 + (nx1 - nx0) * sy
}

fn periodic_fbm(u: f32, v: f32, base_px: i32, base_py: i32, seed: u32) -> f32 {
    let mut val = 0.0;
    let mut amp = 0.5;
    let mut px = base_px;
    let mut py = base_py;
    for oct in 0..4u32 {
        val += amp * periodic_noise(u, v, px, py, seed + oct * 31);
        px *= 2;
        py *= 2;
        amp *= 0.5;
    }
    val
}

/// Generate a seamless `1024 × 1024` dark espresso-walnut albedo, normal, and roughness map.
///
/// Grain runs strictly **horizontally** (along `u` / world X-axis), transitioning smoothly
/// between `#2A1D15` and `#3D291D` with low contrast and muted `0.55..=0.70` roughness.
pub fn generate_walnut_textures(size: u32) -> WalnutTextures {
    let n = size.max(16) as usize;
    let mut height_buf = vec![0.0_f32; n * n];
    let mut albedo = RgbaImage::new(n as u32, n as u32);
    let mut normal = RgbaImage::new(n as u32, n as u32);
    let mut roughness = RgbaImage::new(n as u32, n as u32);

    // Base espresso-walnut endpoints in sRGB (texture format is Rgba8UnormSrgb).
    let dark = [srgb_u8_to_f32(0x2A), srgb_u8_to_f32(0x1D), srgb_u8_to_f32(0x15)]; // #2A1D15
    let rich = [srgb_u8_to_f32(0x3D), srgb_u8_to_f32(0x29), srgb_u8_to_f32(0x1D)]; // #3D291D
    let pore_tint = [srgb_u8_to_f32(0x1B), srgb_u8_to_f32(0x12), srgb_u8_to_f32(0x0D)];

    let inv_n = 1.0 / n as f32;
    let tau = std::f32::consts::TAU;

    for y in 0..n {
        let v = y as f32 * inv_n;
        for x in 0..n {
            let u = x as f32 * inv_n;

            // Gentle horizontal cathedral wave warped by periodic fBM (stretched along X).
            let warp_low = periodic_fbm(u, v, 2, 6, 7);
            let warp_fine = periodic_noise(u, v, 6, 18, 91);
            let ring_phase = (v * 9.0 + warp_low * 1.15 + warp_fine * 0.18) * tau;
            let ring = (ring_phase.sin() * 0.5 + 0.5).powf(1.25);

            // Secondary subtle harmonic bands running left-to-right.
            let band_phase = (v * 23.0 + warp_low * 0.65) * tau;
            let band = band_phase.sin() * 0.5 + 0.5;

            // Fine horizontal dark pore streaks (high X stretch, finer Y).
            let streak = periodic_noise(u, v, 10, 128, 173);
            let pore = ((0.30 - streak) / 0.30).clamp(0.0, 1.0).powf(1.8);

            // Subtle seamless broad variation across the plank surface.
            let macro_var = periodic_fbm(u, v, 2, 3, 211);
            let plank_tone = 0.94 + macro_var * 0.12;

            let grain_t = (ring * 0.68 + band * 0.22 + macro_var * 0.10).clamp(0.0, 1.0);
            let mut r = (dark[0] + (rich[0] - dark[0]) * grain_t) * plank_tone;
            let mut g = (dark[1] + (rich[1] - dark[1]) * grain_t) * plank_tone;
            let mut b = (dark[2] + (rich[2] - dark[2]) * grain_t) * plank_tone;

            // Darken subtly along fine horizontal wood pores.
            let p_mix = pore * 0.55;
            r = r * (1.0 - p_mix) + pore_tint[0] * p_mix;
            g = g * (1.0 - p_mix) + pore_tint[1] * p_mix;
            b = b * (1.0 - p_mix) + pore_tint[2] * p_mix;

            let h = (grain_t * 0.72 + (1.0 - pore) * 0.28).clamp(0.0, 1.0);
            height_buf[y * n + x] = h;

            albedo.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([
                    (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (b.clamp(0.0, 1.0) * 255.0).round() as u8,
                    255,
                ]),
            );

            // Tight, muted walnut roughness strictly inside [0.55, 0.70].
            let rough = 0.55 + (1.0 - grain_t) * 0.10 + pore * 0.05;
            let rough_u8 = (rough.clamp(0.55, 0.70) * 255.0).round() as u8;
            roughness.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([rough_u8, rough_u8, rough_u8, 255]),
            );
        }
    }

    // Derive seamless tangent-space normal map from the periodic heightfield.
    let strength = 1.6_f32;
    for y in 0..n {
        let ym = (y + n - 1) % n;
        let yp = (y + 1) % n;
        for x in 0..n {
            let xm = (x + n - 1) % n;
            let xp = (x + 1) % n;

            let dx = (height_buf[y * n + xp] - height_buf[y * n + xm]) * strength;
            let dz = (height_buf[yp * n + x] - height_buf[ym * n + x]) * strength;
            let inv_len = 1.0 / (dx * dx + dz * dz + 1.0).sqrt();
            let nx = -dx * inv_len;
            let ny = inv_len;
            let nz = -dz * inv_len;

            normal.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([
                    ((nx * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
                    ((nz * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
                    ((ny * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
                    255,
                ]),
            );
        }
    }

    WalnutTextures {
        albedo,
        normal,
        roughness,
    }
}

/// Generate a classic swirled **marbled endpaper** texture (`width × height`) in sRGB.
///
/// When `bookplate_title` is `Some(title)`, composites a framed cream **"Ex libris"**
/// bookplate card with decorative ornament and crisp serif typography centered on the sheet.
pub fn generate_endpaper_texture(
    width: u32,
    height: u32,
    bookplate_title: Option<&str>,
) -> RgbaImage {
    let w = width.max(64) as usize;
    let h = height.max(64) as usize;
    let mut img = RgbaImage::new(w as u32, h as u32);

    // Traditional marbled palette: warm olive, ochre, muted teal, cream, and dark veins.
    let olive = [0.365_f32, 0.388, 0.258]; // #5D6342
    let ochre = [0.729_f32, 0.545, 0.278]; // #BA8B47
    let teal = [0.243_f32, 0.384, 0.384]; // #3E6262
    let cream = [0.882_f32, 0.820, 0.698]; // #E1D1B2
    let vein = [0.169_f32, 0.129, 0.094]; // #2B2118

    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;

    for y in 0..h {
        let v = y as f32 * inv_h;
        for x in 0..w {
            let u = x as f32 * inv_w;

            // Multi-stage domain-warped fluid curl for classic combed/swirled marbling.
            let qx = periodic_fbm(u, v, 3, 4, 41) * 0.42;
            let qy = periodic_fbm(u + 0.37, v + 0.19, 3, 4, 83) * 0.42;
            let rx = periodic_fbm(u + qx, v + qy, 5, 6, 127) * 0.28;
            let ry = periodic_fbm(u + qx + 0.21, v + qy + 0.53, 5, 6, 167) * 0.28;

            let flow = (u * 2.4 + rx * 2.6 + (v * 9.0 + ry * 7.5).sin() * 0.18).sin() * 0.5 + 0.5;
            let swirl = (v * 4.0 + ry * 3.8 + qx * 2.2).cos() * 0.5 + 0.5;
            let band = (flow * 0.62 + swirl * 0.38).clamp(0.0, 1.0);

            // Blend smoothly across the four classic endpaper pigments.
            let mut col = if band < 0.32 {
                let t = band / 0.32;
                lerp_rgb(teal, olive, t)
            } else if band < 0.62 {
                let t = (band - 0.32) / 0.30;
                lerp_rgb(olive, ochre, t)
            } else {
                let t = (band - 0.62) / 0.38;
                lerp_rgb(ochre, cream, t)
            };

            // Fine dark combed veins tracing contour ridges.
            let ridge = ((flow * 16.0 + swirl * 10.0).sin()).abs();
            let vein_mask = (1.0 - ridge / 0.14).clamp(0.0, 1.0);
            col = lerp_rgb(col, vein, vein_mask * 0.38);

            // Subtle aged paper grain + soft border darkening where endpaper meets leather rim.
            let grain = (periodic_noise(u, v, 96, 128, 311) - 0.5) * 0.04;
            let edge_x = smoothstep(0.0, 0.06, u) * smoothstep(0.0, 0.06, 1.0 - u);
            let edge_y = smoothstep(0.0, 0.05, v) * smoothstep(0.0, 0.05, 1.0 - v);
            let rim_ao = 0.68 + 0.32 * edge_x * edge_y;

            img.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([
                    ((col[0] + grain) * rim_ao).clamp(0.0, 1.0).mul_add(255.0, 0.0) as u8,
                    ((col[1] + grain) * rim_ao).clamp(0.0, 1.0).mul_add(255.0, 0.0) as u8,
                    ((col[2] + grain) * rim_ao).clamp(0.0, 1.0).mul_add(255.0, 0.0) as u8,
                    255,
                ]),
            );
        }
    }

    if let Some(title) = bookplate_title {
        draw_ex_libris_bookplate(&mut img, title);
    }

    img
}

#[inline]
fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn draw_ex_libris_bookplate(img: &mut RgbaImage, title: &str) {
    let (w, h) = img.dimensions();
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.46;
    let card_w = w as f32 * 0.62;
    let card_h = h as f32 * 0.36;
    let x0 = (cx - card_w * 0.5).round() as i32;
    let x1 = (cx + card_w * 0.5).round() as i32;
    let y0 = (cy - card_h * 0.5).round() as i32;
    let y1 = (cy + card_h * 0.5).round() as i32;

    // Soft grounded drop shadow beneath the glued bookplate card.
    let shadow_pad = (card_w * 0.035) as i32;
    for y in (y0 - shadow_pad).max(0)..(y1 + shadow_pad + 6).min(h as i32) {
        for x in (x0 - shadow_pad).max(0)..(x1 + shadow_pad + 5).min(w as i32) {
            let sx = x as f32 - 3.0;
            let sy = y as f32 - 5.0;
            let dx = (x0 as f32 - sx).max(0.0).max(sx - x1 as f32);
            let dy = (y0 as f32 - sy).max(0.0).max(sy - y1 as f32);
            let dist = (dx * dx + dy * dy).sqrt();
            if dist < shadow_pad as f32 {
                let a = (1.0 - dist / shadow_pad as f32).powi(2) * 0.42;
                let px = img.get_pixel_mut(x as u32, y as u32);
                for c in 0..3 {
                    px[c] = (px[c] as f32 * (1.0 - a)).round() as u8;
                }
            }
        }
    }

    // Cream rag-paper card body (#EDE0C4).
    let card_base = [237.0_f32, 224.0, 196.0];
    for y in y0.max(0)..y1.min(h as i32) {
        for x in x0.max(0)..x1.min(w as i32) {
            let u = x as f32 / w as f32;
            let v = y as f32 / h as f32;
            let paper = (periodic_noise(u, v, 80, 100, 509) - 0.5) * 6.0;
            let px = img.get_pixel_mut(x as u32, y as u32);
            px[0] = (card_base[0] + paper).clamp(0.0, 255.0) as u8;
            px[1] = (card_base[1] + paper).clamp(0.0, 255.0) as u8;
            px[2] = (card_base[2] + paper).clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
    }

    // Double bronze-brown ornamental frame borders.
    let border_dark = [86u8, 60, 36];
    let border_gold = [148u8, 114, 64];
    draw_rect_outline(img, x0 + 10, y0 + 10, x1 - 10, y1 - 10, 3, border_dark);
    draw_rect_outline(img, x0 + 18, y0 + 18, x1 - 18, y1 - 18, 1, border_gold);

    // Corner diamonds.
    for (kx, ky) in [
        (x0 + 18, y0 + 18),
        (x1 - 18, y0 + 18),
        (x0 + 18, y1 - 18),
        (x1 - 18, y1 - 18),
    ] {
        draw_diamond(img, kx as f32, ky as f32, 6.5, border_dark);
    }

    // Minimalist centered fleuron / diamond ornament + thin divider line.
    let orn_y = y0 as f32 + card_h * 0.23;
    draw_filled_rect(
        img,
        (cx - card_w * 0.26) as i32,
        orn_y as i32,
        (cx - 20.0) as i32,
        (orn_y + 2.0) as i32,
        border_gold,
    );
    draw_filled_rect(
        img,
        (cx + 20.0) as i32,
        orn_y as i32,
        (cx + card_w * 0.26) as i32,
        (orn_y + 2.0) as i32,
        border_gold,
    );
    draw_diamond(img, cx, orn_y + 1.0, 9.0, border_dark);
    draw_diamond(img, cx, orn_y + 1.0, 4.5, border_gold);

    // Bottom divider rule.
    let rule_y = (y0 as f32 + card_h * 0.54) as i32;
    draw_filled_rect(
        img,
        (cx - card_w * 0.22) as i32,
        rule_y,
        (cx + card_w * 0.22) as i32,
        rule_y + 2,
        border_gold,
    );

    // Crisp serif typography using `ab_glyph` with system serif font discovery.
    if let Some((regular, bold)) = load_system_serif_fonts() {
        let heading_scale = card_h * 0.19;
        draw_centered_text(
            img,
            &bold,
            "Ex libris",
            cx,
            y0 as f32 + card_h * 0.43,
            heading_scale,
            [52, 36, 22],
        );

        let clean_title = title.trim();
        let display = if clean_title.is_empty() {
            "Personal Library"
        } else {
            clean_title
        };
        let title_scale = card_h * 0.088;
        let max_line_px = card_w * 0.78;
        let lines = wrap_text_lines(&regular, display, title_scale, max_line_px, 2);
        let start_y = y0 as f32 + card_h * 0.69;
        for (i, line) in lines.iter().enumerate() {
            draw_centered_text(
                img,
                &regular,
                line,
                cx,
                start_y + i as f32 * (title_scale * 1.28),
                title_scale,
                [68, 48, 32],
            );
        }
    }
}

fn draw_rect_outline(
    img: &mut RgbaImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    thickness: i32,
    color: [u8; 3],
) {
    draw_filled_rect(img, x0, y0, x1, y0 + thickness, color);
    draw_filled_rect(img, x0, y1 - thickness, x1, y1, color);
    draw_filled_rect(img, x0, y0, x0 + thickness, y1, color);
    draw_filled_rect(img, x1 - thickness, y0, x1, y1, color);
}

fn draw_filled_rect(img: &mut RgbaImage, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 3]) {
    let (w, h) = img.dimensions();
    for y in y0.max(0)..y1.min(h as i32) {
        for x in x0.max(0)..x1.min(w as i32) {
            img.put_pixel(x as u32, y as u32, image::Rgba([color[0], color[1], color[2], 255]));
        }
    }
}

fn draw_diamond(img: &mut RgbaImage, cx: f32, cy: f32, radius: f32, color: [u8; 3]) {
    let (w, h) = img.dimensions();
    let x0 = (cx - radius - 1.0).floor().max(0.0) as u32;
    let x1 = (cx + radius + 1.0).ceil().min((w - 1) as f32) as u32;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as u32;
    let y1 = (cy + radius + 1.0).ceil().min((h - 1) as f32) as u32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = (x as f32 - cx).abs() + (y as f32 - cy).abs();
            if d <= radius {
                let a = (radius - d + 0.5).clamp(0.0, 1.0);
                let px = img.get_pixel_mut(x, y);
                for c in 0..3 {
                    px[c] = (px[c] as f32 * (1.0 - a) + color[c] as f32 * a).round() as u8;
                }
            }
        }
    }
}

fn load_system_serif_fonts() -> Option<(ab_glyph::FontVec, ab_glyph::FontVec)> {
    let regular_candidates = [
        "/usr/share/fonts/noto/NotoSerif-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSerif.ttf",
        "/usr/share/fonts/liberation/LiberationSerif-Regular.ttf",
    ];
    let bold_candidates = [
        "/usr/share/fonts/noto/NotoSerif-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSerif-Bold.ttf",
        "/usr/share/fonts/liberation/LiberationSerif-Bold.ttf",
    ];
    let reg_bytes = regular_candidates.iter().find_map(|p| std::fs::read(p).ok())?;
    let bold_bytes = bold_candidates
        .iter()
        .find_map(|p| std::fs::read(p).ok())
        .unwrap_or_else(|| reg_bytes.clone());
    let reg = ab_glyph::FontVec::try_from_vec(reg_bytes).ok()?;
    let bold = ab_glyph::FontVec::try_from_vec(bold_bytes).ok()?;
    Some((reg, bold))
}

fn measure_text_width(font: &ab_glyph::FontVec, text: &str, scale_px: f32) -> f32 {
    use ab_glyph::{Font, ScaleFont};
    let scaled = font.as_scaled(scale_px);
    let mut width = 0.0_f32;
    let mut prev: Option<ab_glyph::GlyphId> = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            width += scaled.kern(p, gid);
        }
        width += scaled.h_advance(gid);
        prev = Some(gid);
    }
    width
}

fn wrap_text_lines(
    font: &ab_glyph::FontVec,
    text: &str,
    scale_px: f32,
    max_width: f32,
    max_lines: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if measure_text_width(font, &candidate, scale_px) <= max_width || current.is_empty() {
            current = candidate;
        } else {
            lines.push(current);
            if lines.len() >= max_lines {
                return lines;
            }
            current = word.to_string();
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    lines
}

fn draw_centered_text(
    img: &mut RgbaImage,
    font: &ab_glyph::FontVec,
    text: &str,
    cx: f32,
    baseline_y: f32,
    scale_px: f32,
    color: [u8; 3],
) {
    use ab_glyph::{Font, ScaleFont, point};
    let scaled = font.as_scaled(scale_px);
    let total_w = measure_text_width(font, text, scale_px);
    let mut pen_x = cx - total_w * 0.5;
    let mut prev: Option<ab_glyph::GlyphId> = None;
    let (w, h) = img.dimensions();

    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            pen_x += scaled.kern(p, gid);
        }
        let glyph = gid.with_scale_and_position(scale_px, point(pen_x, baseline_y));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px_x = bounds.min.x as i32 + gx as i32;
                let px_y = bounds.min.y as i32 + gy as i32;
                if px_x >= 0 && px_y >= 0 && px_x < w as i32 && px_y < h as i32 {
                    let px = img.get_pixel_mut(px_x as u32, px_y as u32);
                    let a = cov.clamp(0.0, 1.0);
                    for c in 0..3 {
                        px[c] = (px[c] as f32 * (1.0 - a) + color[c] as f32 * a).round() as u8;
                    }
                }
            });
        }
        pen_x += scaled.h_advance(gid);
        prev = Some(gid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walnut_generator_produces_matching_muted_roughness() {
        let tex = generate_walnut_textures(64);
        assert_eq!(tex.albedo.dimensions(), (64, 64));
        assert_eq!(tex.normal.dimensions(), (64, 64));
        assert_eq!(tex.roughness.dimensions(), (64, 64));

        for px in tex.roughness.pixels() {
            let r = px[0] as f32 / 255.0;
            assert!((0.54..=0.71).contains(&r), "unexpected roughness {r}");
        }
    }
}
