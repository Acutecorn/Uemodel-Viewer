//! Decodes the pixel formats of cooked Unreal textures to RGBA8.
//! Block compression is done by the `bcdec_rs` crate.

use anyhow::{bail, ensure, Result};

/// Decode the top mip. `format` is the engine's name, such as `PF_DXT1`.
pub fn to_rgba(format: &str, width: usize, height: usize, data: &[u8]) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0 && width.saturating_mul(height) <= 1 << 28, "unreasonable texture size {width}x{height}");
    let mut out = vec![255u8; width * height * 4];
    match format {
        "PF_B8G8R8A8" => {
            ensure!(data.len() >= width * height * 4, "texture data is too short");
            for (o, p) in out.chunks_exact_mut(4).zip(data.chunks_exact(4)) {
                o.copy_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        "PF_B8G8R8X8" => {
            ensure!(data.len() >= width * height * 4, "texture data is too short");
            for (o, p) in out.chunks_exact_mut(4).zip(data.chunks_exact(4)) {
                o.copy_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        "PF_R8G8B8A8" => {
            ensure!(data.len() >= width * height * 4, "texture data is too short");
            out.copy_from_slice(&data[..width * height * 4]);
        }
        "PF_R8G8" => {
            ensure!(data.len() >= width * height * 2, "texture data is too short");
            for (o, p) in out.chunks_exact_mut(4).zip(data.chunks_exact(2)) {
                o.copy_from_slice(&[p[0], p[1], 0, 255]);
            }
        }
        "PF_R10G10B10A2" => {
            ensure!(data.len() >= width * height * 4, "texture data is too short");
            for (o, p) in out.chunks_exact_mut(4).zip(data.chunks_exact(4)) {
                let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                let ten = |bits: u32| ((bits * 255 + 511) / 1023) as u8;
                let two = |bits: u32| (bits * 85) as u8;
                o.copy_from_slice(&[ten(v & 0x3ff), ten((v >> 10) & 0x3ff), ten((v >> 20) & 0x3ff), two(v >> 30)]);
            }
        }
        "PF_R16G16B16A16_FLOAT" => {
            ensure!(data.len() >= width * height * 8, "texture data is too short");
            let to_byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            for (o, p) in out.chunks_exact_mut(4).zip(data.chunks_exact(8)) {
                let h = |i: usize| half(u16::from_le_bytes([p[i * 2], p[i * 2 + 1]]));
                let c = [h(0), h(1), h(2), h(3)];
                o.copy_from_slice(&[to_byte(c[0]), to_byte(c[1]), to_byte(c[2]), to_byte(c[3])]);
            }
        }
        "PF_R16" => {
            ensure!(data.len() >= width * height * 2, "texture data is too short");
            for (o, p) in out.chunks_exact_mut(4).zip(data.chunks_exact(2)) {
                o[..3].fill(p[1]);
            }
        }
        "PF_R32_FLOAT" => {
            ensure!(data.len() >= width * height * 4, "texture data is too short");
            for (o, p) in out.chunks_exact_mut(4).zip(data.chunks_exact(4)) {
                let v = f32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                o[..3].fill((v.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        "PF_G8" => {
            ensure!(data.len() >= width * height, "texture data is too short");
            for (o, g) in out.chunks_exact_mut(4).zip(data) {
                o[..3].fill(*g);
            }
        }
        "PF_DXT1" | "PF_BC2" | "PF_DXT5" | "PF_BC4" | "PF_BC5" | "PF_BC7" => blocks(format, width, height, data, &mut out)?,
        "PF_BC6H" => bc6h(width, height, data, &mut out)?,
        other => bail!("texture format {other} is not supported"),
    }
    Ok(out)
}

/// A 16 bit half float, as stored by the `R16G16B16A16_FLOAT` textures.
fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((bits >> 10) & 0x1f) as i32;
    let mant = (bits & 0x3ff) as f32;
    sign * match exp {
        0 => mant * 2f32.powi(-24),
        31 if mant == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (mant + 1024.0) * 2f32.powi(exp - 25),
    }
}

fn blocks(format: &str, width: usize, height: usize, data: &[u8], out: &mut [u8]) -> Result<()> {
    let size = if format == "PF_DXT1" || format == "PF_BC4" { 8 } else { 16 };
    let (bx, by) = (width.div_ceil(4), height.div_ceil(4));
    ensure!(data.len() >= bx * by * size, "texture data is too short ({} of {} bytes)", data.len(), bx * by * size);
    // Each strip begins at a block boundary and writes disjoint output rows.
    // Keep small maps on the calling thread and cap concurrency for large maps.
    let workers = if width * height >= 512 * 512 {
        std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(by)
    } else {
        1
    };
    if workers == 1 {
        decode_rows(format, width, size, data, out);
    } else {
        let rows = by.div_ceil(workers);
        std::thread::scope(|scope| {
            for (src, dst) in data.chunks(rows * bx * size).zip(out.chunks_mut(rows * 4 * width * 4)) {
                scope.spawn(move || decode_rows(format, width, size, src, dst));
            }
        });
    }
    Ok(())
}

fn decode_rows(format: &str, width: usize, size: usize, data: &[u8], out: &mut [u8]) {
    let height = out.len() / (width * 4);
    let (bx, by) = (width.div_ceil(4), height.div_ceil(4));
    let mut tile = [0u8; 64];
    for y in 0..by {
        for x in 0..bx {
            let block = &data[(y * bx + x) * size..][..size];
            match format {
                "PF_DXT1" => bcdec_rs::bc1(block, &mut tile, 16),
                "PF_BC2" => bcdec_rs::bc2(block, &mut tile, 16),
                "PF_DXT5" => bcdec_rs::bc3(block, &mut tile, 16),
                "PF_BC7" => bcdec_rs::bc7(block, &mut tile, 16),
                "PF_BC4" => {
                    let mut r = [0u8; 16];
                    bcdec_rs::bc4(block, &mut r, 4, false);
                    for (i, v) in r.iter().enumerate() {
                        tile[i * 4..i * 4 + 4].copy_from_slice(&[*v, *v, *v, 255]);
                    }
                }
                _ => {
                    // Two channels: a normal map. Rebuild the blue channel.
                    let mut rg = [0u8; 32];
                    bcdec_rs::bc5(block, &mut rg, 8, false);
                    for i in 0..16 {
                        let (r, g) = (rg[i * 2], rg[i * 2 + 1]);
                        let (nx, ny) = (r as f32 / 127.5 - 1.0, g as f32 / 127.5 - 1.0);
                        let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                        tile[i * 4..i * 4 + 4].copy_from_slice(&[r, g, ((nz * 0.5 + 0.5) * 255.0).round() as u8, 255]);
                    }
                }
            }
            for row in 0..4 {
                let py = y * 4 + row;
                if py >= height {
                    break;
                }
                let n = (width - x * 4).min(4);
                let at = (py * width + x * 4) * 4;
                out[at..at + n * 4].copy_from_slice(&tile[row * 16..row * 16 + n * 4]);
            }
        }
    }
}

/// High dynamic range colours, brought into range and gamma corrected.
fn bc6h(width: usize, height: usize, data: &[u8], out: &mut [u8]) -> Result<()> {
    let (bx, by) = (width.div_ceil(4), height.div_ceil(4));
    ensure!(data.len() >= bx * by * 16, "texture data is too short");
    let mut tile = [0f32; 4 * 4 * 3];
    for y in 0..by {
        for x in 0..bx {
            let block = &data[(y * bx + x) * 16..][..16];
            bcdec_rs::bc6h_float(block, &mut tile, 12, false);
            for row in 0..4 {
                let py = y * 4 + row;
                if py >= height {
                    break;
                }
                for col in 0..4 {
                    let px = x * 4 + col;
                    if px >= width {
                        break;
                    }
                    let c = &tile[(row * 4 + col) * 3..][..3];
                    let to_byte = |v: f32| ((v.clamp(0.0, 1.0).powf(1.0 / 2.2)) * 255.0).round() as u8;
                    let at = (py * width + px) * 4;
                    out[at..at + 4].copy_from_slice(&[to_byte(c[0]), to_byte(c[1]), to_byte(c[2]), 255]);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_strips_match_serial_decode_with_partial_edges() {
        let (width, height) = (513usize, 519usize);
        for (format, size) in [("PF_DXT1", 8), ("PF_BC7", 16)] {
            let len = width.div_ceil(4) * height.div_ceil(4) * size;
            let data: Vec<_> = (0..len).map(|i| (i ^ (i >> 7)) as u8).collect();
            let mut serial = vec![255; width * height * 4];
            decode_rows(format, width, size, &data, &mut serial);
            assert_eq!(to_rgba(format, width, height, &data).unwrap(), serial);
            assert!(to_rgba(format, width, height, &data[..len - 1]).is_err());
        }
    }

    #[test]
    fn bc1_solid_color() {
        // color0 = color1 = pure red (RGB565 0xF800), all indices 0.
        let block = [0x00, 0xF8, 0x00, 0xF8, 0, 0, 0, 0];
        let rgba = to_rgba("PF_DXT1", 4, 4, &block).unwrap();
        assert_eq!(&rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(rgba.len(), 64);
    }

    #[test]
    fn odd_sizes_are_cropped() {
        let rgba = to_rgba("PF_DXT1", 3, 2, &[0x00, 0xF8, 0x00, 0xF8, 0, 0, 0, 0]).unwrap();
        assert_eq!(rgba.len(), 3 * 2 * 4);
        assert!(rgba.chunks(4).all(|p| p == [255, 0, 0, 255]));
    }

    #[test]
    fn bc5_flat_normal() {
        // Both channels constant 128 → x,y ≈ 0 → z ≈ 1.
        let block = [128, 128, 0, 0, 0, 0, 0, 0, 128, 128, 0, 0, 0, 0, 0, 0];
        let rgba = to_rgba("PF_BC5", 4, 4, &block).unwrap();
        assert!(rgba[0] == 128 && rgba[1] == 128 && rgba[2] > 250);
    }

    #[test]
    fn rejects_short_data_and_unknown_formats() {
        assert!(to_rgba("PF_DXT1", 8, 8, &[0; 8]).is_err());
        assert!(to_rgba("PF_FloatRGBA", 4, 4, &[0; 64]).is_err());
    }

    #[test]
    fn decodes_raw_formats() {
        // R10G10B10A2: red 1023, green 0, blue 0, alpha 3.
        let v: u32 = 1023 | (3 << 30);
        let rgba = to_rgba("PF_R10G10B10A2", 1, 1, &v.to_le_bytes()).unwrap();
        assert_eq!(rgba, [255, 0, 0, 255]);
        // R8G8 keeps its two channels.
        let rgba = to_rgba("PF_R8G8", 1, 1, &[10, 20]).unwrap();
        assert_eq!(rgba, [10, 20, 0, 255]);
        // R16 lets the high byte through.
        let rgba = to_rgba("PF_R16", 1, 1, &[0x00, 0x80]).unwrap();
        assert_eq!(rgba, [128, 128, 128, 255]);
        // R32 float is clamped to a byte.
        let rgba = to_rgba("PF_R32_FLOAT", 1, 1, &0.5f32.to_le_bytes()).unwrap();
        assert_eq!(rgba, [128, 128, 128, 255]);
        // Half floats: 1.0 is 0x3c00.
        let mut px = Vec::new();
        for _ in 0..4 {
            px.extend_from_slice(&0x3c00u16.to_le_bytes());
        }
        let rgba = to_rgba("PF_R16G16B16A16_FLOAT", 1, 1, &px).unwrap();
        assert_eq!(rgba, [255, 255, 255, 255]);
        // B8G8R8X8 drops the unused fourth byte.
        let rgba = to_rgba("PF_B8G8R8X8", 1, 1, &[1, 2, 3, 4]).unwrap();
        assert_eq!(rgba, [3, 2, 1, 255]);
    }
}
