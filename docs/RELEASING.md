# Making a release

A release here is a **testnet preview** for people to download and try. It is
a draft on GitHub until someone publishes it by hand.

The division of work:

| Where | What happens |
|---|---|
| GitHub Actions, every push | The tests that need no network or nodes (`.github/workflows/ci.yml`). |
| GitHub Actions, on a version tag | The same tests on the tagged commit, then an empty **draft pre-release** with the notes template (`.github/workflows/release.yml`). No installers are built there. |
| The maintainer's computer | The Windows installers are built, **signed**, checksummed and attached to that draft (`tools\release.ps1`). |
| GitHub, by hand | Read the draft, finish the notes, publish. |

Signing is done on the maintainer's computer because that is where the
signing key is. No signing secret is stored in GitHub and none is needed
there.

## One-time setup on the release computer

1. **Signing settings.** Copy `src-tauri\tauri.signing.example.json` to
   `src-tauri\tauri.signing.json` and fill in the path to `signtool.exe`, the
   SHA-1 thumbprint of the code-signing certificate and the timestamp server
   of the certificate's issuer. The file is ignored by git: it describes one
   machine. It contains no secret (a thumbprint identifies a certificate; it
   is not the key), but it should still stay local.

   Tauri runs that command once for the program and once for each installer,
   replacing `%1` with the file. It is the plain `signtool sign` call:

   ```
   signtool sign /fd SHA256 /td SHA256 /sha1 <thumbprint> /tr <timestamp server> <file>
   ```

2. **GitHub CLI.** `gh auth login`, once, for uploading.

## Each release

1. Set the version in `src-tauri/tauri.conf.json`, `package.json` and the
   workspace `Cargo.toml` (all three; the tag must equal the first). Commit.
2. Tag and push:

   ```
   git tag v0.1.0
   git push origin main v0.1.0
   ```

   GitHub Actions tests the tagged commit and opens the draft pre-release.
   Create the tag with git as shown, not through "Draft a new release" on
   GitHub: a release made there first is published at once, without the
   notes template or the pre-release mark, and the workflow will not
   replace it.
3. On the release computer, on that same commit, with `npm run tauri dev`
   stopped and the signing key available (a cloud or token certificate
   usually needs its own application signed in first):

   ```
   tools\release.ps1 -Upload
   ```

   The script refuses to build from uncommitted changes or an untagged
   commit, and refuses to start while the development server is running
   (it reinstalls `node_modules`, which that server has open). It runs the
   tests, builds, signs, then **checks the signatures itself**: each
   installer, and, where 7-Zip is installed, the program packed inside each
   one. It stops if any is not validly signed. It writes `SHA256SUMS.txt`
   and attaches the installers and that file to the draft. If Actions has
   not created the draft yet, the script creates it.

   If the build finished but the upload did not happen,
   `tools\release.ps1 -SkipBuild -Upload` checks and attaches what is
   already in `target\release\bundle` without building again.

   Two things that look wrong and are not. The loose
   `target\release\evrlight-desktop.exe` is always unsigned afterwards:
   Tauri signs a copy for each installer and then puts the original back.
   And GitHub serves attached files with spaces turned into dots
   (`EvrLight.Desktop_…`), which is why the checksum file uses those names.
4. On GitHub, open the draft. Replace the placeholder in the notes with what
   changed. Download the installer from the draft and install it once on a
   machine that has never had the application (see the checklist below).
   Then publish.

Trying the packaging without a tag or a signature:

```
tools\release.ps1 -Unsigned -AllowDirty -SkipTests
```

## Before publishing: by hand

Nothing automatic covers these. Do them on the downloaded file, not on the
build folder.

- [ ] File properties → Digital Signatures shows the expected signer and a
      timestamp.
- [ ] `EvrLight.Desktop_<version>_x64-setup.exe` installs without
      administrator rights and the application starts from the Start menu.
- [ ] The Dashboard shows the Evrmore node as working and a relay connected
      (a fresh copy needs no configuration to browse listings).
- [ ] Settings → A second copy on this computer → Open this copy starts a
      second window named for the profile.
- [ ] Uninstalling **without** ticking "Delete the application data" leaves
      `%APPDATA%\org.evrlight.desktop.testnet` in place.

## What has and has not been tried

- **Tried, on Windows 11:** both installers are produced (`.msi` about 10 MB,
  setup `.exe` about 6 MB); the release program starts under a profile name,
  shows the embedded interface, reaches the public Evrmore endpoint and
  relay, refuses commands outside its allow-list, and opens a second profile
  from Settings; `tools\release.ps1` in `-Unsigned` mode under Windows
  PowerShell 5.1, including its signature report and checksum file.
- **Run on GitHub:** the test workflow on a push, and the tag workflow on a
  version tag, which both left an existing release alone and, on a later
  run, created the draft pre-release itself.
- **A signed build, once (0.1.0):** both installers, the uninstaller, the
  installer's helper libraries and the program inside each installer carry
  a valid, timestamped signature. The files were attached to the draft,
  downloaded again and matched their checksums.
- **What went wrong on that first run**, and is fixed in the script:
  it started while the development server was running, and `npm ci` gutted
  `node_modules` before failing; and after a good build it refused to
  upload because it checked the loose program file, which is never signed.
  The upload was then done by hand. The corrected script has been run in
  its check-only form against that signed build, and its refusal to start
  was checked with the port occupied.
- **Not tried:** running either installer; the corrected script building,
  signing and uploading in one go; installing a newer version over an
  older one.

## Other platforms

**macOS: not set up, and the application has never been built or run
there.** A Tauri application for macOS has to be built on macOS. The likely
route, given that signing must happen on the maintainer's own machine, is to
build an unsigned `.app` on a GitHub macOS runner, download it, and sign and
notarize it off the Mac with a Developer ID certificate and an App Store
Connect API key (tools such as `rcodesign` do this from Linux or Windows).
None of that has been attempted. Until it has, there is no macOS download.

**Linux: not set up, never built or run.** Linux packages are normally
unsigned, so a runner could build them, but the credential-store path on
Linux is untested (see `LIMITATIONS.md`).

## Not included

- **No automatic updates.** Testers download each release themselves.
  Tauri's updater needs its own signing key and an update feed.
- **No reproducible build.** Two builds of the same commit are not
  byte-identical, so the published checksums identify the files that were
  released; they do not let someone else rebuild and compare.
