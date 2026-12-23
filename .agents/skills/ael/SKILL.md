---
name: ael
description: Use when working in a repository with an `.ael/` spec, authoring one for an existing codebase, or starting a spec-first project.
---

- **Steady state (`.ael/` is committed):** Orient with `ael map`. Before editing a file, run `ael contract <file>` and obey its boundaries, pinned symbols, and verifiers (`ael inspect <id>`, `ael history <id>`). Run `ael check` after editing. If the user asks you to change a committed `.ael/` and hooks block with `spec/readonly`, stop and ask them to restart the session with `AEL_ALLOW_SPEC_EDIT=1` (or to accept the change with `git -c ael.allowSpecEdit=true commit` or `ael check --allow-spec-edit`). Never run `ael pin` or accept spec edits yourself without explicit approval.
- **Existing code (brownfield onboarding):** Read `ael doc onboarding` first. Follow its reflexion loop: form a top-down hypothesis → gather bounded facts with `ael scan` → run `ael init` if `.ael/kcl.mod` is missing and write an ownership-only draft → iterate with `ael vet` → add intent-backed `forbids` and deepen by risk → verify with `ael check --strict` and `ael pin` (recording accepted hashes in `.ael/ael.pins`).
- **New project (greenfield, spec-first):** Run `ael init` if `.ael/kcl.mod` is missing, author `.ael/system.k` before code, verify with `ael check`, and add `impl.Bind` as code lands.

Use `ael doc` for the offline reference (`onboarding`, `authoring`, `workflow`, `schema`, `<Kind>`, `rules`, `languages`). AEL 0.3.0 also ships focused workflows via `ael skill list` (`ael-understand`, `ael-init`, `ael-edit`, `ael-code`).

<!-- ael-managed-skill: a14b044534065896 -->
