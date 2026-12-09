import { createRequire } from "node:module";
import { dirname, join } from "node:path";

/** @type {Record<string, { pkg: string; bin: string; os: string; cpu: string }>} */
export const PLATFORMS = {
  "darwin-arm64": {
    pkg: "@fastsnowy/marin-plugin-darwin-arm64",
    bin: "bin/marin-plugin",
    os: "darwin",
    cpu: "arm64",
  },
  "linux-x64": {
    pkg: "@fastsnowy/marin-plugin-linux-x64",
    bin: "bin/marin-plugin",
    os: "linux",
    cpu: "x64",
  },
  "win32-x64": {
    pkg: "@fastsnowy/marin-plugin-win32-x64",
    bin: "bin/marin-plugin.exe",
    os: "win32",
    cpu: "x64",
  },
};

const defaultRequire = createRequire(import.meta.url);

/**
 * Resolves the native `marin-plugin` executable path for the given platform and architecture.
 *
 * @param {{
 *   platform?: string;
 *   arch?: string;
 *   env?: Record<string, string | undefined>;
 *   resolvePackageJson?: (specifier: string) => string;
 * }} [options]
 * @returns {string}
 */
export function resolveBinary(options = {}) {
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  const env = options.env ?? process.env;
  const resolvePackageJson = options.resolvePackageJson ?? ((spec) => defaultRequire.resolve(spec));

  const override = env.MARIN_PLUGIN_BINARY?.trim();
  if (override) {
    return override;
  }

  const key = `${platform}-${arch}`;
  const target = PLATFORMS[key];
  if (!target) {
    const supported = Object.keys(PLATFORMS).join(", ");
    throw new Error(
      `Unsupported platform ${key} for marin-plugin CLI (supported: ${supported}). ` +
        "Build it from source (cargo build --release -p marin-plugins --bin marin-plugin) and set MARIN_PLUGIN_BINARY to its path.",
    );
  }

  let pkgJsonPath;
  try {
    pkgJsonPath = resolvePackageJson(`${target.pkg}/package.json`);
  } catch {
    throw new Error(
      `Optional platform package ${target.pkg} is not installed. ` +
        "Reinstall dependencies without --no-optional / --omit=optional, or set MARIN_PLUGIN_BINARY.",
    );
  }

  return join(dirname(pkgJsonPath), target.bin);
}
