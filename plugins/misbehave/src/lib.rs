//! Test fixture for the host's isolation: `panic` traps, `spin` never returns, `hog` grows
//! memory until refused, `noop` returns the frame as is. All take rgb8.

use std::hint::black_box;

use marin_plugin::processor::{self, exports::marin::plugin::processor as api};
use marin_plugin::types::{Frame, PixelFormat};

struct Misbehave;

impl processor::Guest for Misbehave {
    fn configure(_settings: String) -> Result<(), String> {
        Ok(())
    }
}

impl api::Guest for Misbehave {
    fn accepts(_id: String) -> Vec<PixelFormat> {
        vec![PixelFormat::Rgb8]
    }

    fn process(id: String, frame: Frame) -> Result<Frame, String> {
        match id.as_str() {
            "panic" => panic!("misbehave: asked to panic"),
            "spin" => loop {
                black_box(&frame);
            },
            "hog" => {
                let mut held = Vec::new();
                loop {
                    held.push(vec![1u8; 16 << 20]);
                    black_box(&held);
                }
            }
            _ => Ok(frame),
        }
    }
}

processor::export_processor!(Misbehave);
