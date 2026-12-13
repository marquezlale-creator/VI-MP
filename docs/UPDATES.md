# Updates and release channels

`vimp.exe` updates itself from this repo's GitHub releases (`cli/src/update.rs`). There are two channels:

| Channel | Built from | GitHub release | Tag | Who gets it |
|---|---|---|---|---|
| Stable (default) | `main` | a normal release ("Set as the latest release") | `v0.2.3` | everyone |
| Beta | `develop` | a **pre-release** ("Set as a pre-release") | `v0.2.3-beta.1`, `-beta.2`... | testers who pick Beta |

- Stable asks for `/releases/latest`, which GitHub never points at a pre-release or a draft.
- Beta asks for the last 30 releases (`/releases`) and takes the newest version of all, pre-releases
  included. When the stable `v0.2.3` comes out it is newer than every `v0.2.3-beta.N`, so testers land
  on it too.
- Versions compare as semver: `0.2.3-beta.1 < 0.2.3-beta.2 < 0.2.3-rc.1 < 0.2.3 < 0.2.4-beta.1`.
- Nothing goes backwards: a tester on `0.2.3-beta.2` who goes back to Stable stays there until a stable
  version newer than that comes out (`0.2.3`).

Testers pick the channel in Settings > Updates > Channel, or with `vimp config update_channel beta`
(`stable` to go back). `vimp update --beta` / `--stable` uses a channel for one run.

## Branches

```
feature branches ──> develop ──(beta pre-release v0.2.3-beta.N)──> testers
                        │
                        └──(merge when it is good)──> main ──(release v0.2.3)──> everyone
```

1. Features go into `develop`.
2. To hand testers a build: set `version` in `cli/Cargo.toml` (and `server`, `bot`) to `0.2.3-beta.1` (the
   next stable number with `-beta.N`; it is what the updater compares) and run `cargo update -w` so
   `Cargo.lock` follows, commit and push `develop`.
3. Fixes for testers: `-beta.2`, `-beta.3`... the same way.
4. When it is good: merge `develop` into `main`, set `version` to `0.2.3`, commit and push `main`.
   Stable and Beta both get it.

A push to `main` or `develop` that changes `version` in `cli/Cargo.toml` to one with no tag yet (or
pushing a tag `v<version>` by hand) runs `.github/workflows/release.yml` on GitHub: it builds everything on Windows
(`vimp.exe`, `vimp-server.exe`, `vimp-bot.exe`, `vimp.asi`, and ViceHook from `ACDevkit/vicehook` at a
pinned commit with `third_party/vicehook-patches` applied), runs the Rust tests, packs the zip with
`tools/package-release.ps1`, makes the tag `v<version>` on that commit and publishes the release with
the zip attached. A tag with a `-` suffix
becomes a pre-release; one without becomes a normal release marked latest. The tag must match
`version` in `cli/Cargo.toml`. Release notes come from `docs/releases/<tag>.md` if that file exists
(write it before tagging), otherwise GitHub writes them from the commits; the SHA-256 list is added
at the end. To change the ViceHook commit, edit `VICEHOOK_COMMIT` in the workflow.

The same zip can be built by hand: `tools\build.cmd <ViceHook folder>`, then
`tools\package-release.ps1 -Version 0.2.3 -ViceHook <ViceHook folder>` (the zip lands in `dist\`).

## What a release needs

- One asset named `*-windows-x64.zip`, with `vimp.exe` at its root or inside one folder (as
  `VI-MP-v0.2.3-windows-x64/`), and `SHA256SUMS.txt` beside it (the workflow uploads both).
- Before installing, `vimp.exe` checks the zip's SHA-256 (worked out in `cli/src/update.rs`, no other program)
  against GitHub's digest of the asset and the zip's line in `SHA256SUMS.txt`. Both must agree when both are
  there; a release with neither is refused, and so is a file that does not match (it is deleted).
- Only HTTPS addresses under `https://github.com/bcortezf/VI-MP/releases/download/` are downloaded (GitHub's
  redirect to its download host must be HTTPS too), except in a test with `VIMP_UPDATE_URL` (below).
- Updates replace the files beside `vimp.exe`. Never replaced: `config.ini`, `vimp.ini`, and any file
  already in the `server` folder (`server.cfg`, resources).
- A `vimp.exe` built in the repo (`target\release`) does not update itself.

## Testing an update without GitHub

`VIMP_UPDATE_URL` replaces the API address and `VIMP_FAKE_VERSION` the version vimp.exe believes it is:

```
set VIMP_UPDATE_URL=file:///C:/test/fake-api.json
set VIMP_FAKE_VERSION=0.2.0
vimp update
```

`fake-api.json` is one release object, or a list of them for Beta, with `tag_name`, `prerelease`, and an
asset with `name`, `size`, `digest` (`sha256:...`) and a `browser_download_url` (`file:///...` works, and so does
any host: only while `VIMP_UPDATE_URL` is set). It may also list a `SHA256SUMS.txt` asset. Without a SHA-256 the
update is refused, in a test too.

## Signed releases (ready, off until the owners turn it on)

GitHub's digest and `SHA256SUMS.txt` show a download is the file the release lists, but anyone who can publish a
release in the repository can list any file. A release key closes that (the idea comes from sixm's signed update
manifest):

1. `vimp release-key` prints a pair: the secret half goes into the repository secret `RELEASE_SIGNING_KEY` and
   nowhere else; the public half into `RELEASE_KEY` in `cli/src/update.rs`.
2. With the secret set, `release.yml` signs `SHA256SUMS.txt` (`vimp sign-file`) and publishes
   `SHA256SUMS.txt.sig` beside it.
3. A `vimp.exe` built with `RELEASE_KEY` set installs an update only if `SHA256SUMS.txt` carries that key's Ed25519
   signature; one without the signature, or with another, is refused before anything is downloaded.

While `RELEASE_KEY` is empty nothing changes. Turn it on with a release that already carries the key, so the
versions after it check.

