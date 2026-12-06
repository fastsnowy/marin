export interface PlatformEntry {
  pkg: string;
  bin: string;
  os: string;
  cpu: string;
}

export const PLATFORMS: Record<string, PlatformEntry>;

export interface ResolveBinaryOptions {
  platform?: string;
  arch?: string;
  env?: Record<string, string | undefined>;
  resolvePackageJson?: (specifier: string) => string;
}

export function resolveBinary(options?: ResolveBinaryOptions): string;
