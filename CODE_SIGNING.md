# Code Signing Policy

Free code signing provided by SignPath.io, certificate by SignPath Foundation

## Scope

This policy applies to the Windows release artifacts built from the public repository [`fastsnowy/marin`](https://github.com/fastsnowy/marin):

- **Signed binary:** `marin.exe` (distributed inside `marin-<tag>-windows-x86_64.zip`)
- **Excluded third-party files:** Bundled LGPL FFmpeg DLLs (`*.dll`) are third-party components and are not signed under this policy.

## Build and Release Process

- All signed binaries are built and packaged exclusively through GitHub Actions (`.github/workflows/release.yml`, `build-windows` job) from tagged commits in this repository.
- Binaries built locally on developer machines are never signed or distributed as official releases.

## Team Roles and Access Control

- **Committers & Reviewers:** Project maintainer (`@fastsnowy`). All external pull requests require maintainer review before merging.
- **Approvers:** Project maintainer (`@fastsnowy`), authorized to approve release signing requests in SignPath.
- All maintainers, committers, reviewers, and approvers use two-factor authentication (2FA) on both GitHub and SignPath.

## Privacy Policy

`marin` does not collect, store, or transmit telemetry, usage analytics, or personal user data. Network communication occurs only with servers explicitly configured by the user (such as Mirakurun, EPGStation, or KonomiTV) and with GitHub when the user installs or updates plugins.
