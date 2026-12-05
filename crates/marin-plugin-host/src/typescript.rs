//! Loads `.ts` plugins by stripping their types with Sucrase, run in a throwaway QuickJS
//! runtime. Only types are removed (no type checking, no downlevelling); line numbers are kept,
//! so errors in the result point at the right line of the `.ts` file.

use std::path::Path;

use rquickjs::{Context, Function, Runtime};

const SUCRASE: &str = include_str!("../vendor/sucrase.js");

/// Whether `path` is loaded as TypeScript (`.ts`, `.mts`).
pub fn is_typescript(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ts") || e.eq_ignore_ascii_case("mts"))
}

/// Returns `source` with its TypeScript syntax removed.
pub fn strip_types(source: &str, file_name: &str) -> Result<String, String> {
    let rt = Runtime::new().map_err(|e| format!("QuickJS runtime init failed: {e}"))?;
    rt.set_memory_limit(128 << 20);
    let ctx = Context::full(&rt).map_err(|e| format!("QuickJS context init failed: {e}"))?;
    ctx.with(|ctx| {
        let caught = |ctx: &rquickjs::Ctx<'_>, e: rquickjs::Error| -> String {
            let value = ctx.catch();
            if let Some(exc) = value.as_exception() {
                return exc.message().unwrap_or_else(|| e.to_string());
            }
            e.to_string()
        };
        ctx.eval::<(), _>(SUCRASE)
            .map_err(|e| format!("loading the TypeScript stripper: {}", caught(&ctx, e)))?;
        let strip: Function = ctx
            .globals()
            .get("__marin_strip_ts")
            .map_err(|e| caught(&ctx, e))?;
        strip
            .call::<_, String>((source, file_name))
            .map_err(|e| format!("TypeScript: {}", caught(&ctx, e)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_go_and_lines_stay() {
        let src = "import type { Frame } from \"./marin-plugin\";\n\
                   interface Opts { n: number }\n\
                   const n: number = 3;\n\
                   export function accepts(_id: string): string[] { return [\"rgb8\"]; }\n\
                   export function process(_id: string, frame: Frame): void { void n; }\n";
        let out = strip_types(src, "p.ts").unwrap();
        assert!(!out.contains("interface"), "{out}");
        assert!(!out.contains(": number"), "{out}");
        assert!(!out.contains("import type"), "{out}");
        assert!(out.contains("export function accepts(_id) "), "{out}");
        assert_eq!(out.lines().count(), src.lines().count(), "{out}");
    }

    #[test]
    fn a_syntax_error_names_the_problem() {
        let e = strip_types("const x: = 1;", "bad.ts").unwrap_err();
        assert!(e.starts_with("TypeScript:"), "{e}");
    }

    #[test]
    fn only_ts_extensions_count() {
        assert!(is_typescript(Path::new("a/main.ts")));
        assert!(is_typescript(Path::new("a/main.MTS")));
        assert!(!is_typescript(Path::new("a/main.js")));
        assert!(!is_typescript(Path::new("a/types.d")));
    }
}
