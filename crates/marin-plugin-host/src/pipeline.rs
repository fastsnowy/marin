//! The capture pipeline, resolved once from a config: which plugin extensions run at each
//! stage, in order. marin-capture drives it; it never looks plugins up itself.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use marin_core::VideoFrame;
use marin_image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::CallError;
use crate::manifest::{ExtensionId, PluginId, World};
use crate::runtime::Plugin;
use crate::types::{Capture, Enrichment, Frame, PixelFormat, Plane, ProgramInfo};

/// One extension of one plugin, written `plugin-id/extension-id` in config files.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct StepRef {
    pub plugin: PluginId,
    pub extension: ExtensionId,
}

impl FromStr for StepRef {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let (p, e) = s
            .split_once('/')
            .ok_or_else(|| format!("{s:?} is not plugin-id/extension-id"))?;
        Ok(StepRef {
            plugin: p.to_string().try_into()?,
            extension: e.to_string().try_into()?,
        })
    }
}

impl TryFrom<String> for StepRef {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}

impl From<StepRef> for String {
    fn from(s: StepRef) -> String {
        s.to_string()
    }
}

impl fmt::Display for StepRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.plugin, self.extension)
    }
}

/// What the user configured, in run order per stage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineConfig {
    #[serde(default)]
    pub processors: Vec<StepRef>,
    #[serde(default)]
    pub enrichers: Vec<StepRef>,
    #[serde(default)]
    pub sinks: Vec<StepRef>,
    #[serde(default)]
    pub overlays: Vec<StepRef>,
    #[serde(default)]
    pub panels: Vec<StepRef>,
    #[serde(default)]
    pub commands: Vec<StepRef>,
    #[serde(default)]
    pub hooks: Vec<StepRef>,
    #[serde(default)]
    pub chapters: Vec<StepRef>,
}

/// A config entry that could not join the pipeline. The rest of the pipeline still runs.
#[derive(Debug)]
pub enum ResolveError {
    UnknownPlugin(StepRef),
    UnknownExtension(StepRef),
    WrongWorld {
        step: StepRef,
        listed_as: World,
        is: World,
    },
    /// A processor whose `accepts` names neither yuv420p nor rgb8.
    NoFormat(StepRef),
    Call(StepRef, CallError),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolveError::UnknownPlugin(s) => write!(f, "{s}: no such plugin"),
            ResolveError::UnknownExtension(s) => write!(f, "{s}: the plugin has no such extension"),
            ResolveError::WrongWorld {
                step,
                listed_as,
                is,
            } => {
                write!(
                    f,
                    "{step}: listed as a {listed_as} but the extension is a {is}"
                )
            }
            ResolveError::NoFormat(s) => write!(f, "{s}: accepts no pixel format marin has"),
            ResolveError::Call(s, e) => write!(f, "{s}: {e}"),
        }
    }
}

impl std::error::Error for ResolveError {}

/// A step that failed during a run. The run carried on without it.
#[derive(Debug)]
pub struct Failure {
    pub step: StepRef,
    pub error: CallError,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.step, self.error)
    }
}

pub(crate) struct Step {
    pub(crate) step: StepRef,
    pub(crate) plugin: Arc<Plugin>,
}

/// Resolved stages. `Pipeline::default()` runs nothing.
#[derive(Default)]
pub struct Pipeline {
    pub(crate) yuv: Vec<Step>,
    pub(crate) rgb: Vec<Step>,
    pub(crate) enrichers: Vec<Step>,
    pub(crate) sinks: Vec<Step>,
}

impl Pipeline {
    pub fn is_empty(&self) -> bool {
        self.yuv.is_empty()
            && self.rgb.is_empty()
            && self.enrichers.is_empty()
            && self.sinks.is_empty()
    }

    pub fn has_yuv_processors(&self) -> bool {
        !self.yuv.is_empty()
    }

    pub fn has_sinks(&self) -> bool {
        !self.sinks.is_empty()
    }

    /// Runs the yuv420p processors in order on the decoded frame, before RGB conversion.
    /// `program` reaches processors with the `program` permission as `ctx.program`.
    pub fn process_yuv(
        &self,
        frame: &mut VideoFrame,
        program: Option<&ProgramInfo>,
    ) -> Vec<Failure> {
        let mut failures = Vec::new();
        for s in &self.yuv {
            let input = Frame {
                width: frame.width,
                height: frame.height,
                format: PixelFormat::Yuv420p,
                planes: frame
                    .planes
                    .iter_mut()
                    .map(|p| Plane {
                        data: std::mem::take(&mut p.data),
                        stride: p.stride as u32,
                    })
                    .collect(),
            };
            let output = s
                .plugin
                .process(&s.step.extension, &input, program)
                .and_then(|out| {
                    check_frame(&out, frame.width, frame.height, PixelFormat::Yuv420p)?;
                    Ok(out)
                });
            let planes = match output {
                Ok(out) => out.planes,
                Err(error) => {
                    failures.push(Failure {
                        step: s.step.clone(),
                        error,
                    });
                    input.planes
                }
            };
            for (dst, src) in frame.planes.iter_mut().zip(planes) {
                dst.data = src.data;
                dst.stride = src.stride as usize;
            }
        }
        failures
    }

    /// Runs the rgb8 processors in order on the rendered image.
    pub fn process_rgb(&self, image: &mut RgbImage, program: Option<&ProgramInfo>) -> Vec<Failure> {
        let mut failures = Vec::new();
        let (w, h) = (image.width, image.height);
        for s in &self.rgb {
            let input = Frame {
                width: w,
                height: h,
                format: PixelFormat::Rgb8,
                planes: vec![Plane {
                    data: std::mem::take(&mut image.data),
                    stride: w * 3,
                }],
            };
            let output = s
                .plugin
                .process(&s.step.extension, &input, program)
                .and_then(|out| {
                    check_frame(&out, w, h, PixelFormat::Rgb8)?;
                    Ok(out)
                });
            let plane = match output {
                Ok(out) => out.planes.into_iter().next().expect("checked: one plane"),
                Err(error) => {
                    failures.push(Failure {
                        step: s.step.clone(),
                        error,
                    });
                    input
                        .planes
                        .into_iter()
                        .next()
                        .expect("built with one plane")
                }
            };
            image.data = packed(plane, w as usize * 3, h as usize);
        }
        failures
    }

    /// Asks every enricher in order and merges: for work, episode and subtitle the first
    /// non-empty answer wins; tags are the union, first appearance first; for each `extra`
    /// key the first non-empty value wins.
    pub fn enrich(&self, program: &ProgramInfo) -> (Enrichment, Vec<Failure>) {
        let mut merged = Enrichment::default();
        let mut failures = Vec::new();
        for s in &self.enrichers {
            match s.plugin.enrich(&s.step.extension, program) {
                Ok(e) => merge(&mut merged, e),
                Err(error) => failures.push(Failure {
                    step: s.step.clone(),
                    error,
                }),
            }
        }
        (merged, failures)
    }

    /// Hands the saved capture to every sink in order. A sink without the `program`
    /// permission gets the program fields blanked.
    pub fn send(&self, capture: &Capture) -> Vec<Failure> {
        let mut failures = Vec::new();
        let mut blanked = None;
        for s in &self.sinks {
            let c = if s.plugin.manifest().permissions.program {
                capture
            } else {
                blanked.get_or_insert_with(|| Capture {
                    meta: capture.meta.without_program(),
                    ..capture.clone()
                })
            };
            if let Err(error) = s.plugin.send(&s.step.extension, c) {
                failures.push(Failure {
                    step: s.step.clone(),
                    error,
                });
            }
        }
        failures
    }
}

pub(crate) fn merge(into: &mut Enrichment, from: Enrichment) {
    let clean = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if into.work.is_none() {
        into.work = clean(from.work);
    }
    if into.episode.is_none() {
        into.episode = clean(from.episode);
    }
    if into.subtitle.is_none() {
        into.subtitle = clean(from.subtitle);
    }
    for (k, v) in from.extra {
        let v = v.trim();
        if !v.is_empty() && !into.extra.contains_key(&k) {
            into.extra.insert(k, v.to_string());
        }
    }
    for tag in from.tags {
        let tag = tag.trim();
        if !tag.is_empty() && !into.tags.iter().any(|t| t == tag) {
            into.tags.push(tag.to_string());
        }
    }
}

/// A processor's output must keep the input's size and format, with planes that hold it.
fn check_frame(out: &Frame, width: u32, height: u32, format: PixelFormat) -> Result<(), CallError> {
    let bad = |why: String| Err(CallError::BadOutput(why));
    if (out.width, out.height, out.format) != (width, height, format) {
        return bad(format!(
            "returned {}x{} {:?} for {width}x{height} {format:?}",
            out.width, out.height, out.format
        ));
    }
    let (w, h) = (width as usize, height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let rows: &[(usize, usize)] = match format {
        PixelFormat::Yuv420p => &[(w, h), (cw, ch), (cw, ch)],
        PixelFormat::Rgb8 => &[(w * 3, h)],
    };
    if out.planes.len() != rows.len() {
        return bad(format!(
            "{} planes, {format:?} has {}",
            out.planes.len(),
            rows.len()
        ));
    }
    for (i, (p, &(row, n))) in out.planes.iter().zip(rows).enumerate() {
        let stride = p.stride as usize;
        if stride < row || p.data.len() < stride * (n - 1) + row {
            return bad(format!("plane {i} is too small for its stride {stride}"));
        }
    }
    Ok(())
}

/// Drops stride padding.
fn packed(plane: Plane, row: usize, rows: usize) -> Vec<u8> {
    let stride = plane.stride as usize;
    let mut data = plane.data;
    if stride == row {
        data.truncate(row * rows);
        return data;
    }
    (0..rows)
        .flat_map(|y| data[y * stride..][..row].iter().copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(work: Option<&str>, episode: Option<&str>, tags: &[&str]) -> Enrichment {
        Enrichment {
            work: work.map(Into::into),
            episode: episode.map(Into::into),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..Enrichment::default()
        }
    }

    #[test]
    fn merge_keeps_the_first_non_empty_answer_and_unions_tags() {
        let mut m = e(None, None, &[]);
        merge(&mut m, e(Some("  "), Some("9"), &["a"]));
        merge(&mut m, e(Some("マリン"), Some("10"), &["b", "a", " "]));
        assert_eq!(m, e(Some("マリン"), Some("9"), &["a", "b"]));
    }

    #[test]
    fn merge_fills_subtitle_and_extra_keys_first_come() {
        let mut m = Enrichment::default();
        let mut a = e(None, None, &[]);
        a.subtitle = Some(" ".into());
        a.extra = [
            ("ch".to_string(), "MX".to_string()),
            ("x".into(), " ".into()),
        ]
        .into();
        merge(&mut m, a);
        let mut b = e(None, None, &[]);
        b.subtitle = Some("霧の夜に".into());
        b.extra = [
            ("ch".to_string(), "BS11".to_string()),
            ("x".into(), "1".into()),
        ]
        .into();
        merge(&mut m, b);
        assert_eq!(m.subtitle.as_deref(), Some("霧の夜に"));
        assert_eq!(m.extra["ch"], "MX");
        assert_eq!(m.extra["x"], "1");
    }

    #[test]
    fn host_and_pipeline_can_move_to_the_save_thread() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<crate::Host>();
        send_sync::<Pipeline>();
    }

    #[test]
    fn step_refs_round_trip_through_text() {
        let s: StepRef = "dev.marin.frame-filters/invert".parse().unwrap();
        assert_eq!(s.to_string(), "dev.marin.frame-filters/invert");
        assert!("no-slash".parse::<StepRef>().is_err());
        assert!("Bad/x".parse::<StepRef>().is_err());
    }
}
