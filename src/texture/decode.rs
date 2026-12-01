//! Textur-Dekodierung auf der CPU, läuft immer im Worker-Thread.
//!
//! - PNG / JPEG / TGA über `image`, danach Mipmaps per 2×2-Boxfilter (parallel).
//! - DDS mit BCn-Kompression über `ddsfile`: die Blöcke werden **nicht** dekodiert,
//!   sondern samt mitgelieferter Mip-Kette unverändert an die GPU gegeben. Das ist
//!   schneller und zeigt exakt die Daten, die auch die Engine sieht.

use std::path::Path;

use rayon::prelude::*;

use crate::i18n::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    /// Base Color: Texel sind sRGB-kodiert, die GPU linearisiert beim Lesen.
    Srgb,
    /// Normal Maps, Masken: Texel sind bereits linear.
    Linear,
}

#[derive(Debug, thiserror::Error)]
pub enum TextureError {
    #[error("{}", tr().file_unreadable(&.0.to_string()))]
    Io(#[from] std::io::Error),
    #[error("{}", tr().image_not_decodable(.0))]
    Decode(String),
    #[error("DDS: {0}")]
    Dds(String),
}

pub struct MipLevel {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct DecodedTexture {
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    pub mips: Vec<MipLevel>,
    /// BC5 enthält nur X und Y einer Normale; der Shader rekonstruiert Z.
    pub two_channel_normal: bool,
}

pub fn decode_file(path: &Path, color_space: ColorSpace) -> Result<DecodedTexture, TextureError> {
    let bytes = std::fs::read(path)?;
    let is_dds = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
    if is_dds {
        decode_dds(&bytes, color_space)
    } else {
        decode_image(&bytes, color_space)
    }
}

fn decode_image(bytes: &[u8], color_space: ColorSpace) -> Result<DecodedTexture, TextureError> {
    let image = image::load_from_memory(bytes)
        .map_err(|e| TextureError::Decode(e.to_string()))?
        .into_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err(TextureError::Decode(tr().image_empty.to_owned()));
    }
    let format = match color_space {
        ColorSpace::Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        ColorSpace::Linear => wgpu::TextureFormat::Rgba8Unorm,
    };
    let mips = generate_mips(width, height, image.into_raw());
    Ok(DecodedTexture {
        format,
        width,
        height,
        mips,
        two_channel_normal: false,
    })
}

/// Vollständige Mip-Kette per 2×2-Boxfilter. Gemittelt wird in den gespeicherten
/// Werten — für sRGB nicht exakt, aber für ein Prüfwerkzeug unerheblich und schnell.
fn generate_mips(width: u32, height: u32, base: Vec<u8>) -> Vec<MipLevel> {
    let mut mips = vec![MipLevel {
        width,
        height,
        data: base,
    }];
    while let Some(last) = mips.last() {
        if last.width == 1 && last.height == 1 {
            break;
        }
        let (w, h) = (last.width, last.height);
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let src = &last.data;
        let data: Vec<u8> = (0..nh)
            .into_par_iter()
            .flat_map_iter(|y| {
                let y0 = (y * 2).min(h - 1) as usize;
                let y1 = (y * 2 + 1).min(h - 1) as usize;
                (0..nw).flat_map(move |x| {
                    let x0 = (x * 2).min(w - 1) as usize;
                    let x1 = (x * 2 + 1).min(w - 1) as usize;
                    let px = |xx: usize, yy: usize| {
                        let i = (yy * w as usize + xx) * 4;
                        [
                            src[i] as u32,
                            src[i + 1] as u32,
                            src[i + 2] as u32,
                            src[i + 3] as u32,
                        ]
                    };
                    let (a, b, c, d) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
                    (0..4).map(move |k| ((a[k] + b[k] + c[k] + d[k] + 2) / 4) as u8)
                })
            })
            .collect();
        mips.push(MipLevel {
            width: nw,
            height: nh,
            data,
        });
    }
    mips
}

fn decode_dds(bytes: &[u8], color_space: ColorSpace) -> Result<DecodedTexture, TextureError> {
    use ddsfile::{D3DFormat, Dds, DxgiFormat};

    let dds =
        Dds::read(std::io::Cursor::new(bytes)).map_err(|e| TextureError::Dds(e.to_string()))?;
    let srgb = color_space == ColorSpace::Srgb;

    // (Format, Bytes pro 4×4-Block, Zwei-Kanal-Normale)
    let (format, block_bytes, two_channel) = match (dds.get_dxgi_format(), dds.get_d3d_format()) {
        (Some(DxgiFormat::BC1_UNorm_sRGB), _) => (wgpu::TextureFormat::Bc1RgbaUnormSrgb, 8, false),
        (Some(DxgiFormat::BC1_UNorm | DxgiFormat::BC1_Typeless), _)
        | (None, Some(D3DFormat::DXT1)) => (
            bc(
                srgb,
                wgpu::TextureFormat::Bc1RgbaUnorm,
                wgpu::TextureFormat::Bc1RgbaUnormSrgb,
            ),
            8,
            false,
        ),
        (Some(DxgiFormat::BC2_UNorm_sRGB), _) => (wgpu::TextureFormat::Bc2RgbaUnormSrgb, 16, false),
        (Some(DxgiFormat::BC2_UNorm | DxgiFormat::BC2_Typeless), _)
        | (None, Some(D3DFormat::DXT2 | D3DFormat::DXT3)) => (
            bc(
                srgb,
                wgpu::TextureFormat::Bc2RgbaUnorm,
                wgpu::TextureFormat::Bc2RgbaUnormSrgb,
            ),
            16,
            false,
        ),
        (Some(DxgiFormat::BC3_UNorm_sRGB), _) => (wgpu::TextureFormat::Bc3RgbaUnormSrgb, 16, false),
        (Some(DxgiFormat::BC3_UNorm | DxgiFormat::BC3_Typeless), _)
        | (None, Some(D3DFormat::DXT4 | D3DFormat::DXT5)) => (
            bc(
                srgb,
                wgpu::TextureFormat::Bc3RgbaUnorm,
                wgpu::TextureFormat::Bc3RgbaUnormSrgb,
            ),
            16,
            false,
        ),
        (Some(DxgiFormat::BC4_UNorm | DxgiFormat::BC4_Typeless), _) => {
            (wgpu::TextureFormat::Bc4RUnorm, 8, false)
        }
        (Some(DxgiFormat::BC5_UNorm | DxgiFormat::BC5_Typeless), _) => {
            (wgpu::TextureFormat::Bc5RgUnorm, 16, true)
        }
        (Some(DxgiFormat::BC7_UNorm_sRGB), _) => (wgpu::TextureFormat::Bc7RgbaUnormSrgb, 16, false),
        (Some(DxgiFormat::BC7_UNorm | DxgiFormat::BC7_Typeless), _) => (
            bc(
                srgb,
                wgpu::TextureFormat::Bc7RgbaUnorm,
                wgpu::TextureFormat::Bc7RgbaUnormSrgb,
            ),
            16,
            false,
        ),
        (dxgi, d3d) => {
            return Err(TextureError::Dds(
                tr().dds_unsupported_format(&format!("{dxgi:?} / {d3d:?}")),
            ))
        }
    };

    let width = dds.get_width();
    let height = dds.get_height();
    let data = dds
        .get_data(0)
        .map_err(|e| TextureError::Dds(e.to_string()))?;

    let mut mips = Vec::new();
    let mut offset = 0usize;
    let (mut w, mut h) = (width, height);
    for _ in 0..dds.get_num_mipmap_levels().max(1) {
        let blocks = w.div_ceil(4) as usize * h.div_ceil(4) as usize;
        let size = blocks * block_bytes;
        let Some(slice) = data.get(offset..offset + size) else {
            return Err(TextureError::Dds(tr().mip_data_short.to_owned()));
        };
        mips.push(MipLevel {
            width: w,
            height: h,
            data: slice.to_vec(),
        });
        offset += size;
        if w == 1 && h == 1 {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }

    Ok(DecodedTexture {
        format,
        width,
        height,
        mips,
        two_channel_normal: two_channel,
    })
}

fn bc(
    srgb: bool,
    linear: wgpu::TextureFormat,
    srgb_format: wgpu::TextureFormat,
) -> wgpu::TextureFormat {
    if srgb {
        srgb_format
    } else {
        linear
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_chain_reaches_one_pixel() {
        let mips = generate_mips(4, 2, vec![255; 4 * 2 * 4]);
        let sizes: Vec<(u32, u32)> = mips.iter().map(|m| (m.width, m.height)).collect();
        assert_eq!(sizes, vec![(4, 2), (2, 1), (1, 1)]);
        assert_eq!(mips[2].data, vec![255, 255, 255, 255]);
    }

    #[test]
    fn mip_averages_2x2_blocks() {
        // 2×2 Pixel: rot, grün, blau, weiß → Mittelwert.
        let base = vec![
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let mips = generate_mips(2, 2, base);
        assert_eq!(mips[1].data, vec![128, 128, 128, 255]);
    }
}
