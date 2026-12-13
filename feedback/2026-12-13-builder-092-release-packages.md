# Releases that run without a checkout

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-13
- **Commit:** the commit that adds this note (`feat/release-packages`)
- **Status:** done; decided by visionary: numbered releases with downloads, the first one after the UI basics

## Why

There were no releases, and a `tj` moved out of its checkout could not serve or build a web app: it
looked for the web host and runtime in the folder it was compiled in.

## What it is

- `tj` looks in `TJ_HOME`, then in its own folder, then in that checkout. `tj dev`, `tj serve --web` and
  `tj build` now share this one rule; the first two ignored `TJ_HOME` before.
- `scripts/release.sh` packs Windows x86_64 and Linux x86_64, arm64 and armv7, with checksums. Nothing is
  published without `--publish`, and then only from the latest `main`, with a version not used before.
- A released `tj --version` names its commit.

## Checked

Each package was unpacked elsewhere. Windows and Linux x86_64 served a changed `index.html` from their own
folder; Windows also built a web app. The ARM ones only printed their version, under emulation.

An independent review found that an untracked file in `hosts/web` would have been packed and published. The
packages now take those files from git: one was left there on purpose, and it was in none of the four.

## Case against

- **Built on one PC, not by a workflow**, so a release rests on that PC. It costs no CI and adds no
  workflow; the checksums catch a damaged download, not a bad builder.
- **`tj` grows 2 KB**, within its budget. Devices do not change.

## Not done

- **Phone builds** still need a checkout of the same version: Gradle and Xcode compile the runtime.
- **No macOS package**: `tj` would have to be built on a Mac.
- **Windows may warn** about a downloaded `tj.exe`, as it is not signed.
- **Before the first release:** raise the version, and add the licence texts of the Rust crates inside
  `tj`, which most of them ask for in a binary.
