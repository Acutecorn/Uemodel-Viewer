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
        "PF_R8G8B8A8" => {
            ensure!(data.len() >= width * height * 4, "texture data is too short");
            out.copy_from_slice(&data[..width * height * 4]);
        }
        "PF_G8" => {
            ensure!(data.len() >= width * height, "texture data is too short");
            for (o, g) in out.chunks_exact_mut(4).zip(data) {
                o[..3].fill(*g);
            }
        }
        "PF_DXT1" | "PF_DXT5" | "PF_BC4" | "PF_BC5" | "PF_BC7" => blocks(format, width, height, data, &mut out)?,
        other => bail!("texture format {other} is not supported"),
    }
    Ok(out)
}

fn blocks(format: &str, width: usize, height: usize, data: &[u8], out: &mut [u8]) -> Result<()> {
    let size = if format == "PF_DXT1" || format == "PF_BC4" { 8 } else { 16 };
    let (bx, by) = (width.div_ceil(4), height.div_ceil(4));
    ensure!(data.len() >= bx * by * size, "texture data is too short ({} of {} bytes)", data.len(), bx * by * size);
    let mut tile = [0u8; 64];
    for y in 0..by {
        for x in 0..bx {
            let block = &data[(y * bx + x) * size..][..size];
            match format {
                "PF_DXT1" => bcdec_rs::bc1(block, &mut tile, 16),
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
