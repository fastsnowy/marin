//! Service logos from Mirakurun, fetched once per logo on a background thread and kept as GPU
//! images. Services of one network often share a logo id, so each id is fetched once.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};

use gpui::RenderImage;
use marin_source::{Client, Service, ServiceItemId};

pub struct Logos {
    images: HashMap<ServiceItemId, Arc<RenderImage>>,
    rx: Option<mpsc::Receiver<(Vec<ServiceItemId>, Arc<RenderImage>)>>,
}

impl Logos {
    pub fn none() -> Self {
        Logos { images: HashMap::new(), rx: None }
    }

    pub fn fetch(client: Client, services: &[Service]) -> Self {
        let mut by_logo: HashMap<(u16, i64), Vec<ServiceItemId>> = HashMap::new();
        let mut order = Vec::new();
        for s in services.iter().filter(|s| s.has_logo_data) {
            let key = (s.network_id.0, s.logo_id.unwrap_or(-(s.id.0 as i64)));
            let ids = by_logo.entry(key).or_default();
            if ids.is_empty() {
                order.push(key);
            }
            ids.push(s.id);
        }
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("marin-logos".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
                let mut fetched = 0;
                for key in order {
                    let ids = by_logo.remove(&key).unwrap_or_default();
                    let png = match runtime.block_on(client.logo(ids[0])) {
                        Ok(png) => png,
                        Err(e) => {
                            eprintln!("marin: logo of {}: {e}", ids[0]);
                            continue;
                        }
                    };
                    let Some(image) = decode(&png) else { continue };
                    fetched += 1;
                    if tx.send((ids, image)).is_err() {
                        return;
                    }
                }
                println!("logos: fetched {fetched}");
            })
            .expect("spawn logo thread");
        Logos { images: HashMap::new(), rx: Some(rx) }
    }

    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        for (ids, image) in rx.try_iter() {
            for id in ids {
                self.images.insert(id, image.clone());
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
