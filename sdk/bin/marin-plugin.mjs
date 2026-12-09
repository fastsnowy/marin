#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { chmodSync } from "node:fs";
import { resolveBinary } from "./resolve-binary.mjs";

let binPath;
try {
  binPath = resolveBinary();
} catch (err) {
  const message = err instanceof Error ? err.message : String(err);
  process.stderr.write(`error: ${message}\n`);
  process.exit(1);
}

const args = process.argv.slice(2);
let result = spawnSync(binPath, args, { stdio: "inherit" });

if (
  result.error &&
  "code" in result.error &&
  result.error.code === "EACCES" &&
  process.platform !== "win32"
) {
  try {
    chmodSync(binPath, 0o755);
    result = spawnSync(binPath, args, { stdio: "inherit" });
  } catch {
    // Keep the original spawn error below.
  }
}

if (result.error) {
  process.stderr.write(`error: failed to execute ${binPath}: ${result.error.message}\n`);
  process.exit(1);
}

if (result.signal) {
  process.kill(process.pid, result.signal);
}

process.exit(result.status ?? 1);
