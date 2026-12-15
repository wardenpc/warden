//! The logo artwork, proportionally scaled down at build time (see build.rs).
//! Textures use mipmaps so the logos stay smooth when drawn small.

use eframe::egui::{self, ColorImage, TextureFilter, TextureHandle, TextureOptions, TextureWrapMode};

static LOCKUP_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/lockup.png"));
static EMBLEM_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/emblem.png"));
pub static ICON_RGBA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon.rgba"));
include!(concat!(env!("OUT_DIR"), "/icon_size.rs"));

pub struct Decoded {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

pub struct Images {
    pub lockup: Decoded,
    pub emblem: Decoded,
}

fn decode(png: &[u8]) -> Decoded {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .expect("embedded artwork is a valid PNG")
        .to_rgba8();
    Decoded { size: [img.width() as usize, img.height() as usize], rgba: img.into_raw() }
}

/// Decode both logos in parallel before the window opens.
pub fn decode_all() -> Images {
    std::thread::scope(|s| {
        let lockup = s.spawn(|| decode(LOCKUP_PNG));
        let emblem = decode(EMBLEM_PNG);
        Images { lockup: lockup.join().unwrap(), emblem }
    })
}

pub struct Textures {
    pub lockup: TextureHandle,
    pub emblem: TextureHandle,
}

impl Textures {
    pub fn upload(ctx: &egui::Context, images: Images) -> Self {
        let opts = TextureOptions {
            magnification: TextureFilter::Linear,
            minification: TextureFilter::Linear,
            wrap_mode: TextureWrapMode::ClampToEdge,
            mipmap_mode: Some(TextureFilter::Linear),
        };
        let load =
            |name: &str, d: Decoded| ctx.load_texture(name, ColorImage::from_rgba_unmultiplied(d.size, &d.rgba), opts);
        Self { lockup: load("lockup", images.lockup), emblem: load("emblem", images.emblem) }
    }
}
