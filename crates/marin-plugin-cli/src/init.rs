//! `marin-plugin init`: writes a new plugin project, either set up for esbuild and npm packages
//! (the default) or as a minimal plugin the app loads as is. Both include an AGENTS.md and a
//! Claude Code skill that describe the plugin API to coding agents.

use std::path::{Path, PathBuf};

use marin_plugin_host::PluginId;

use crate::Outcome;
use crate::args::{Args, Spec};

pub const SPEC: Spec = Spec {
    values: &["template", "out"],
    flags: &[],
};

pub const HELP: &str = "\
marin-plugin init <id> [--template esbuild|minimal] [--out <dir>]

Creates a new plugin project in <out>/<id>/.

  <id>                 Plugin id, such as dev.example.my-plugin (a-z 0-9 . _ -)

Options:
  --template esbuild   (default) A TypeScript project that bundles src/ and npm packages
                       into main.js with esbuild: run `npm install`, `npm run install-dev` to
                       build and link into marin, then `npm run dev` to rebuild on every change.
  --template minimal   manifest.json, main.ts and src/util.ts, loaded by the app as they are,
                       with no build step and no npm packages.
  --out <dir>          Where to create it (default: the current folder)

Both templates include AGENTS.md and .claude/skills/marin-plugin/SKILL.md, which describe the
plugin API to coding agents.
";

/// The agent guide shared by AGENTS.md and the skill.
const GUIDE: &str = include_str!("../../../sdk/agent/plugin-guide.md");

/// The SDK package, installed under the name `marin` so types resolve like the runtime import.
const SDK_DEPENDENCY: &str = "npm:marin-plugin-sdk@^0.2.0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    Esbuild,
    Minimal,
}

pub fn main(argv: &[String]) -> Outcome {
    let args = Args::parse(argv, &SPEC).map_err(crate::usage)?;
    let id = args.one("id").map_err(crate::usage)?;
    let id = PluginId::try_from(id.to_string()).map_err(crate::usage)?;
    let template = match args.value("template") {
        None | Some("esbuild") => Template::Esbuild,
        Some("minimal") => Template::Minimal,
        Some(t) => {
            return Err(crate::usage(format!(
                "--template {t:?}: use esbuild or minimal"
            )));
        }
    };
    let out = PathBuf::from(args.value("out").unwrap_or("."));
    let dir = scaffold(&id, template, &out)?;
    println!("✓ created {}", dir.display());
    match template {
        Template::Esbuild => println!(
            "  next: cd {0}\n        npm install\n        npm run install-dev    (builds main.js and links the folder into marin)\n        npm run dev            (rebuilds main.js on every change)",
            dir.display()
        ),
        Template::Minimal => println!(
            "  next: marin-plugin validate {0}\n        marin-plugin install-dev {0} --link",
            dir.display()
        ),
    }
    Ok(())
}

/// Writes the project and returns its folder.
pub fn scaffold(id: &PluginId, template: Template, out: &Path) -> Result<PathBuf, String> {
    let dir = out.join(id.as_str());
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    let write = |rel: &str, text: &str| {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    let main = match template {
        Template::Esbuild => "main.js",
        Template::Minimal => "main.ts",
    };
    write("manifest.json", &manifest(id, main))?;
    write("settings.schema.json", SCHEMA_JSON)?;
    write("AGENTS.md", GUIDE)?;
    write(".claude/skills/marin-plugin/SKILL.md", &skill())?;
    match template {
        Template::Esbuild => {
            write("package.json", &package_json(id))?;
            write("esbuild.config.mjs", ESBUILD_CONFIG)?;
            write("tsconfig.json", TSCONFIG)?;
            write(".gitignore", "node_modules/\nmain.js\n*.zip\n")?;
            write("src/main.ts", &main_module("./format"))?;
            write("src/format.ts", FORMAT_MODULE)?;
            write("README.md", &readme(id, template))?;
        }
        Template::Minimal => {
            write("main.ts", &main_module("./src/format"))?;
            write("src/format.ts", FORMAT_MODULE)?;
            write("README.md", &readme(id, template))?;
        }
    }
    Ok(dir)
}

fn manifest(id: &PluginId, main: &str) -> String {
    let value = serde_json::json!({
        "id": id.as_str(),
        "name": id.as_str(),
        "version": "0.1.0",
        "minAppVersion": "0.1.0",
        "description": "A marin plugin.",
        "main": main,
        "settingsSchema": "settings.schema.json",
        "permissions": { "program": true, "notify": true, "clipboard": true },
    });
    format!(
        "{}\n",
        serde_json::to_string_pretty(&value).expect("JSON values serialize")
    )
}

fn skill() -> String {
    format!(
        "---\nname: marin-plugin\ndescription: Writes and debugs marin plugins (manifest.json, the Plugin class from \"marin\", fetch, timers, permissions) and checks them with marin-plugin validate / run. Use when editing this plugin.\n---\n\n{GUIDE}"
    )
}

fn package_json(id: &PluginId) -> String {
    let value = serde_json::json!({
        "name": id.as_str(),
        "version": "0.1.0",
        "private": true,
        "type": "module",
        "scripts": {
            "dev": "node esbuild.config.mjs",
            "build": "tsc --noEmit && node esbuild.config.mjs production",
            "validate": "tsc --noEmit && node esbuild.config.mjs production && marin-plugin validate .",
            "install-dev": "tsc --noEmit && node esbuild.config.mjs production && marin-plugin install-dev . --link",
            "pack": "tsc --noEmit && node esbuild.config.mjs production && marin-plugin pack .",
        },
        "devDependencies": {
            "esbuild": "^0.25.0",
            "marin": SDK_DEPENDENCY,
            "typescript": "^5.8.0",
        },
    });
    format!(
        "{}\n",
        serde_json::to_string_pretty(&value).expect("JSON values serialize")
    )
}

const ESBUILD_CONFIG: &str = r#"// Bundles src/main.ts and the npm packages it imports into main.js. "marin" stays external:
// the app provides it. `node esbuild.config.mjs` watches; add `production` to build once.
import esbuild from "esbuild";

const production = process.argv[2] === "production";

const context = await esbuild.context({
  entryPoints: ["src/main.ts"],
  bundle: true,
  format: "esm",
  platform: "neutral",
  mainFields: ["module", "main"],
  target: "es2023",
  external: ["marin"],
  outfile: "main.js",
  sourcemap: production ? false : "inline",
  minify: production,
  logLevel: "info",
});

if (production) {
  await context.rebuild();
  await context.dispose();
} else {
  await context.watch();
}
"#;

const TSCONFIG: &str = r#"{
  "compilerOptions": {
    "target": "ES2023",
    "module": "ESNext",
    "moduleResolution": "Bundler",
    "lib": ["ES2023"],
    "strict": true,
    "noEmit": true,
    "skipLibCheck": true,
    "isolatedModules": true,
    "verbatimModuleSyntax": true,
    "types": ["marin/globals"]
  },
  "include": ["src"]
}
"#;

const SCHEMA_JSON: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "greeting": {
      "type": "string",
      "title": "Greeting",
      "default": "Now playing"
    }
  }
}
"#;

const FORMAT_MODULE: &str = r#"import type { ProgramInfo } from "marin";

/** `"<greeting>: <program name>"`, or the greeting alone when nothing plays. */
export function nowPlaying(greeting: string, program: ProgramInfo | null): string {
  return program?.name ? `${greeting}: ${program.name}` : greeting;
}
"#;

fn main_module(format: &str) -> String {
    format!(
        r#"import {{ Plugin, type PlayerContext }} from "marin";
import {{ nowPlaying }} from "{format}";

interface Settings {{
  greeting?: string;
}}

export default class MyPlugin extends Plugin {{
  private greeting = "Now playing";
  private seen = 0;

  async onload(): Promise<void> {{
    this.onSettingsChange(this.settings as Settings);
    const data = (await this.loadData()) as {{ seen?: number }} | null;
    this.seen = data?.seen ?? 0;

    this.addCommand({{
      id: "copy-title",
      name: "Copy the program title",
      hotkeys: ["mod+shift+c"],
      callback: (ctx: PlayerContext) => {{
        this.app.clipboard.writeText(ctx.program?.name ?? "");
        this.app.ui.notify("Copied");
      }},
    }});

    this.addPanel({{
      id: "now",
      name: "Now playing",
      render: (ctx: PlayerContext) => ({{
        title: nowPlaying(this.greeting, ctx.program),
        rows: [{{ label: "Programs seen", value: String(this.seen) }}],
        actions: [{{ id: "reset", label: "Reset" }}],
      }}),
      onAction: async (actionId: string) => {{
        if (actionId === "reset") {{
          this.seen = 0;
          await this.saveData({{ seen: 0 }});
        }}
      }},
    }});

    this.registerEvent("program-changed", async () => {{
      this.seen += 1;
      await this.saveData({{ seen: this.seen }});
    }});
  }}

  onSettingsChange(settings: Settings): void {{
    this.greeting = settings.greeting ?? "Now playing";
  }}
}}
"#
    )
}

fn readme(id: &PluginId, template: Template) -> String {
    let body = match template {
        Template::Esbuild => {
            "```sh\nnpm install\nnpm run install-dev               # builds main.js and links the folder into marin\nnpm run dev                       # rebuilds main.js on every change; marin reloads it\n```\n\nAdd npm packages with `npm install <name>` and import them from `src/`; esbuild bundles them\ninto `main.js`. Release `manifest.json`, `main.js` and `settings.schema.json` (`npm run pack`).\n\n```sh\nnpm run validate\nnpx marin-plugin run . --list\nnpx marin-plugin run . --ext copy-title\nnpm run pack\n```\n"
        }
        Template::Minimal => {
            "```sh\nmarin-plugin validate .\nmarin-plugin install-dev . --link # the app reloads the plugin when a file changes\n```\n\nThe app loads `main.ts` and the files it imports as they are. To use npm packages, start from\n`marin-plugin init <id>` (the esbuild template) instead.\n\n```sh\nmarin-plugin run . --list\nmarin-plugin run . --ext copy-title\n```\n"
        }
    };
    format!("# {id}\n\nA marin plugin. See AGENTS.md for the plugin API.\n\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_write_their_files_and_refuse_to_overwrite() {
        let out = std::env::temp_dir().join(format!("marin-init-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        let id = PluginId::try_from("dev.test.a".to_string()).unwrap();
        let dir = scaffold(&id, Template::Esbuild, &out).unwrap();
        for f in [
            "manifest.json",
            "package.json",
            "esbuild.config.mjs",
            "tsconfig.json",
            "src/main.ts",
            "src/format.ts",
            "AGENTS.md",
            ".claude/skills/marin-plugin/SKILL.md",
        ] {
            assert!(dir.join(f).is_file(), "{f}");
        }
        let skill =
            std::fs::read_to_string(dir.join(".claude/skills/marin-plugin/SKILL.md")).unwrap();
        assert!(skill.starts_with("---\nname: marin-plugin\n"), "{skill}");
        assert!(scaffold(&id, Template::Esbuild, &out).is_err());
        let id = PluginId::try_from("dev.test.b".to_string()).unwrap();
        let dir = scaffold(&id, Template::Minimal, &out).unwrap();
        assert!(dir.join("main.ts").is_file() && !dir.join("package.json").exists());
        let _ = std::fs::remove_dir_all(&out);
    }
}
