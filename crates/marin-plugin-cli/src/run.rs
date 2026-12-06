//! `marin-plugin run`: calls one extension in the real sandbox and shows what came back, the
//! effects it queued and what it logged.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use marin_core::{ColorInfo, Plane, Pts90k, VideoFrame};
use marin_image::RgbImage;
use marin_plugin_host::types::{
    Capture, CaptureMeta, GuideSnapshot, HostEffect, MediaInfo, PixelFormat, PlayerContext,
    PluginEvent, ProgramInfo,
};
use marin_plugin_host::{
    ExtensionId, Failure as StepFailure, Host, PipelineConfig, StepRef, World,
};
use serde_json::{Value, json};

use crate::args::{Args, Spec};
use crate::load::{Loaded, Options};
use crate::util::{fnv1a, json_arg, now_ms, rfc3339_jst, typed_arg};
use crate::{Failure, Outcome, print_json};

pub const SPEC: Spec = Spec {
    values: &[
        "ext",
        "settings",
        "input",
        "guide",
        "event",
        "action",
        "payload",
        "format",
        "size",
        "capture",
        "ipc-override",
        "data-dir",
    ],
    flags: &["dispose", "json"],
};

pub const HELP: &str = "\
marin-plugin run <path> [--ext <ext-id>] [options]

Runs one extension of a plugin (folder, .js/.ts file or .zip) in the real QuickJS sandbox,
the way its world is called inside marin, then prints the result, the effects it queued
(notifications, clipboard, saved files, player commands), its logs and the time taken.

Options:
  --ext <ext-id>            The extension to run (optional when the plugin has one)
  --settings <file|json>    Settings for configure(), checked against settings_schema
  --input <file|json>       The world's input: ProgramInfo (processor, enricher),
                            CaptureMeta (sink), PlayerContext (overlay, panel, command,
                            hook) or MediaInfo (chapter)
  --guide <file|json>       A GuideSnapshot that marin.guide answers from
  --event <file|json>       The PluginEvent for a hook (default {\"type\":\"tick\",\"nowMs\":<now>});
                            repeat it to deliver several events, in order, to one live
                            instance (output {\"events\": [...]}; stops at the first failure)
  --action <action-id>      Panel: call onAction(action-id, payload) before rendering
  --payload <json>          Panel: the payload for --action
  --format <yuv420p|rgb8>   Processor: frame format (default: the stage the host picks)
  --size <WxH>              Processor: synthetic test frame size (default 64x32)
  --capture <image-file>    Sink: the captured image (default: a tiny generated PNG)
  --ipc-override <t>=<path> Open <path> when the plugin connects to ipc target <t>
                            (repeatable), e.g. discord-ipc-0=/tmp/mock.sock
  --data-dir <dir>          Keep plugin data (settings, storage) here across runs
  --dispose                 Call dispose() before collecting effects and logs
  --json                    Print {ok, world, extension, durationMs, output, effects, logs}

<file|json> takes JSON text, @path or the path of an existing file.
";

pub fn main(argv: &[String]) -> Outcome {
    let args = Args::parse(argv, &SPEC).map_err(crate::usage)?;
    let path = args.one("path").map_err(crate::usage)?;
    let mut ipc_overrides = BTreeMap::new();
    for o in args.all("ipc-override") {
        let (target, sock) = o
            .split_once('=')
            .filter(|(t, p)| !t.is_empty() && !p.is_empty())
            .ok_or_else(|| crate::usage(format!("--ipc-override {o:?} is not <target>=<path>")))?;
        ipc_overrides.insert(target.to_string(), crate::load::absolute(Path::new(sock)));
    }
    let loaded = Loaded::open(
        Path::new(path),
        Options {
            data_dir: args.value("data-dir").map(PathBuf::from),
            ipc_overrides,
        },
    )?;
    let id = loaded.single()?;
    let manifest = loaded.manifest(&id);
    let ext = match args.value("ext") {
        Some(e) => {
            let ext = ExtensionId::try_from(e.to_string()).map_err(|e| format!("--ext: {e}"))?;
            manifest.extension(&ext).cloned().ok_or_else(|| {
                format!("{id} has no extension {ext}; it has: {}", ext_list(&loaded))
            })?
        }
        None => match manifest.extensions.as_slice() {
            [one] => one.clone(),
            _ => {
                return Err(crate::usage(format!(
                    "{id} has several extensions; pick one with --ext: {}",
                    ext_list(&loaded)
                )));
            }
        },
    };
    let host = &loaded.host;
    if let Some(s) = args.value("settings") {
        host.set_settings(&id, json_arg(s, "settings")?)
            .map_err(|e| format!("settings: {e}"))?;
    }
    if let Some(g) = args.value("guide") {
        host.update_guide_snapshot(typed_arg::<GuideSnapshot>(g, "guide", "GuideSnapshot")?);
    }
    let step = StepRef {
        plugin: id.clone(),
        extension: ext.id.clone(),
    };
    let ctx = Call {
        host,
        step: &step,
        args: &args,
        scratch: loaded.scratch.path(),
    };
    let start = Instant::now();
    let result = ctx.dispatch(ext.world);
    let duration_ms = start.elapsed().as_secs_f64() * 1000.0;
    if args.flag("dispose") {
        host.dispose_all();
    }
    let effects = host.drain_effects();
    let logs: Vec<_> = host
        .logs(&id)
        .into_iter()
        .map(|mut l| {
            l.message = loaded.shown(&l.message);
            l
        })
        .collect();
    let result = result.map_err(|e| loaded.shown(&e));
    if args.flag("json") {
        let mut out = json!({
            "ok": result.is_ok(),
            "world": ext.world.as_str(),
            "extension": step.to_string(),
            "durationMs": duration_ms,
            "effects": effects,
            "logs": logs,
        });
        match &result {
            Ok(v) => out["output"] = v.clone(),
            Err(e) => {
                out["output"] = Value::Null;
                out["error"] = Value::from(e.as_str());
            }
        }
        print_json(&out);
        return result.map(|_| ()).map_err(|_| Failure::Reported);
    }
    match &result {
        Ok(_) => println!("✓ {step} ({}) in {duration_ms:.1} ms", ext.world),
        Err(e) => println!(
            "✗ {step} ({}) failed after {duration_ms:.1} ms: {e}",
            ext.world
        ),
    }
    if let Ok(v) = &result
        && !v.is_null()
    {
        println!("output:");
        for line in serde_json::to_string_pretty(v).unwrap_or_default().lines() {
            println!("  {line}");
        }
    }
    if !effects.is_empty() {
        println!("effects:");
        for e in &effects {
            println!("  - {}", effect_line(e));
        }
    }
    if !logs.is_empty() {
        println!("logs:");
        for l in &logs {
            println!("  [{}] {}", l.level.as_str(), l.message);
        }
    }
    result.map(|_| ()).map_err(|_| Failure::Reported)
}

fn ext_list(loaded: &Loaded) -> String {
    let id = &loaded.ids[0];
    loaded
        .manifest(id)
        .extensions
        .iter()
        .map(|e| format!("{} ({})", e.id, e.world))
        .collect::<Vec<_>>()
        .join(", ")
}

fn effect_line(e: &HostEffect) -> String {
    match e {
        HostEffect::SaveFile {
            suggested_name,
            content,
            mime,
            ..
        } => format!(
            "save-file {suggested_name} ({} bytes{})",
            content.len(),
            mime.as_deref()
                .map(|m| format!(", {m}"))
                .unwrap_or_default()
        ),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

struct Call<'a> {
    host: &'a Host,
    step: &'a StepRef,
    args: &'a Args,
    scratch: &'a Path,
}

impl Call<'_> {
    fn input<T: serde::de::DeserializeOwned + Default>(&self, shape: &str) -> Result<T, String> {
        match self.args.value("input") {
            Some(v) => typed_arg(v, "input", shape),
            None => Ok(T::default()),
        }
    }

    fn dispatch(&self, world: World) -> Result<Value, String> {
        let host = self.host;
        let steps = std::slice::from_ref(self.step);
        match world {
            World::Processor => self.processor(),
            World::Enricher => {
                let program: ProgramInfo = self.input("ProgramInfo")?;
                let pipeline = self.pipeline(|c| c.enrichers.push(self.step.clone()))?;
                let (enrichment, failures) = pipeline.enrich(&program);
                first_failure(failures)?;
                Ok(json!(enrichment))
            }
            World::Sink => self.sink(),
            World::Overlay => {
                let ctx: PlayerContext = self.input("PlayerContext")?;
                let (items, failures) = host.render_overlays(steps, &ctx);
                first_failure(failures)?;
                Ok(json!(items))
            }
            World::Panel => {
                let ctx: PlayerContext = self.input("PlayerContext")?;
                let action = match self.args.value("action") {
                    Some(action) => {
                        let payload = self
                            .args
                            .value("payload")
                            .map(|p| json_arg(p, "payload"))
                            .transpose()?;
                        host.invoke_panel_action(self.step, action, payload.clone(), &ctx)
                            .map_err(|e| format!("onAction({action:?}): {e}"))?;
                        json!({ "id": action, "payload": payload })
                    }
                    None if self.args.value("payload").is_some() => {
                        return Err("--payload needs --action".into());
                    }
                    None => Value::Null,
                };
                let (mut views, failures) = host.render_panels(steps, &ctx);
                first_failure(failures)?;
                let view = views.pop().map(|(_, v)| v);
                Ok(json!({ "action": action, "view": view }))
            }
            World::Command => {
                let ctx: PlayerContext = self.input("PlayerContext")?;
                host.run_command(self.step, &ctx)
                    .map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
            World::Hook => self.hook(),
            World::Chapter => {
                let media: MediaInfo = self.input("MediaInfo")?;
                let (chapters, failures) = host.provide_chapters(steps, &media);
                first_failure(failures)?;
                Ok(json!(chapters))
            }
        }
    }

    /// Delivers each `--event` in order to the same instance, so state carries from one to the
    /// next. Every event is checked against the subscriptions before any runs.
    fn hook(&self) -> Result<Value, String> {
        let ctx: PlayerContext = self.input("PlayerContext")?;
        let events: Vec<PluginEvent> = match self.args.all("event") {
            [] => vec![PluginEvent::Tick { now_ms: now_ms() }],
            given => given
                .iter()
                .map(|e| typed_arg(e, "event", "PluginEvent"))
                .collect::<Result<_, _>>()?,
        };
        let ext = self
            .host
            .manifest(&self.step.plugin)
            .and_then(|m| m.extension(&self.step.extension))
            .expect("resolved above");
        for event in &events {
            if !ext.events.contains(&event.kind()) {
                let kind = serde_json::to_value(event.kind()).unwrap_or_default();
                let subscribed = serde_json::to_string(&ext.events).unwrap_or_default();
                return Err(format!(
                    "{} does not subscribe to {kind}; its events are {subscribed}",
                    self.step
                ));
            }
        }
        let steps = std::slice::from_ref(self.step);
        let count = events.len();
        for (i, event) in events.iter().enumerate() {
            let failed = first_failure(self.host.dispatch_event(steps, event, &ctx));
            match failed {
                Err(e) if count > 1 => {
                    let kind = serde_json::to_value(event.kind()).unwrap_or_default();
                    return Err(format!("event {} of {count} ({kind}): {e}", i + 1));
                }
                other => other?,
            }
        }
        match <[PluginEvent; 1]>::try_from(events) {
            Ok([event]) => Ok(json!({ "event": event })),
            Err(events) => Ok(json!({ "events": events })),
        }
    }

    fn pipeline(
        &self,
        fill: impl FnOnce(&mut PipelineConfig),
    ) -> Result<marin_plugin_host::Pipeline, String> {
        let mut config = PipelineConfig::default();
        fill(&mut config);
        let (pipeline, errors) = self.host.pipeline(&config);
        match errors.into_iter().next() {
            Some(e) => Err(e.to_string()),
            None => Ok(pipeline),
        }
    }

    fn processor(&self) -> Result<Value, String> {
        let program: Option<ProgramInfo> = match self.args.value("input") {
            Some(v) => Some(typed_arg(v, "input", "ProgramInfo")?),
            None => None,
        };
        let (width, height) = match self.args.value("size") {
            Some(s) => parse_size(s)?,
            None => (64, 32),
        };
        let wanted = match self.args.value("format") {
            Some(f) => Some(
                PixelFormat::parse(f)
                    .ok_or_else(|| format!("--format {f:?}: use yuv420p or rgb8"))?,
            ),
            None => None,
        };
        let pipeline = self.pipeline(|c| c.processors.push(self.step.clone()))?;
        let stage = if pipeline.has_yuv_processors() {
            PixelFormat::Yuv420p
        } else {
            PixelFormat::Rgb8
        };
        if let Some(w) = wanted
            && w != stage
        {
            return Err(format!(
                "{} runs on {} frames (the first format its accepts() lists that the host \
                 supports), not {}",
                self.step,
                stage.as_str(),
                w.as_str()
            ));
        }
        let (input_sum, output_sum, failures) = match stage {
            PixelFormat::Yuv420p => {
                let mut frame = test_yuv(width, height);
                let before = yuv_sum(&frame);
                let failures = pipeline.process_yuv(&mut frame, program.as_ref());
                (before, yuv_sum(&frame), failures)
            }
            PixelFormat::Rgb8 => {
                let mut image = test_rgb(width, height);
                let before = fnv1a(&[&image.data]);
                let failures = pipeline.process_rgb(&mut image, program.as_ref());
                (before, fnv1a(&[&image.data]), failures)
            }
        };
        first_failure(failures)?;
        Ok(json!({
            "format": stage.as_str(),
            "width": width,
            "height": height,
            "inputChecksum": input_sum,
            "checksum": output_sum,
            "changed": input_sum != output_sum,
        }))
    }

    fn sink(&self) -> Result<Value, String> {
        let mut meta: CaptureMeta = self.input("CaptureMeta")?;
        let (path, data) = match self.args.value("capture") {
            Some(file) => {
                let path = crate::load::absolute(Path::new(file));
                let data = std::fs::read(&path).map_err(|e| format!("--capture {file}: {e}"))?;
                (path, data)
            }
            None => {
                let image = test_rgb(8, 8);
                let data = marin_image::encode_png(&image, "{}").map_err(|e| e.to_string())?;
                let path = self.scratch.join("capture.png");
                std::fs::write(&path, &data).map_err(|e| e.to_string())?;
                if meta.width == 0 && meta.height == 0 {
                    (meta.width, meta.height) = (8, 8);
                }
                (path, data)
            }
        };
        if meta.captured_at.is_empty() {
            meta.captured_at = rfc3339_jst(now_ms());
        }
        let lower = path.to_string_lossy().to_ascii_lowercase();
        let mime = if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            "image/jpeg"
        } else {
            "image/png"
        };
        let capture = Capture {
            path: path.display().to_string(),
            mime: mime.into(),
            data,
            meta,
        };
        let pipeline = self.pipeline(|c| c.sinks.push(self.step.clone()))?;
        first_failure(pipeline.send(&capture))?;
        Ok(json!({
            "path": capture.path,
            "mime": capture.mime,
            "bytes": capture.data.len(),
            "meta": capture.meta,
        }))
    }
}

fn first_failure(failures: Vec<StepFailure>) -> Result<(), String> {
    match failures.into_iter().next() {
        Some(f) => Err(f.error.to_string()),
        None => Ok(()),
    }
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let bad = || format!("--size {s:?}: use WxH, such as 64x32");
    let (w, h) = s.split_once(['x', 'X']).ok_or_else(bad)?;
    let w: u32 = w.trim().parse().map_err(|_| bad())?;
    let h: u32 = h.trim().parse().map_err(|_| bad())?;
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return Err(format!("--size {s:?}: each side must be 1-8192"));
    }
    Ok((w, h))
}

/// A gradient with a bright square in the top-left quarter, so filters have something to change.
fn test_rgb(w: u32, h: u32) -> RgbImage {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let square = x < w / 4 && y < h / 4;
            let r = if square {
                255
            } else {
                (x * 255 / w.max(1)) as u8
            };
            let g = if square {
                255
            } else {
                (y * 255 / h.max(1)) as u8
            };
            data.extend_from_slice(&[r, g, 128]);
        }
    }
    RgbImage {
        width: w,
        height: h,
        data,
    }
}

fn test_yuv(w: u32, h: u32) -> VideoFrame {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let luma = (0..h)
        .flat_map(|y| (0..w).map(move |x| (16 + (x + y) * 219 / (w + h).max(1)) as u8))
        .collect();
    let plane = |data: Vec<u8>, stride: u32| Plane {
        data,
        stride: stride as usize,
    };
    VideoFrame {
        pts: Pts90k::new(0),
        width: w,
        height: h,
        sar: (1, 1),
        color: ColorInfo::BROADCAST_HD,
        planes: [
            plane(luma, w),
            plane(vec![100; (cw * ch) as usize], cw),
            plane(vec![150; (cw * ch) as usize], cw),
        ],
    }
}

fn yuv_sum(f: &VideoFrame) -> String {
    let (w, h) = (f.width as usize, f.height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let rows: Vec<&[u8]> = f
        .planes
        .iter()
        .zip([(w, h), (cw, ch), (cw, ch)])
        .flat_map(|(p, (row, n))| (0..n).map(move |y| &p.data[y * p.stride..][..row]))
        .collect();
    fnv1a(&rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_size("64x32"), Ok((64, 32)));
        assert!(parse_size("64").is_err());
        assert!(parse_size("0x2").is_err());
    }
}
