//! `marin-plugin init`: writes a small working plugin of one world that passes `validate`.

use std::path::{Path, PathBuf};

use marin_plugin_host::{PluginId, World};

use crate::Outcome;
use crate::args::{Args, Spec};

pub const SPEC: Spec = Spec {
    values: &["world", "out"],
    flags: &["single-file", "js"],
};

pub const HELP: &str = "\
marin-plugin init <id> [--world <world>] [--single-file] [--js] [--out <dir>]

Creates a new plugin that passes `marin-plugin validate` as is.

  <id>                 Plugin id, such as dev.example.my-plugin (a-z 0-9 . _ -)

Options:
  --world <world>      processor | enricher | sink | overlay | panel | command | hook |
                       chapter (default panel)
  --single-file        Write one <out>/<id>.ts file with a /* @marin-plugin */ header and an
                       inline [settings_schema], instead of a <out>/<id>/ folder holding
                       plugin.toml, main.ts and settings.schema.json
  --js                 JavaScript instead of TypeScript
  --out <dir>          Where to create it (default: the current folder)
";

pub fn main(argv: &[String]) -> Outcome {
    let args = Args::parse(argv, &SPEC).map_err(crate::usage)?;
    let id = args.one("id").map_err(crate::usage)?;
    let id = PluginId::try_from(id.to_string()).map_err(crate::usage)?;
    let world = match args.value("world") {
        None => World::Panel,
        Some(w) => World::ALL
            .into_iter()
            .find(|x| x.as_str() == w)
            .ok_or_else(|| {
                crate::usage(format!(
                    "--world {w:?}: use one of {}",
                    World::ALL.map(World::as_str).join(", ")
                ))
            })?,
    };
    let out = PathBuf::from(args.value("out").unwrap_or("."));
    let ts = !args.flag("js");
    let created = scaffold(&id, world, ts, args.flag("single-file"), &out)?;
    println!("✓ created {}", created.display());
    println!(
        "  next: marin-plugin validate {0}\n        marin-plugin run {0}",
        created.display()
    );
    Ok(())
}

/// Writes the plugin and returns the folder or file it made.
pub fn scaffold(
    id: &PluginId,
    world: World,
    ts: bool,
    single_file: bool,
    out: &Path,
) -> Result<PathBuf, String> {
    let ext = if ts { "ts" } else { "js" };
    let write = |path: &Path, text: &str| {
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let code = module(world, ts);
    if single_file {
        let file = out.join(format!("{id}.{ext}"));
        refuse_existing(&file)?;
        let toml = format!("{}\n{INLINE_SCHEMA}", manifest(id, world, None));
        write(&file, &format!("/* @marin-plugin\n{toml}*/\n\n{code}"))?;
        return Ok(file);
    }
    let dir = out.join(id.as_str());
    refuse_existing(&dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let entry = format!("main.{ext}");
    write(&dir.join("plugin.toml"), &manifest(id, world, Some(&entry)))?;
    write(&dir.join(&entry), &code)?;
    write(&dir.join("settings.schema.json"), SCHEMA_JSON)?;
    Ok(dir)
}

fn refuse_existing(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    Ok(())
}

fn manifest(id: &PluginId, world: World, entry: Option<&str>) -> String {
    let mut s = format!(
        "id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\napp_min_version = \"0.1.0\"\n\
         description = \"A marin {world} plugin.\"\n"
    );
    if let Some(entry) = entry {
        s.push_str(&format!(
            "entry = \"{entry}\"\nsettings_schema = \"settings.schema.json\"\n"
        ));
    }
    let permissions = match world {
        World::Enricher => "program = true\n",
        World::Sink => "capture = true\n",
        World::Command => "notify = true\n",
        _ => "",
    };
    s.push_str(&format!("\n[permissions]\n{permissions}\n"));
    s.push_str(&format!(
        "[[extension]]\nid = \"main\"\nworld = \"{world}\"\nlabel = \"{}\"\n",
        label(world)
    ));
    if world == World::Hook {
        s.push_str("events = [\"tick\", \"program-changed\"]\n");
    }
    s
}

fn label(world: World) -> &'static str {
    match world {
        World::Processor => "Invert colors",
        World::Enricher => "Add a greeting",
        World::Sink => "Log captures",
        World::Overlay => "Greeting badge",
        World::Panel => "Greeting panel",
        World::Command => "Say hello",
        World::Hook => "Log events",
        World::Chapter => "One chapter",
    }
}

const SCHEMA_JSON: &str = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "greeting": {
      "type": "string",
      "title": "Greeting",
      "default": "Hello"
    }
  }
}
"#;

const INLINE_SCHEMA: &str = r#"[settings_schema]
type = "object"
additionalProperties = false

[settings_schema.properties.greeting]
type = "string"
title = "Greeting"
default = "Hello"
"#;

/// The entry module: shared settings handling plus one extension of `world`.
fn module(world: World, ts: bool) -> String {
    // `t(": Type")` keeps an annotation in TypeScript and drops it in JavaScript.
    let t = |s: &'static str| if ts { s } else { "" };
    let header = if ts {
        "interface Settings {\n  greeting: string;\n}\n\nlet settings: Settings = { greeting: \"Hello\" };\n"
    } else {
        "let settings = { greeting: \"Hello\" };\n"
    };
    let body = match world {
        World::Processor => format!(
            r#"    main: {{
      accepts(){strs} {{
        return ["rgb8"];
      }},
      // Inverts every pixel; editing frame.planes in place and returning nothing also works.
      process(frame{frame}) {{
        for (const plane of frame.planes) {{
          const d = plane.data;
          for (let i = 0; i < d.length; i++) d[i] = 255 - d[i];
        }}
        return frame;
      }},
    }},"#,
            strs = t(": string[]"),
            frame = t(": { planes: { data: Uint8Array; stride: number }[] }"),
        ),
        World::Enricher => format!(
            r#"    main: {{
      enrich(program{any}) {{
        return {{ tags: program.name ? [settings.greeting] : [], extra: {{ greeting: settings.greeting }} }};
      }},
    }},"#,
            any = t(": { name?: string | null }"),
        ),
        World::Sink => format!(
            r#"    main: {{
      send(capture{cap}) {{
        console.log(`${{settings.greeting}}: ${{capture.path}} (${{capture.data.length}} bytes, ${{capture.mime}})`);
      }},
    }},"#,
            cap = t(": { path: string; mime: string; data: Uint8Array }"),
        ),
        World::Overlay => format!(
            r#"    main: {{
      render(ctx{ctx}) {{
        return [{{ corner: "top-right", text: settings.greeting, subtext: ctx.playback.mode }}];
      }},
    }},"#,
            ctx = t(": { playback: { mode: string } }"),
        ),
        World::Panel => format!(
            r#"    main: {{
      render(ctx{ctx}) {{
        return {{
          title: settings.greeting,
          rows: [
            {{ label: "Playback", value: ctx.playback.mode }},
            {{ label: "Pressed", value: String(pressed) }},
          ],
          actions: [{{ id: "press", label: "Press", primary: true }}],
        }};
      }},
      onAction(actionId{s}, payload{u}) {{
        if (actionId === "press") pressed += 1;
        console.log(`action ${{actionId}} ${{JSON.stringify(payload ?? null)}}`);
      }},
    }},"#,
            ctx = t(": { playback: { mode: string } }"),
            s = t(": string"),
            u = t(": unknown"),
        ),
        World::Command => format!(
            r#"    main: {{
      run(ctx{ctx}) {{
        marin.ui.notify(`${{settings.greeting}} (${{ctx.playback.mode}})`);
      }},
    }},"#,
            ctx = t(": { playback: { mode: string } }"),
        ),
        World::Hook => format!(
            r#"    main: {{
      onEvent(event{ev}) {{
        console.log(`${{settings.greeting}}: ${{event.type}}`);
      }},
    }},"#,
            ev = t(": { type: string }"),
        ),
        World::Chapter => format!(
            r#"    main: {{
      provide(media{m}) {{
        return [{{ startMs: 0, kind: "main", title: media.title ?? settings.greeting }}];
      }},
    }},"#,
            m = t(": { title?: string | null }"),
        ),
    };
    let state = if world == World::Panel {
        format!("let pressed{} = 0;\n", t(": number"))
    } else {
        String::new()
    };
    let declare = if ts {
        "declare const marin: { ui: { notify(message: string, level?: string): void } };\n\n"
    } else {
        ""
    };
    format!(
        "{declare}{header}{state}
export default {{
  configure(raw{raw}) {{
    settings = {{ ...settings, ...raw }};
  }},
  {coll}: {{
{body}
  }},
}};
",
        raw = t(": Partial<Settings>"),
        coll = world.collection(),
    )
}
