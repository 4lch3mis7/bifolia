use std::sync::{Mutex, Once, OnceLock};

use cosmic_text::{
    Align, Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent,
    Weight, Wrap,
};
use image::RgbaImage;

const EX_LIBRIS_EMBLEM_PNG: &[u8] = include_bytes!("../../../assets/ex-libris-emblem.png");
const ENDPAPER_JPG: &[u8] = include_bytes!("../../../assets/endpaper.jpg");

fn embedded_endpaper() -> Option<&'static RgbaImage> {
    static ENDPAPER: OnceLock<Option<RgbaImage>> = OnceLock::new();
    ENDPAPER
        .get_or_init(|| {
            match image::load_from_memory_with_format(ENDPAPER_JPG, image::ImageFormat::Jpeg) {
                Ok(img) => Some(img.to_rgba8()),
                Err(err) => {
                    log::warn!("failed to decode embedded botanical endpaper: {err}");
                    None
                }
            }
        })
        .as_ref()
}

/// Bundled Noto Serif Devanagari Regular font (SIL OFL 1.1) shared by `cosmic-text`
/// and `egui` so Devanagari mottos, titles, and bookmarks always render out of the box.
pub const DEVANAGARI_FONT_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/NotoSerifDevanagari-Regular.ttf");

fn embedded_emblem_cropped() -> Option<&'static RgbaImage> {
    static EMBLEM: OnceLock<Option<RgbaImage>> = OnceLock::new();
    EMBLEM
        .get_or_init(|| {
            let decoded = match image::load_from_memory_with_format(
                EX_LIBRIS_EMBLEM_PNG,
                image::ImageFormat::Png,
            ) {
                Ok(img) => img.to_rgba8(),
                Err(err) => {
                    log::warn!("failed to decode embedded ex-libris emblem: {err}");
                    return None;
                }
            };
            let (w, h) = decoded.dimensions();
            let mut min_x = w;
            let mut min_y = h;
            let mut max_x = 0u32;
            let mut max_y = 0u32;
            for (x, y, px) in decoded.enumerate_pixels() {
                // Trim empty transparent margins so the engraved artwork fills its frame evenly.
                if px[3] > 16 && (px[0] < 245 || px[1] < 245 || px[2] < 245) {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
            if max_x <= min_x || max_y <= min_y {
                return Some(decoded);
            }
            let crop_w = max_x - min_x + 1;
            let crop_h = max_y - min_y + 1;
            Some(image::imageops::crop_imm(&decoded, min_x, min_y, crop_w, crop_h).to_image())
        })
        .as_ref()
}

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
    let dark = [
        srgb_u8_to_f32(0x2A),
        srgb_u8_to_f32(0x1D),
        srgb_u8_to_f32(0x15),
    ]; // #2A1D15
    let rich = [
        srgb_u8_to_f32(0x3D),
        srgb_u8_to_f32(0x29),
        srgb_u8_to_f32(0x1D),
    ]; // #3D291D
    let pore_tint = [
        srgb_u8_to_f32(0x1B),
        srgb_u8_to_f32(0x12),
        srgb_u8_to_f32(0x0D),
    ];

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

/// Dynamic content rendered onto the inside-front-cover bookplate.
#[derive(Debug, Clone, Copy)]
pub struct BookplateData<'a> {
    pub heading: &'a str,
    pub subheading: &'a str,
    pub book_title: Option<&'a str>,
    pub show_book_title: bool,
}

impl Default for BookplateData<'_> {
    fn default() -> Self {
        Self {
            heading: "सा विद्या या विमुक्तये",
            subheading: "Knowledge is that which liberates.",
            book_title: None,
            show_book_title: true,
        }
    }
}

/// Build the fine-press William Morris botanical endpaper texture (`width × height`) in sRGB
/// from the embedded `assets/endpaper.jpg`, with subtle turn-in vignetting, spine-gutter AO,
/// matte rag-paper fiber grain, and an optional physically mounted bookplate card.
pub fn generate_endpaper_texture(
    width: u32,
    height: u32,
    bookplate: Option<&BookplateData<'_>>,
) -> RgbaImage {
    let w = width.max(64);
    let h = height.max(64);
    let mut img = match embedded_endpaper() {
        Some(src) => resize_cover(src, w, h),
        None => RgbaImage::from_pixel(w, h, image::Rgba([0x32, 0x29, 0x21, 255])),
    };

    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;
    let spine_on_right = bookplate.is_some();

    for y in 0..h {
        let v = y as f32 * inv_h;
        for x in 0..w {
            let u = x as f32 * inv_w;

            // Fine matte laid rag-paper fiber grain kept delicate to preserve print colors.
            let fiber_h = periodic_noise(u, v, 96, 180, 311) - 0.5;
            let fiber_v = periodic_noise(u, v, 160, 88, 419) - 0.5;
            let fiber_fine = periodic_noise(u, v, 220, 220, 521) - 0.5;
            let grain = (fiber_h * 0.40 + fiber_v * 0.35 + fiber_fine * 0.25) * 0.020;

            // Gentle turn-in vignette so the botanical print keeps its true midtone values.
            let edge_u = smoothstep(0.0, 0.12, u) * smoothstep(0.0, 0.12, 1.0 - u);
            let edge_v = smoothstep(0.0, 0.10, v) * smoothstep(0.0, 0.10, 1.0 - v);
            let radial_dx = (u - 0.5) * 2.0;
            let radial_dy = (v - 0.48) * 2.0;
            let radial = (radial_dx * radial_dx + radial_dy * radial_dy).sqrt();
            let corner_vig = 1.0 - smoothstep(0.68, 1.48, radial) * 0.08;
            let turn_in_ao = (0.90 + 0.10 * edge_u * edge_v) * corner_vig;

            // Light inner spine darkening (the page shader applies the main physical gutter AO).
            let dist_from_spine = if spine_on_right { 1.0 - u } else { u };
            let spine_ao = 0.84 + 0.16 * smoothstep(0.0, 0.18, dist_from_spine);
            let shade = turn_in_ao * spine_ao;

            let px = img.get_pixel_mut(x, y);
            for c in 0..3 {
                let val = (px[c] as f32 / 255.0 + grain) * shade;
                px[c] = (val.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            px[3] = 255;
        }
    }

    if let Some(plate) = bookplate {
        draw_ex_libris_bookplate(&mut img, plate);
    }

    img
}

/// Center-crop and resize `src` to `(dst_w, dst_h)` without distortion.
fn resize_cover(src: &RgbaImage, dst_w: u32, dst_h: u32) -> RgbaImage {
    let (sw, sh) = src.dimensions();
    if sw == 0 || sh == 0 {
        return RgbaImage::new(dst_w, dst_h);
    }
    let src_aspect = sw as f32 / sh as f32;
    let dst_aspect = dst_w as f32 / dst_h as f32;
    let (crop_x, crop_y, crop_w, crop_h) = if src_aspect > dst_aspect {
        let cw = (sh as f32 * dst_aspect).round().max(1.0) as u32;
        ((sw.saturating_sub(cw)) / 2, 0, cw.min(sw), sh)
    } else {
        let ch = (sw as f32 / dst_aspect).round().max(1.0) as u32;
        (0, (sh.saturating_sub(ch)) / 2, sw, ch.min(sh))
    };
    let cropped = image::imageops::crop_imm(src, crop_x, crop_y, crop_w, crop_h).to_image();
    image::imageops::resize(&cropped, dst_w, dst_h, image::imageops::Lanczos3)
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn draw_ex_libris_bookplate(img: &mut RgbaImage, plate: &BookplateData<'_>) {
    let (w, h) = img.dimensions();
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.46;
    let card_w = w as f32 * 0.62;
    let card_h = h as f32 * 0.36;
    let x0 = (cx - card_w * 0.5).round() as i32;
    let x1 = (cx + card_w * 0.5).round() as i32;
    let y0 = (cy - card_h * 0.5).round() as i32;
    let y1 = (cy + card_h * 0.5).round() as i32;

    // Delicate 1–2px soft contact shadow so the card looks physically glued to the endpaper.
    let shadow_pad = 5i32;
    for y in (y0 - 2).max(0)..(y1 + shadow_pad + 2).min(h as i32) {
        for x in (x0 - 2).max(0)..(x1 + shadow_pad + 2).min(w as i32) {
            let sx = x as f32 - 1.5;
            let sy = y as f32 - 2.0;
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

    // Aged cream cotton-rag card body (#EDE0C4) with fine laid grain, subtle edge patina,
    // and faint 1–2px paper-thickness bevel catching upper-left lamp light.
    let card_base = [237.0_f32, 224.0, 196.0];
    let cy0 = y0.max(0);
    let cy1 = y1.min(h as i32);
    let cx0 = x0.max(0);
    let cx1 = x1.min(w as i32);
    for y in cy0..cy1 {
        let v = y as f32 / h as f32;
        for x in cx0..cx1 {
            let u = x as f32 / w as f32;
            let laid = (periodic_noise(u, v, 70, 180, 509) - 0.5) * 5.0
                + (periodic_noise(u, v, 140, 90, 617) - 0.5) * 3.5;

            let dist_l = (x - cx0) as f32;
            let dist_t = (y - cy0) as f32;
            let dist_r = (cx1 - 1 - x) as f32;
            let dist_b = (cy1 - 1 - y) as f32;
            let edge_min = dist_l.min(dist_r).min(dist_t).min(dist_b);
            let patina = (1.0 - smoothstep(0.0, 18.0, edge_min)) * 8.0;

            let mut bevel = 0.0_f32;
            if dist_t < 1.5 || dist_l < 1.5 {
                bevel += 10.0;
            }
            if dist_b < 1.5 || dist_r < 1.5 {
                bevel -= 24.0;
            } else if dist_b < 2.5 || dist_r < 2.5 {
                bevel -= 8.0;
            }

            let px = img.get_pixel_mut(x as u32, y as u32);
            px[0] = (card_base[0] + laid - patina + bevel).clamp(0.0, 255.0) as u8;
            px[1] = (card_base[1] + laid - patina * 1.15 + bevel).clamp(0.0, 255.0) as u8;
            px[2] = (card_base[2] + laid - patina * 1.35 + bevel).clamp(0.0, 255.0) as u8;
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

    // Minimalist top centered diamond ornament + thin divider line.
    let orn_y = y0 as f32 + card_h * 0.110;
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
    draw_diamond(img, cx, orn_y + 1.0, 8.0, border_dark);
    draw_diamond(img, cx, orn_y + 1.0, 4.0, border_gold);

    // Subtle horizontal hairline divider with a tiny centered diamond/dot ornament.
    let rule_y = (y0 as f32 + card_h * 0.335) as i32;
    draw_filled_rect(
        img,
        (cx - card_w * 0.28) as i32,
        rule_y,
        (cx - 10.0) as i32,
        rule_y + 1,
        border_gold,
    );
    draw_filled_rect(
        img,
        (cx + 10.0) as i32,
        rule_y,
        (cx + card_w * 0.28) as i32,
        rule_y + 1,
        border_gold,
    );
    draw_diamond(img, cx, rule_y as f32 + 0.5, 4.2, border_dark);
    draw_diamond(img, cx, rule_y as f32 + 0.5, 1.8, border_gold);

    // Embedded engraved emblem resized cleanly with ~12% margin & multiply-blended
    // onto the warm cream rag paper at ~85% ink opacity so it looks letterpress-printed.
    let emblem_top = y0 as f32 + card_h * 0.575;
    let emblem_bottom = y0 as f32 + card_h * 0.875;
    let inner_pad_x = card_w * 0.11;
    let text_left = x0 as f32 + inner_pad_x;
    let text_max_w = (card_w - inner_pad_x * 2.0).max(40.0);
    draw_ex_libris_emblem(img, cx, text_max_w, emblem_top, emblem_bottom, 0.85);

    // Darkest crisp espresso ink (#1E1610) for the hero book title.
    let hero_ink = [0x1E_u8, 0x16, 0x10];

    render_bookplate_text(
        img,
        plate,
        text_left,
        text_max_w,
        orn_y + 18.0,
        rule_y as f32 - 10.0,
        rule_y as f32 + 18.0,
        emblem_top - 6.0,
        emblem_bottom + 2.0,
        y1 as f32 - 18.0,
        card_h,
        hero_ink,
    );
}

/// Resize the cropped embedded emblem preserving aspect ratio (with ~12% margin)
/// and multiply-blend it onto the cream rag-paper bookplate at `opacity`.
fn draw_ex_libris_emblem(
    img: &mut RgbaImage,
    cx: f32,
    max_w: f32,
    top_y: f32,
    bottom_y: f32,
    opacity: f32,
) {
    let Some(src) = embedded_emblem_cropped() else {
        return;
    };
    let box_h = (bottom_y - top_y).max(16.0);
    // Reserve ~12% breathing margin inside the allocated box.
    let avail_w = (max_w * 0.88).max(16.0);
    let avail_h = (box_h * 0.88).max(16.0);
    let (sw, sh) = (src.width() as f32, src.height() as f32);
    if sw <= 0.0 || sh <= 0.0 {
        return;
    }
    let scale = (avail_w / sw).min(avail_h / sh);
    let dst_w = (sw * scale).round().max(1.0) as u32;
    let dst_h = (sh * scale).round().max(1.0) as u32;
    let resized = image::imageops::resize(src, dst_w, dst_h, image::imageops::Lanczos3);

    let ox = (cx - dst_w as f32 * 0.5).round() as i32;
    let oy = (top_y + (box_h - dst_h as f32) * 0.5).round() as i32;
    let (img_w, img_h) = img.dimensions();

    for py in 0..dst_h {
        let dy = oy + py as i32;
        if dy < 0 || dy >= img_h as i32 {
            continue;
        }
        for px in 0..dst_w {
            let dx = ox + px as i32;
            if dx < 0 || dx >= img_w as i32 {
                continue;
            }
            let s = resized.get_pixel(px, py);
            let eff_a = (s[3] as f32 / 255.0 * opacity).clamp(0.0, 1.0);
            if eff_a <= 0.002 {
                continue;
            }
            // Multiply-blend dark engraved ink directly into the warm cream rag-paper texture
            // so transparent pixels and bright interior fills vanish seamlessly.
            let dst = img.get_pixel_mut(dx as u32, dy as u32);
            for c in 0..3 {
                let ink = s[c] as f32 / 255.0;
                let mult = 1.0 - eff_a + ink * eff_a;
                dst[c] = (dst[c] as f32 * mult).round().clamp(0.0, 255.0) as u8;
            }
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
            img.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([color[0], color[1], color[2], 255]),
            );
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

struct BookplateTextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
}

fn text_engine() -> &'static Mutex<BookplateTextEngine> {
    static ENGINE: OnceLock<Mutex<BookplateTextEngine>> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut font_system = FontSystem::new();
        // Always register the bundled Noto Serif Devanagari font alongside system fonts.
        font_system
            .db_mut()
            .load_font_data(DEVANAGARI_FONT_BYTES.to_vec());
        Mutex::new(BookplateTextEngine {
            font_system,
            swash_cache: SwashCache::new(),
        })
    })
}

/// Strip `.pdf` (or any trailing file extension without whitespace) from the bookplate title.
pub fn clean_bookplate_title(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut base = trimmed;
    if base.len() >= 4 && base.as_bytes()[base.len() - 4..].eq_ignore_ascii_case(b".pdf") {
        base = base[..base.len() - 4].trim();
    } else if let Some(dot) = base.rfind('.') {
        let ext = &base[dot + 1..];
        let stem = &base[..dot];
        if !stem.is_empty()
            && (1..=5).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && !stem.ends_with(char::is_whitespace)
        {
            base = stem.trim();
        }
    }
    if base.is_empty() {
        "Personal Library".to_string()
    } else {
        base.to_string()
    }
}

fn contains_devanagari(s: &str) -> bool {
    s.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c))
}

fn preferred_devanagari_family(font_system: &FontSystem) -> Option<&'static str> {
    let has_family = |target: &str| {
        font_system.db().faces().any(|f| {
            f.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(target))
        })
    };
    if has_family("Noto Serif Devanagari") {
        Some("Noto Serif Devanagari")
    } else if has_family("Noto Sans Devanagari") {
        Some("Noto Sans Devanagari")
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn render_bookplate_text(
    img: &mut RgbaImage,
    plate: &BookplateData<'_>,
    left_x: f32,
    max_w: f32,
    motto_top_y: f32,
    motto_bottom_y: f32,
    title_top_y: f32,
    title_bottom_y: f32,
    colophon_top_y: f32,
    colophon_bottom_y: f32,
    card_h: f32,
    ink_rgb: [u8; 3],
) {
    let Ok(mut engine) = text_engine().lock() else {
        return;
    };
    let BookplateTextEngine {
        font_system,
        swash_cache,
    } = &mut *engine;

    let mut saw_missing = false;
    let mut checked_devanagari = false;

    // 1. Quiet epigraph: Top Motto (~65% of hero title size, regular weight, #3E3024)
    //    + italic translation (~73% of motto size, muted sepia #5E4C3B).
    let heading_clean = plate.heading.trim();
    let subheading_clean = plate.subheading.trim();
    let motto_area_h = (motto_bottom_y - motto_top_y).max(24.0);
    let dev_family = if contains_devanagari(heading_clean) {
        preferred_devanagari_family(font_system)
    } else {
        None
    };

    let title_base_px = (card_h * 0.096).max(16.0);
    let heading_base_px = (title_base_px * 0.65).max(11.0);
    let heading_min_px = (heading_base_px * 0.72).max(9.5);
    let heading_alloc_h = if subheading_clean.is_empty() {
        motto_area_h
    } else {
        motto_area_h * 0.56
    };
    let heading_buf = if !heading_clean.is_empty() {
        checked_devanagari |= contains_devanagari(heading_clean);
        let attrs = Attrs::new()
            .family(dev_family.map_or(Family::Serif, Family::Name))
            .weight(Weight::NORMAL);
        Some(shape_fitted_buffer(
            font_system,
            heading_clean,
            &attrs,
            max_w,
            heading_alloc_h,
            heading_base_px,
            heading_min_px,
            1.30,
        ))
    } else {
        None
    };

    let heading_actual_px = heading_buf
        .as_ref()
        .map_or(heading_base_px, |b| b.metrics().font_size);
    let sub_buf = if !subheading_clean.is_empty() {
        checked_devanagari |= contains_devanagari(subheading_clean);
        let sub_dev_fam = if contains_devanagari(subheading_clean) {
            preferred_devanagari_family(font_system)
        } else {
            None
        };
        let sub_px = (heading_actual_px * 0.73).max(9.0);
        let sub_attrs = Attrs::new()
            .family(sub_dev_fam.map_or(Family::Serif, Family::Name))
            .style(Style::Italic)
            .weight(Weight::NORMAL);
        Some(shape_fitted_buffer(
            font_system,
            subheading_clean,
            &sub_attrs,
            max_w,
            (motto_area_h - heading_alloc_h).max(12.0),
            sub_px,
            (sub_px * 0.80).max(8.0),
            1.22,
        ))
    } else {
        None
    };

    let h_content = heading_buf.as_ref().map_or(0.0, buffer_content_height);
    let s_content = sub_buf.as_ref().map_or(0.0, buffer_content_height);
    let motto_gap = if heading_buf.is_some() && sub_buf.is_some() {
        5.0
    } else {
        0.0
    };
    let mut motto_y =
        motto_top_y + (motto_area_h - (h_content + motto_gap + s_content)).max(0.0) * 0.5;
    if let Some(ref hb) = heading_buf {
        // Warmer dark sepia (#3E3024) so the motto stays quieter than the hero book title.
        saw_missing |= draw_buffer_at_top(
            img,
            font_system,
            swash_cache,
            hb,
            left_x,
            motto_y,
            [0x3E, 0x30, 0x24],
        );
        motto_y += h_content + motto_gap;
    }
    if let Some(ref sb) = sub_buf {
        // Softer muted sepia (#5E4C3B) for the italic translation subtitle.
        saw_missing |= draw_buffer_at_top(
            img,
            font_system,
            swash_cache,
            sb,
            left_x,
            motto_y,
            [0x5E, 0x4C, 0x3B],
        );
    }

    // 2. Hero Book Title below the divider (~1.5x motto size, darkest espresso ink #1E1610).
    if plate.show_book_title
        && let Some(raw_title) = plate.book_title
    {
        let title_str = clean_bookplate_title(raw_title);
        if !title_str.is_empty() {
            checked_devanagari |= contains_devanagari(&title_str);
            let title_dev_fam = if contains_devanagari(&title_str) {
                preferred_devanagari_family(font_system)
            } else {
                None
            };
            let title_h = (title_bottom_y - title_top_y).max(20.0);
            let title_attrs = Attrs::new()
                .family(title_dev_fam.map_or(Family::Serif, Family::Name))
                .weight(Weight::NORMAL);
            let title_buf = shape_fitted_buffer(
                font_system,
                &title_str,
                &title_attrs,
                max_w,
                title_h,
                title_base_px,
                (card_h * 0.050).max(10.5),
                1.28,
            );
            saw_missing |= draw_buffer_centered(
                img,
                font_system,
                swash_cache,
                &title_buf,
                left_x,
                title_top_y,
                title_h,
                ink_rgb,
            );
        }
    }

    if saw_missing && checked_devanagari {
        static WARNED_NO_DEVANAGARI: Once = Once::new();
        WARNED_NO_DEVANAGARI.call_once(|| {
            log::warn!(
                "no Devanagari font found on system for Bifolia bookplate; \
                 install Noto Serif Devanagari or Noto Sans Devanagari for shaped rendering"
            );
        });
    }

    // 3. Understated "BIFOLIA" colophon micro-label tucked near the bottom card border.
    let col_h = (colophon_bottom_y - colophon_top_y).max(10.0);
    let col_px = (card_h * 0.026).max(8.0);
    let col_attrs = Attrs::new().family(Family::Serif).weight(Weight::NORMAL);
    let col_buf = shape_fitted_buffer(
        font_system,
        "B  I  F  O  L  I  A",
        &col_attrs,
        max_w,
        col_h,
        col_px,
        col_px,
        1.1,
    );
    draw_buffer_centered(
        img,
        font_system,
        swash_cache,
        &col_buf,
        left_x,
        colophon_top_y,
        col_h,
        [0x6E, 0x56, 0x3E],
    );
}

#[allow(clippy::too_many_arguments)]
fn shape_fitted_buffer(
    font_system: &mut FontSystem,
    text: &str,
    attrs: &Attrs<'_>,
    max_w: f32,
    max_h: f32,
    base_px: f32,
    min_px: f32,
    line_factor: f32,
) -> Buffer {
    let mut size_px = base_px;
    loop {
        let line_h = size_px * line_factor;
        let mut buf = Buffer::new(font_system, Metrics::new(size_px, line_h));
        buf.set_wrap(Wrap::WordOrGlyph);
        buf.set_size(Some(max_w), None);
        buf.set_text(text, attrs, Shaping::Advanced, Some(Align::Center));
        buf.shape_until_scroll(font_system, false);

        let total_h = buf.layout_runs().count() as f32 * line_h;
        if total_h <= max_h || size_px <= min_px + 0.5 {
            return buf;
        }
        size_px = (size_px - 1.5).max(min_px);
    }
}

fn buffer_content_height(buffer: &Buffer) -> f32 {
    buffer.layout_runs().count() as f32 * buffer.metrics().line_height
}

/// Composite a shaped `cosmic_text::Buffer` vertically centered inside `[top_y, top_y + avail_h]`.
/// Returns `true` if any shaped glyph resolved to `.notdef` (glyph_id == 0).
#[allow(clippy::too_many_arguments)]
fn draw_buffer_centered(
    img: &mut RgbaImage,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    buffer: &Buffer,
    left_x: f32,
    top_y: f32,
    avail_h: f32,
    ink_rgb: [u8; 3],
) -> bool {
    let content_h = buffer_content_height(buffer);
    if content_h <= 0.0 {
        return false;
    }
    let origin_y = top_y + (avail_h - content_h) * 0.5;
    draw_buffer_at_top(
        img,
        font_system,
        swash_cache,
        buffer,
        left_x,
        origin_y,
        ink_rgb,
    )
}

fn draw_buffer_at_top(
    img: &mut RgbaImage,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    buffer: &Buffer,
    left_x: f32,
    origin_y: f32,
    ink_rgb: [u8; 3],
) -> bool {
    let (img_w, img_h) = img.dimensions();
    let mut saw_missing = false;

    for run in buffer.layout_runs() {
        let baseline_y = origin_y + run.line_y;
        for glyph in run.glyphs {
            if glyph.glyph_id == 0 {
                saw_missing = true;
            }
            let physical = glyph.physical((left_x, baseline_y), 1.0);
            let Some(swash_img) = swash_cache.get_image(font_system, physical.cache_key) else {
                continue;
            };
            let gx0 = physical.x + swash_img.placement.left;
            let gy0 = physical.y - swash_img.placement.top;
            let gw = swash_img.placement.width as usize;
            let gh = swash_img.placement.height as usize;

            match swash_img.content {
                SwashContent::Mask => {
                    for py in 0..gh {
                        let dst_y = gy0 + py as i32;
                        if dst_y < 0 || dst_y >= img_h as i32 {
                            continue;
                        }
                        for px in 0..gw {
                            let dst_x = gx0 + px as i32;
                            if dst_x < 0 || dst_x >= img_w as i32 {
                                continue;
                            }
                            let cov = swash_img.data[py * gw + px] as f32 / 255.0;
                            if cov > 0.001 {
                                blend_pixel(img, dst_x as u32, dst_y as u32, ink_rgb, cov);
                            }
                        }
                    }
                }
                SwashContent::SubpixelMask => {
                    for py in 0..gh {
                        let dst_y = gy0 + py as i32;
                        if dst_y < 0 || dst_y >= img_h as i32 {
                            continue;
                        }
                        for px in 0..gw {
                            let dst_x = gx0 + px as i32;
                            if dst_x < 0 || dst_x >= img_w as i32 {
                                continue;
                            }
                            let idx = (py * gw + px) * 3;
                            let cov = (swash_img.data[idx] as f32
                                + swash_img.data[idx + 1] as f32
                                + swash_img.data[idx + 2] as f32)
                                / (3.0 * 255.0);
                            if cov > 0.001 {
                                blend_pixel(img, dst_x as u32, dst_y as u32, ink_rgb, cov);
                            }
                        }
                    }
                }
                SwashContent::Color => {
                    for py in 0..gh {
                        let dst_y = gy0 + py as i32;
                        if dst_y < 0 || dst_y >= img_h as i32 {
                            continue;
                        }
                        for px in 0..gw {
                            let dst_x = gx0 + px as i32;
                            if dst_x < 0 || dst_x >= img_w as i32 {
                                continue;
                            }
                            let idx = (py * gw + px) * 4;
                            let a = swash_img.data[idx + 3] as f32 / 255.0;
                            if a > 0.001 {
                                let col = [
                                    swash_img.data[idx],
                                    swash_img.data[idx + 1],
                                    swash_img.data[idx + 2],
                                ];
                                blend_pixel(img, dst_x as u32, dst_y as u32, col, a);
                            }
                        }
                    }
                }
            }
        }
    }

    saw_missing
}

#[inline]
fn blend_pixel(img: &mut RgbaImage, x: u32, y: u32, rgb: [u8; 3], alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    let px = img.get_pixel_mut(x, y);
    for c in 0..3 {
        px[c] = (px[c] as f32 * (1.0 - a) + rgb[c] as f32 * a).round() as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_bookplate_title_strips_extensions_safely() {
        assert_eq!(clean_bookplate_title("संगीत-विशारद.pdf"), "संगीत-विशारद");
        assert_eq!(clean_bookplate_title("संगीत"), "संगीत");
        assert_eq!(clean_bookplate_title("My Book.PDF"), "My Book");
        assert_eq!(clean_bookplate_title("notes.epub"), "notes");
        assert_eq!(
            clean_bookplate_title("Dr. Smith Vol. 2"),
            "Dr. Smith Vol. 2"
        );
        assert_eq!(clean_bookplate_title("   .pdf  "), "Personal Library");
        assert_eq!(clean_bookplate_title(""), "Personal Library");
    }

    #[test]
    fn bookplate_renders_devanagari_title_without_panic() {
        let plate = BookplateData {
            heading: "सा विद्या या विमुक्तये",
            subheading: "Knowledge is that which liberates.",
            book_title: Some("संगीत-विशारद.pdf"),
            show_book_title: true,
        };
        let img = generate_endpaper_texture(512, 680, Some(&plate));
        assert_eq!(img.dimensions(), (512, 680));
        // Confirm dark espresso ink pixels were drawn in the motto + title regions.
        let mut dark_pixels = 0usize;
        for y in 230..390 {
            for x in 140..370 {
                let p = img.get_pixel(x, y);
                if p[0] < 100 && p[1] < 90 && p[2] < 80 {
                    dark_pixels += 1;
                }
            }
        }
        assert!(
            dark_pixels > 50,
            "expected shaped bookplate ink pixels, got {dark_pixels}"
        );
    }

    #[test]
    fn endpaper_decodes_embedded_botanical_jpeg() {
        let src = embedded_endpaper().expect("assets/endpaper.jpg should decode");
        assert!(src.width() >= 512 && src.height() >= 512);
        let img = generate_endpaper_texture(512, 680, None);
        assert_eq!(img.dimensions(), (512, 680));
        // Confirm real botanical luminance variance (not a solid fallback fill).
        let (mut min_l, mut max_l) = (255u8, 0u8);
        for px in img.pixels() {
            let l = ((px[0] as u16 + px[1] as u16 + px[2] as u16) / 3) as u8;
            min_l = min_l.min(l);
            max_l = max_l.max(l);
        }
        assert!(
            max_l - min_l > 40,
            "expected botanical endpaper contrast, got {min_l}..={max_l}"
        );
    }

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
