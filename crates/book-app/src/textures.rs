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
