//! Service logos from marin-player-core's fetcher, decoded into GPU images as they arrive.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::RenderImage;
use marin_source::{Client, Service, ServiceItemId};

pub struct Logos {
    fetch: marin_player_core::logos::Logos,
    images: HashMap<ServiceItemId, Arc<RenderImage>>,
}

impl Logos {
    pub fn none() -> Self {
        Logos { fetch: Default::default(), images: HashMap::new() }
    }

    pub fn fetch(client: Client, services: &[Service]) -> Self {
        Logos { fetch: marin_player_core::logos::Logos::fetch(client, services), images: HashMap::new() }
    }

    pub fn poll(&mut self) {
        let mut decoded: HashMap<*const u8, Arc<RenderImage>> = HashMap::new();
        for (id, png) in self.fetch.poll() {
            let image = match decoded.get(&png.as_ptr()) {
                Some(image) => Some(image.clone()),
                None => decode(&png).inspect(|image| {
                    decoded.insert(png.as_ptr(), image.clone());
                }),
            };
            if let Some(image) = image {
                self.images.insert(id, image);
            }
        }
    }

    pub fn get(&self, id: ServiceItemId) -> Option<Arc<RenderImage>> {
        self.images.get(&id).cloned()
    }
}

/// PNG to the BGRA image GPUI draws.
fn decode(png: &[u8]) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.into_rgba8();
    for px in rgba.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(rgba)])))
}
