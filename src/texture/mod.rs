//! Texturen: Dekodierung im Hintergrund, Upload auf die GPU, Zuordnung zu
//! Material-IDs und Kanälen. Der Main-Thread dekodiert nie selbst.

pub mod auto;
pub mod decode;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use crate::scene::MaterialId;
use decode::{ColorSpace, DecodedTexture, TextureError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    BaseColor,
    Normal,
    /// R = Roughness, G = Metallic, B = Ambient Occlusion
    Mask,
}

impl Channel {
    pub const ALL: [Channel; 3] = [Channel::BaseColor, Channel::Normal, Channel::Mask];

    pub fn color_space(self) -> ColorSpace {
        match self {
            Channel::BaseColor => ColorSpace::Srgb,
            Channel::Normal | Channel::Mask => ColorSpace::Linear,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Channel::BaseColor => "Base Color",
            Channel::Normal => "Normal Map",
            Channel::Mask => "Mask (RMA)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Channel::BaseColor => "Base",
            Channel::Normal => "Nrm",
            Channel::Mask => "Msk",
        }
    }

    fn index(self) -> usize {
        match self {
            Channel::BaseColor => 0,
            Channel::Normal => 1,
            Channel::Mask => 2,
        }
    }

    /// `C`, `N`, `RMA` aus der Namenskonvention (Groß-/Kleinschreibung egal).
    pub fn from_type_token(token: &str) -> Option<Channel> {
        if token.eq_ignore_ascii_case("C") {
            Some(Channel::BaseColor)
        } else if token.eq_ignore_ascii_case("N") {
            Some(Channel::Normal)
        } else if token.eq_ignore_ascii_case("RMA") {
            Some(Channel::Mask)
        } else {
            None
        }
    }

    /// Rät den Kanal aus dem Dateinamen (`…_C`, `…_N_1`, `…_RMA.1002`).
    pub fn guess_from_path(path: &Path) -> Option<Channel> {
        let stem = path.file_stem()?.to_str()?;
        stem.rsplit('_')
            .take(2)
            .find_map(|part| Channel::from_type_token(part.split('.').next().unwrap_or(part)))
    }
}

/// Index in den `TextureStore`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureHandle(pub u32);

pub struct GpuTexture {
    pub view: wgpu::TextureView,
    pub two_channel_normal: bool,
}

/// Alle hochgeladenen Texturen der Sitzung. Handles bleiben stabil.
#[derive(Default)]
pub struct TextureStore {
    textures: Vec<GpuTexture>,
}

impl TextureStore {
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        decoded: &DecodedTexture,
        path: PathBuf,
    ) -> TextureHandle {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(&path.to_string_lossy()),
            size: wgpu::Extent3d {
                width: decoded.width,
                height: decoded.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: decoded.mips.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: decoded.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let block = decoded.format.block_dimensions();
        let block_bytes = decoded.format.block_copy_size(None).unwrap_or(4);
        for (level, mip) in decoded.mips.iter().enumerate() {
            let blocks_per_row = mip.width.div_ceil(block.0);
            let rows = mip.height.div_ceil(block.1);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &mip.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(blocks_per_row * block_bytes),
                    rows_per_image: Some(rows),
                },
                wgpu::Extent3d {
                    width: mip.width,
                    height: mip.height,
                    depth_or_array_layers: 1,
                },
            );
        }

        let view = texture.create_view(&Default::default());
        self.textures.push(GpuTexture {
            view,
            two_channel_normal: decoded.two_channel_normal,
        });
        TextureHandle(self.textures.len() as u32 - 1)
    }

    pub fn get(&self, handle: TextureHandle) -> Option<&GpuTexture> {
        self.textures.get(handle.0 as usize)
    }
}

/// 1×1-Texturen für leere Slots: weiß, flache Normale, neutrale Maske.
pub struct DefaultTextures {
    pub white: wgpu::TextureView,
    pub flat_normal: wgpu::TextureView,
    pub mask: wgpu::TextureView,
}

impl DefaultTextures {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let make = |label: &str, format, pixel: [u8; 4]| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &pixel,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            texture.create_view(&Default::default())
        };
        Self {
            white: make(
                "default white",
                wgpu::TextureFormat::Rgba8UnormSrgb,
                [255; 4],
            ),
            flat_normal: make(
                "default normal",
                wgpu::TextureFormat::Rgba8Unorm,
                [128, 128, 255, 255],
            ),
            // Roughness 0,45, kein Metall, volles AO — entspricht dem Prüfmaterial.
            mask: make(
                "default mask",
                wgpu::TextureFormat::Rgba8Unorm,
                [115, 0, 255, 255],
            ),
        }
    }
}

/// Eine belegte Textur eines Material-Slots.
#[derive(Clone, Debug)]
pub struct SlotTexture {
    pub handle: TextureHandle,
    pub path: PathBuf,
    pub size: [u32; 2],
}

/// Texturzuweisung einer Material-ID.
#[derive(Clone, Debug)]
pub struct MaterialTextures {
    slots: [Option<SlotTexture>; 3],
    /// Grünkanal der Normal Map zeigt nach unten (Substance Painter, Unreal).
    pub normal_directx: bool,
}

impl Default for MaterialTextures {
    fn default() -> Self {
        Self {
            slots: [None, None, None],
            normal_directx: true,
        }
    }
}

impl MaterialTextures {
    pub fn handle(&self, channel: Channel) -> Option<TextureHandle> {
        self.slots[channel.index()].as_ref().map(|s| s.handle)
    }

    pub fn slot(&self, channel: Channel) -> Option<&SlotTexture> {
        self.slots[channel.index()].as_ref()
    }

    pub fn set(&mut self, channel: Channel, texture: SlotTexture) {
        self.slots[channel.index()] = Some(texture);
    }

    pub fn clear(&mut self, channel: Channel) {
        self.slots[channel.index()] = None;
    }
}

/// Ein laufender Textur-Decode für einen bestimmten Slot.
pub struct TextureJob {
    receiver: mpsc::Receiver<Result<DecodedTexture, TextureError>>,
    pub material: MaterialId,
    pub channel: Channel,
    pub path: PathBuf,
}

impl TextureJob {
    pub fn spawn(path: PathBuf, material: MaterialId, channel: Channel) -> Self {
        let (sender, receiver) = mpsc::channel();
        let worker_path = path.clone();
        let spawned = thread::Builder::new()
            .name(format!(
                "texture {}",
                path.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default()
            ))
            .spawn(move || {
                let started = std::time::Instant::now();
                let result = decode::decode_file(&worker_path, channel.color_space());
                if let Ok(decoded) = &result {
                    log::info!(
                        "{}: {}x{}, {} Mips, {:?} in {:.0} ms",
                        worker_path.display(),
                        decoded.width,
                        decoded.height,
                        decoded.mips.len(),
                        decoded.format,
                        started.elapsed().as_secs_f64() * 1000.0
                    );
                }
                let _ = sender.send(result);
            });
        if spawned.is_err() {
            log::error!("Textur-Thread konnte nicht gestartet werden");
        }
        Self {
            receiver,
            material,
            channel,
            path,
        }
    }

    pub fn poll(&self) -> Option<Result<DecodedTexture, TextureError>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(TextureError::Decode(
                crate::i18n::tr().decode_thread_ended.to_owned(),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_channel_from_file_name() {
        assert_eq!(
            Channel::guess_from_path(Path::new("x/W_Axt_C.png")),
            Some(Channel::BaseColor)
        );
        assert_eq!(
            Channel::guess_from_path(Path::new("W_Axt_N_2.tga")),
            Some(Channel::Normal)
        );
        assert_eq!(
            Channel::guess_from_path(Path::new("W_Axt_RMA.1002.png")),
            Some(Channel::Mask)
        );
        assert_eq!(Channel::guess_from_path(Path::new("photo.png")), None);
    }
}
