// Stages docs/plugins.md into sdk/docs/ and copies the built CLI binaries, LICENSE and
// third-party notices into the platform packages, after checking that their metadata matches
// sdk/package.json. `--check` checks only; `--docs [dir]` stages docs/plugins.md only.
import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { PLATFORMS } from "../bin/resolve-binary.mjs";

const sdkDir = fileURLToPath(new URL("..", import.meta.url));
const repoRoot = resolve(sdkDir, "..");

const readJson = (path) => JSON.parse(readFileSync(path, "utf8"));

function fail(message) {
  process.stderr.write(`error: ${message}\n`);
  process.exit(1);
}

function requireNonEmptyFile(path) {
  if (!existsSync(path) || statSync(path).size === 0) fail(`missing or empty file: ${path}`);
}

function checkMetadata() {
  const sdkPkg = readJson(join(sdkDir, "package.json"));
  for (const file of [
    "bin",
    "docs",
    "generated",
    "skills",
    "tsconfig.base.json",
    "README.md",
    "LICENSE",
  ]) {
    if (!sdkPkg.files?.includes(file)) fail(`sdk/package.json: files must include "${file}"`);
  }
  requireNonEmptyFile(join(repoRoot, "docs", "plugins.md"));
  requireNonEmptyFile(join(sdkDir, "skills", "marin-plugin-dev", "SKILL.md"));
  const version = sdkPkg.version;
  const optionalDeps = sdkPkg.optionalDependencies ?? {};
  const expected = Object.values(PLATFORMS)
    .map((p) => p.pkg)
    .sort();
  const actual = Object.keys(optionalDeps).sort();
  if (JSON.stringify(expected) !== JSON.stringify(actual)) {
    fail(
      `optionalDependencies (${actual.join(", ")}) do not match PLATFORMS (${expected.join(", ")})`,
    );
  }
  for (const [key, info] of Object.entries(PLATFORMS)) {
    if (optionalDeps[info.pkg] !== version) {
      fail(`optionalDependencies["${info.pkg}"] (${optionalDeps[info.pkg]}) !== ${version}`);
    }
    const pkgPath = join(sdkDir, "npm", key, "package.json");
    const pkg = readJson(pkgPath);
    if (pkg.name !== info.pkg) fail(`${pkgPath}: name "${pkg.name}" !== "${info.pkg}"`);
    if (pkg.version !== version) fail(`${pkgPath}: version "${pkg.version}" !== "${version}"`);
    if (pkg.os?.[0] !== info.os || pkg.cpu?.[0] !== info.cpu) {
      fail(`${pkgPath}: os/cpu (${pkg.os}/${pkg.cpu}) !== (${info.os}/${info.cpu})`);
    }
    for (const file of [info.bin, "README.md", "LICENSE", "THIRD-PARTY-NOTICES.txt"]) {
      if (!pkg.files?.includes(file)) fail(`${pkgPath}: files must include "${file}"`);
    }
  }
}

function stageDocs(destDir = join(sdkDir, "docs")) {
  const pluginsDoc = join(repoRoot, "docs", "plugins.md");
  requireNonEmptyFile(pluginsDoc);
  mkdirSync(destDir, { recursive: true });
  const destDoc = join(destDir, "plugins.md");
  copyFileSync(pluginsDoc, destDoc);
  process.stdout.write(`staged docs/plugins.md (${statSync(destDoc).size} bytes)\n`);
}

const args = process.argv.slice(2);
checkMetadata();
if (args[0] === "--check") {
  process.stdout.write("platform package metadata ok\n");
  process.exit(0);
}
if (args[0] === "--docs") {
  const destDir = args[1] ? resolve(args[1]) : join(sdkDir, "docs");
  stageDocs(destDir);
  process.exit(0);
}

const binariesAt = args.indexOf("--binaries");
const noticesAt = args.indexOf("--notices");
if (binariesAt < 0 || noticesAt < 0 || !args[binariesAt + 1] || !args[noticesAt + 1]) {
  fail(
    "usage: node scripts/stage-cli.mjs --check | --docs [dir] | --binaries <dir> --notices <file>",
  );
}
const binariesDir = resolve(args[binariesAt + 1]);
const notices = resolve(args[noticesAt + 1]);
const license = join(repoRoot, "LICENSE");
requireNonEmptyFile(notices);
requireNonEmptyFile(license);
stageDocs();

for (const [key, info] of Object.entries(PLATFORMS)) {
  const pkgDir = join(sdkDir, "npm", key);
  const srcBin = join(binariesDir, `cli-${key}`, basename(info.bin));
  requireNonEmptyFile(srcBin);
  const destBin = join(pkgDir, info.bin);
  mkdirSync(dirname(destBin), { recursive: true });
  copyFileSync(srcBin, destBin);
  if (!destBin.endsWith(".exe")) chmodSync(destBin, 0o755);
  copyFileSync(license, join(pkgDir, "LICENSE"));
  copyFileSync(notices, join(pkgDir, "THIRD-PARTY-NOTICES.txt"));
  process.stdout.write(`staged ${info.pkg} (${statSync(destBin).size} bytes)\n`);
}
