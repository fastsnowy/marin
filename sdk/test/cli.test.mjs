import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { PLATFORMS, resolveBinary } from "../bin/resolve-binary.mjs";

const sdkRoot = fileURLToPath(new URL("..", import.meta.url));
const cliLauncher = join(sdkRoot, "bin", "marin-plugin.mjs");
const stageScript = join(sdkRoot, "scripts", "stage-cli.mjs");

describe("marin-plugin CLI launcher", () => {
  it("maps supported OS/arch pairs to optional platform packages", () => {
    assert.deepEqual(Object.keys(PLATFORMS).sort(), ["darwin-arm64", "linux-x64", "win32-x64"]);

    const resolved = resolveBinary({
      platform: "darwin",
      arch: "arm64",
      env: {},
      resolvePackageJson: (spec) => {
        assert.equal(spec, "@fastsnowy/marin-plugin-darwin-arm64/package.json");
        return "/fake/node_modules/@fastsnowy/marin-plugin-darwin-arm64/package.json";
      },
    });
    assert.equal(
      resolved,
      join("/fake/node_modules/@fastsnowy/marin-plugin-darwin-arm64", "bin/marin-plugin"),
    );

    const winResolved = resolveBinary({
      platform: "win32",
      arch: "x64",
      env: {},
      resolvePackageJson: (spec) => {
        assert.equal(spec, "@fastsnowy/marin-plugin-win32-x64/package.json");
        return "/fake/node_modules/@fastsnowy/marin-plugin-win32-x64/package.json";
      },
    });
    assert.equal(
      winResolved,
      join("/fake/node_modules/@fastsnowy/marin-plugin-win32-x64", "bin/marin-plugin.exe"),
    );
  });

  it("honors MARIN_PLUGIN_BINARY override regardless of platform", () => {
    const resolved = resolveBinary({
      platform: "freebsd",
      arch: "riscv64",
      env: { MARIN_PLUGIN_BINARY: "/custom/marin-plugin" },
      resolvePackageJson: () => {
        throw new Error("should not resolve package when override is set");
      },
    });
    assert.equal(resolved, "/custom/marin-plugin");
  });

  it("reports a clear error on unsupported platforms or missing optional packages", () => {
    assert.throws(
      () =>
        resolveBinary({
          platform: "darwin",
          arch: "x64",
          env: {},
          resolvePackageJson: () => "/unused",
        }),
      /Unsupported platform darwin-x64.*MARIN_PLUGIN_BINARY/,
    );

    assert.throws(
      () =>
        resolveBinary({
          platform: "linux",
          arch: "x64",
          env: {},
          resolvePackageJson: () => {
            throw new Error("Cannot find module");
          },
        }),
      /@fastsnowy\/marin-plugin-linux-x64 is not installed/,
    );
  });

  it("executes the resolved binary and forwards arguments and exit code", () => {
    if (process.platform === "win32") return;
    const scratch = mkdtempSync(join(tmpdir(), "marin-sdk-cli-"));
    try {
      const fakeBin = join(scratch, "fake-marin-plugin");
      writeFileSync(
        fakeBin,
        '#!/usr/bin/env sh\necho "args:$*"\nif [ "$1" = "fail" ]; then exit 2; fi\nexit 0\n',
      );
      chmodSync(fakeBin, 0o755);

      const ok = spawnSync(process.execPath, [cliLauncher, "validate", "./my-plugin"], {
        env: { ...process.env, MARIN_PLUGIN_BINARY: fakeBin },
        encoding: "utf8",
      });
      assert.equal(ok.status, 0, ok.stderr);
      assert.equal(ok.stdout.trim(), "args:validate ./my-plugin");

      const fail = spawnSync(process.execPath, [cliLauncher, "fail"], {
        env: { ...process.env, MARIN_PLUGIN_BINARY: fakeBin },
        encoding: "utf8",
      });
      assert.equal(fail.status, 2);
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });

  it("verifies platform package versions and metadata via stage-cli.mjs --check", () => {
    const res = spawnSync(process.execPath, [stageScript, "--check"], {
      cwd: sdkRoot,
      encoding: "utf8",
    });
    assert.equal(res.status, 0, `${res.stdout}\n${res.stderr}`);
  });

  it("stages docs/plugins.md and bundles the external agent skill", () => {
    const scratch = mkdtempSync(join(tmpdir(), "marin-sdk-docs-"));
    try {
      const docsOut = join(scratch, "docs");
      const res = spawnSync(process.execPath, [stageScript, "--docs", docsOut], {
        cwd: sdkRoot,
        encoding: "utf8",
      });
      assert.equal(res.status, 0, `${res.stdout}\n${res.stderr}`);
      const staged = join(docsOut, "plugins.md");
      assert.ok(existsSync(staged), "staged docs/plugins.md should exist");
      assert.equal(
        readFileSync(staged, "utf8"),
        readFileSync(join(resolve(sdkRoot, ".."), "docs", "plugins.md"), "utf8"),
      );

      const skillPath = join(sdkRoot, "skills", "marin-plugin-dev", "SKILL.md");
      assert.ok(existsSync(skillPath), "bundled SKILL.md should exist");
      assert.match(readFileSync(skillPath, "utf8"), /^---\nname: marin-plugin-dev\n/);
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});
