//! The capture pipeline without the legacy plugin host: no steps, so nothing enriches, processes
//! or receives a capture.

use std::collections::BTreeMap;

use marin_core::VideoFrame;
use marin_image::RgbImage;

/// A plugin step that failed; never made without the legacy host.
#[derive(Debug, Clone)]
pub enum Failure {}

impl std::fmt::Display for Failure {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {}
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProgramInfo {
    pub name: Option<String>,
    pub service: Option<String>,
    pub broadcast_time: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Enrichment {
    pub work: Option<String>,
    pub episode: Option<String>,
    pub subtitle: Option<String>,
    pub tags: Vec<String>,
    pub extra: BTreeMap<String, String>,
}

pub struct CaptureMeta {
    pub work: Option<String>,
    pub episode: Option<String>,
    pub subtitle: Option<String>,
    pub tags: Vec<String>,
    pub extra: BTreeMap<String, String>,
    pub program: Option<String>,
    pub service: Option<String>,
    pub source: String,
    pub pts90k: u64,
    pub broadcast_time: Option<String>,
    pub captured_at: String,
    pub width: u32,
    pub height: u32,
}

pub struct Capture {
    pub path: String,
    pub mime: String,
    pub data: Vec<u8>,
    pub meta: CaptureMeta,
}

/// A pipeline with no steps.
#[derive(Debug, Clone, Default)]
pub struct Pipeline {
    _steps: (),
}

impl Pipeline {
    pub fn is_empty(&self) -> bool {
        true
    }

    pub fn enrich(&self, _: &ProgramInfo) -> (Enrichment, Vec<Failure>) {
        (Enrichment::default(), Vec::new())
    }

    pub fn send(&self, _: &Capture) -> Vec<Failure> {
        Vec::new()
    }

    pub fn has_yuv_processors(&self) -> bool {
        false
    }

    pub fn process_yuv(&self, _: &mut VideoFrame, _: Option<&ProgramInfo>) -> Vec<Failure> {
        Vec::new()
    }

    pub fn process_rgb(&self, _: &mut RgbImage, _: Option<&ProgramInfo>) -> Vec<Failure> {
        Vec::new()
    }
}
