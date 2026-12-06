import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { PLATFORMS } from "../bin/resolve-binary.mjs";

const sdkDir = fileURLToPath(new URL("..", import.meta.url));
const repoRoot = resolve(sdkDir, "..");

function readJson(path) {
  return JSON.parse(readFileSync(path, "utf8"));
}

function fail(message) {
  process.stderr.write(`error: ${message}\n`);
  process.exit(1);
}

function checkMetadata() {
  const sdkPkg = readJson(join(sdkDir, "package.json"));
  const version = sdkPkg.version;
  if (!version) fail("sdk/package.json is missing version");

  if (!existsSync(join(sdkDir, "bin", "marin-plugin.mjs"))) {
    fail("sdk/bin/marin-plugin.mjs is missing");
  }
  if (sdkPkg.bin?.["marin-plugin"] !== "./bin/marin-plugin.mjs") {
    fail('sdk/package.json bin["marin-plugin"] must point to ./bin/marin-plugin.mjs');
  }
  if (sdkPkg.bin?.["marin-plugin-sdk"] !== "./bin/marin-plugin.mjs") {
    fail('sdk/package.json bin["marin-plugin-sdk"] must point to ./bin/marin-plugin.mjs');
  }

  const optionalDeps = sdkPkg.optionalDependencies ?? {};
  const expectedPkgs = Object.values(PLATFORMS)
    .map((p) => p.pkg)
    .sort();
  const actualPkgs = Object.keys(optionalDeps).sort();
  if (JSON.stringify(expectedPkgs) !== JSON.stringify(actualPkgs)) {
    fail(
      `sdk/package.json optionalDependencies keys (${actualPkgs.join(", ")}) ` +
        `do not match PLATFORMS (${expectedPkgs.join(", ")})`,
    );
  }

  for (const [key, info] of Object.entries(PLATFORMS)) {
    if (optionalDeps[info.pkg] !== version) {
      fail(
        `sdk/package.json optionalDependencies["${info.pkg}"] (${optionalDeps[info.pkg]}) ` +
          `does not match sdk version (${version})`,
      );
    }
    const pkgPath = join(sdkDir, "npm", key, "package.json");
    if (!existsSync(pkgPath)) {
      fail(`missing ${pkgPath}`);
    }
    const pkg = readJson(pkgPath);
    if (pkg.name !== info.pkg) {
      fail(`${pkgPath}: name "${pkg.name}" !== "${info.pkg}"`);
    }
    if (pkg.version !== version) {
      fail(`${pkgPath}: version "${pkg.version}" !== "${version}"`);
    }
    if (pkg.os?.[0] !== info.os || pkg.cpu?.[0] !== info.cpu) {
      fail(`${pkgPath}: os/cpu (${pkg.os}/${pkg.cpu}) !== (${info.os}/${info.cpu})`);
    }
    for (const requiredFile of [
      info.bin,
      "README.md",
      "LICENSE",
      "THIRD-PARTY-NOTICES.txt",
      "licenses",
    ]) {
      if (!pkg.files?.includes(requiredFile)) {
        fail(`${pkgPath}: files must include "${requiredFile}"`);
      }
    }
  }
}

function parseArgs(argv) {
  let checkOnly = false;
  let binariesDir = null;
  let noticesPath = null;

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--check") {
      checkOnly = true;
    } else if (arg === "--binaries") {
      binariesDir = argv[++i] ?? fail("--binaries requires a directory path");
    } else if (arg === "--notices") {
      noticesPath = argv[++i] ?? fail("--notices requires a file path");
    } else {
      fail(`unknown argument: ${arg}`);
    }
  }
  return { checkOnly, binariesDir, noticesPath };
}

function requireNonEmptyFile(path) {
  if (!existsSync(path) || statSync(path).size === 0) {
    fail(`missing or empty required file: ${path}`);
  }
}

const { checkOnly, binariesDir, noticesPath } = parseArgs(process.argv.slice(2));
checkMetadata();

if (checkOnly) {
  process.stdout.write("platform package metadata ok\n");
  process.exit(0);
}

if (!binariesDir || !noticesPath) {
  fail("usage: node scripts/stage-cli.mjs --check | --binaries <dir> --notices <file>");
}

const resolvedBinaries = resolve(binariesDir);
const resolvedNotices = resolve(noticesPath);
const rootLicense = join(repoRoot, "LICENSE");
const sucraseLicense = join(
  repoRoot,
  "crates",
  "marin-plugin-host",
  "vendor",
  "licenses",
  "sucrase.txt",
);

requireNonEmptyFile(resolvedNotices);
requireNonEmptyFile(rootLicense);
requireNonEmptyFile(sucraseLicense);

for (const [key, info] of Object.entries(PLATFORMS)) {
  const pkgDir = join(sdkDir, "npm", key);
  const binName = basename(info.bin);
  const candidates = [
    join(resolvedBinaries, `cli-${key}`, binName),
    join(resolvedBinaries, key, binName),
  ];
  const srcBin = candidates.find((p) => existsSync(p));
  if (!srcBin) {
    fail(`missing built binary for ${key} (looked in ${candidates.join(", ")})`);
  }
  requireNonEmptyFile(srcBin);

  const destBin = join(pkgDir, info.bin);
  mkdirSync(dirname(destBin), { recursive: true });
  copyFileSync(srcBin, destBin);
  if (process.platform !== "win32" && !binName.endsWith(".exe")) {
    chmodSync(destBin, 0o755);
  }

  copyFileSync(rootLicense, join(pkgDir, "LICENSE"));
  copyFileSync(resolvedNotices, join(pkgDir, "THIRD-PARTY-NOTICES.txt"));

  const licensesDir = join(pkgDir, "licenses");
  mkdirSync(licensesDir, { recursive: true });
  copyFileSync(sucraseLicense, join(licensesDir, "sucrase.txt"));

  for (const checkPath of [
    destBin,
    join(pkgDir, "README.md"),
    join(pkgDir, "LICENSE"),
    join(pkgDir, "THIRD-PARTY-NOTICES.txt"),
    join(licensesDir, "sucrase.txt"),
  ]) {
    requireNonEmptyFile(checkPath);
  }
  process.stdout.write(`staged ${info.pkg} (${statSync(destBin).size} bytes)\n`);
}
