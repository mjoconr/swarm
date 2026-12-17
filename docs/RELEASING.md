# Releasing

A `v*` tag runs the Release workflow and publishes a GitHub Release.
A manual run of that workflow (`workflow_dispatch`) only uploads build
artifacts; it does not publish a release. Do not create a tag until the
signing secrets below are set if the disk images should be notarized.

`SHA256SUMS` lists every file on the release.

## Files

| File | What it is |
| --- | --- |
| `swarm`, `swarm-headless` | Linux x86-64 binaries |
| `swarm.exe` | Windows binary. Statically linked, so it needs no DLLs |
| `Swarm-x86_64-windows-setup.exe` | Unsigned Inno Setup installer. Installs `swarm.exe` to Program Files, adds a Start Menu shortcut and an uninstaller |
| `Swarm-x86_64-apple-darwin.app.zip`, `Swarm-aarch64-apple-darwin.app.zip` | `Swarm.app` for that Mac architecture. The in-app updater installs this |
| `Swarm-x86_64-apple-darwin.dmg`, `Swarm-aarch64-apple-darwin.dmg` | Drag-install disk image: `Swarm.app` and a link to Applications |

There is one disk image per architecture. Both Mac builds run on the
Apple Silicon runner; the x86_64 app is cross-compiled there, and the
artifact names are unchanged. The app inside the zip is signed with the
same identity as the disk image when signing is configured. `ditto` builds
the zip, so each file keeps its mode. The package script checks that
`Contents/MacOS/swarm` is still executable after a round trip through the zip.

Do not also publish `Swarm-x86_64-apple-darwin.zip` or
`Swarm-aarch64-apple-darwin.zip`. See below.

## macOS updates from 4.0.5 through 4.0.8

Those releases unpack an update by writing each zip entry as a normal
file. `std::fs::write` uses mode 0644. The mode stored in the zip
(`Contents/MacOS/swarm` is 0755; `zipinfo` shows `-rwxr-xr-x`) is never
read. The staged copy and the copy swapped into `/Applications` are
both 0644, and Finder reports that Swarm.app can't be opened. The
signature still verifies. `chmod +x` on `Contents/MacOS/swarm` makes
that broken copy open. Nothing those builds look at — the Unix mode,
a symlink, an extra field — puts the execute bit back, and the install
helper copies the staged tree with `ditto` and only then runs
`codesign --verify`. A zip that still verifies is installed, executable
bit or not.

The zip is published as `Swarm-<arch>-apple-darwin.app.zip`. Releases
4.0.5–4.0.8 look only for `Swarm-<arch>-apple-darwin.zip`. They find no
update, they do not replace the installed app, and they keep running.
Install the disk image by hand once. A Mac already running this release,
or anything newer, installs the next one itself: the unpacker restores
the mode, forces `Contents/MacOS` to be executable, and will not swap in
a stage that fails that check or `codesign --verify`.

There is no in-app updater before 4.0.5. Those installs already use the
disk image.

Linux is not affected. The payload is the `swarm` or `swarm-headless`
binary, and the install helper runs `chmod 755` on it, including in
4.0.5–4.0.8. Windows has no Unix execute bit; the installer is started
by path. Both keep updating with no extra step.

## macOS signing secrets

Signing needs the Developer ID certificate and one complete notarization
set. The App Store Connect API key is the one to use. The Apple ID and
an app-specific password are only the alternative, for a machine that
does not have an API key.

Set each secret from a file. `gh secret set` reads the file and the
value does not appear on the command line or in shell history. Do not
pass the value as an argument. Leaving off `< file` makes the command
prompt instead, which is the same idea for a short value you would
rather not write into a file.

### Certificate

These three are always required for a signed build.

| Secret | Value |
| --- | --- |
| `MACOS_CERT_P12_BASE64` | Base64 of the exported Developer ID Application `.p12` |
| `MACOS_CERT_PASSWORD` | Password chosen when exporting that `.p12` |
| `APPLE_TEAM_ID` | `D4M4UVCKA6` |

The identity must be a Developer ID Application certificate for team
`D4M4UVCKA6`, and the private key must be on this Mac.

1. Open Keychain Access.
2. Select the login keychain, then **My Certificates**.
3. Find **Developer ID Application: … (D4M4UVCKA6)**. It needs a private
   key nested under the certificate. A certificate without that key
   cannot sign.
4. Select the certificate. **File → Export Items…**
5. Choose **Personal Information Exchange (.p12)** and save it outside
   this repository.
6. Choose a password. Put that password in a file outside the
   repository, and put `D4M4UVCKA6` in another. Those files are
   `MACOS_CERT_PASSWORD` and `APPLE_TEAM_ID`.

```
base64 -i /path/to/Certificates.p12 > /path/to/Certificates.p12.b64
chmod 600 /path/to/Certificates.p12.b64 /path/to/cert-password.txt /path/to/team-id.txt
gh secret set MACOS_CERT_P12_BASE64 -R mjoconr/swarm < /path/to/Certificates.p12.b64
gh secret set MACOS_CERT_PASSWORD -R mjoconr/swarm < /path/to/cert-password.txt
gh secret set APPLE_TEAM_ID -R mjoconr/swarm < /path/to/team-id.txt
```

Delete the `.p12`, the base64 file, and the password file once the
secrets are stored. Do not commit them.

### Notarization with an API key

This is the path to set up. In App Store Connect, open **Users and
Access → Integrations → App Store Connect API**. The key file is named
`AuthKey_<Key ID>.p8`. The key ID is those ten characters. The issuer ID
is the UUID shown on that page.

| Secret | Value |
| --- | --- |
| `APPLE_API_KEY_P8` | Raw contents of the `.p8` file, not base64 |
| `APPLE_API_KEY_ID` | The key ID from the file name |
| `APPLE_API_ISSUER` | The issuer ID |

Put the key ID and the issuer ID in their own files, then:

```
chmod 600 AuthKey_XXXX.p8 /path/to/key-id.txt /path/to/issuer.txt
gh secret set APPLE_API_KEY_P8 -R mjoconr/swarm < AuthKey_XXXX.p8
gh secret set APPLE_API_KEY_ID -R mjoconr/swarm < /path/to/key-id.txt
gh secret set APPLE_API_ISSUER -R mjoconr/swarm < /path/to/issuer.txt
```

Delete the `.p8` from disk once the secret is stored. Do not commit it.
The workflow writes it to a temporary file, mode `600`, and deletes that
file afterwards.

### Alternative: Apple ID

Use this only when there is no API key. The Apple ID needs two-factor
authentication. Create the app-specific password at
[appleid.apple.com](https://appleid.apple.com), under **Sign-In and
Security → App-Specific Passwords**.

| Secret | Value |
| --- | --- |
| `APPLE_ID` | Apple ID email |
| `APPLE_APP_PASSWORD` | The app-specific password |

```
chmod 600 /path/to/apple-id.txt /path/to/app-password.txt
gh secret set APPLE_ID -R mjoconr/swarm < /path/to/apple-id.txt
gh secret set APPLE_APP_PASSWORD -R mjoconr/swarm < /path/to/app-password.txt
```

If both the API key and the Apple ID are set, notarization uses the API
key. A half-set group (one API key secret without the other two, or one
of the Apple ID secrets without the other) fails the tag or manual run.

## What the workflow does

When the certificate secrets and one notarization set are complete, each
Mac build:

1. Imports the `.p12` into a temporary keychain, then deletes the keychain
   and the decoded certificate afterwards (including when the job fails).
2. Signs `Swarm.app` with the Developer ID Application identity, the
   hardened runtime, a secure timestamp, and
   `packaging/macos/entitlements.plist`.
3. Notarizes with `xcrun notarytool submit --key <p8> --key-id <id> --issuer <issuer> --wait`,
   or with `--apple-id` and `--password` when there is no API key, then
   `xcrun stapler staple`. The `.p8` is removed after that.
4. Puts that signed app in the zip.
5. Builds the DMG, signs it, notarizes it, and staples it.
6. Runs `codesign --verify --deep --strict` on the app and the DMG, and
   `xcrun stapler validate` on the stapled DMG. When `spctl` is installed
   it also runs `spctl -a -vvv -t install` and fails unless that assessment
   says the DMG was accepted and notarized. GitHub-hosted macOS runners
   have no `spctl`; the job warns and relies on the codesign and stapler
   checks. `syspolicy_check distribution` runs when that tool is present,
   and its result does not fail the job. If codesign, stapler, or a
   present `spctl` check fails, the job fails.

The entitlements are the hardened-runtime ones this app needs, not the
App Sandbox:

- `com.apple.security.device.audio-input` — the microphone. Calls capture
  it with Core Audio (`cpal`), and `app/src/camera_macos.m` also requests
  microphone permission. `NSMicrophoneUsageDescription` is already written
  into `Info.plist` by `tools/build-macos.sh`. Signing refuses to continue
  if that key is missing.
- `com.apple.security.device.camera` — the camera (`AVFoundation`).

Screen sharing uses ScreenCaptureKit. macOS asks the user because
`NSScreenCaptureUsageDescription` is in `Info.plist`; there is no
hardened-runtime entitlement for that. Networking is ordinary UDP on a
non-sandboxed app, so it has no network entitlement. The binary is static
Rust plus Apple system frameworks (Slint's software renderer), so the
signature does not disable library validation or allow JIT.

When none of the signing secrets are set (a fork, a manual run before
the commands above have been run, or a tag pushed too early), the Mac
job prints a warning and still succeeds. It builds an unsigned DMG, and
the app in the zip keeps the ad-hoc signature from `tools/build-macos.sh`.
Gatekeeper will quarantine that build. Secret values are never printed.

Pull requests always take that unsigned path. The workflow does not pass
the signing secrets into a pull request, and it does not publish a
release from one. The unsigned disk images and the Windows installer are
uploaded as workflow artifacts.

When a tag or a manual run has a partial or inconsistent set (the
certificate without notarization, a notarization set without the
certificate, or only some of the secrets in either group), the job
fails and names the missing secrets. It does not publish that build as
unsigned.

The Windows installer does not use a certificate. It is always unsigned.
SmartScreen can warn, the same way it does for `swarm.exe`.
`/CURRENTUSER` installs it under the user's own folder
(`AppData\Local\Programs\Swarm`) so a later silent update does not ask
for an administrator password. Without that, an update of a Program
Files install can show the Windows consent prompt.

## Update signatures

The desktop app installs a newer release by itself. It only accepts a
file from `mjoconr/swarm`, and it checks the file against `SHA256SUMS`
over HTTPS. Once a public key is built in, it also requires
`SHA256SUMS.minisig`, a minisign signature of that list. A draft or a
pre-release is ignored. A tag build stamps `SWARM_RELEASE_VERSION` from
the tag, so the binary knows which release it is even when
`Cargo.toml` still says an older patch.

The Mac About box shows that short version and then the build number
in brackets, as in "Version 4.0.9 (152)". `CFBundleShortVersionString`
stays the tag. `CFBundleVersion` is `SWARM_BUILD_NUMBER`, which the
workflow sets from `github.run_number`, so the number only goes up.
A build that is not on Actions uses 0. The iPhone app writes the same
two strings. The updater still compares the short version only.

The secret is `SWARM_MINISIGN_SECRET`. It is the whole secret-key file
from minisign, generated with no password so the workflow can sign
without a prompt. The matching public key is committed as
`packaging/update/minisign.pub`. Until that file is a real key, the
workflow publishes the hash list only, and the app checks the hash
only. Set the secret and commit the public key before the first release
that should require a signature. That release has to be signed: the
binary that contains the public key is what checks the next one.

Install minisign, then, outside this repository:

```
minisign -G -W -p /path/to/minisign.pub -s "$HOME/swarm-update.key"
chmod 600 "$HOME/swarm-update.key" /path/to/minisign.pub
cp /path/to/minisign.pub packaging/update/minisign.pub
gh secret set SWARM_MINISIGN_SECRET -R mjoconr/swarm < "$HOME/swarm-update.key"
```

`-W` leaves the secret key without a password. The GitHub secret is
what protects it. Commit `packaging/update/minisign.pub` only. Do not
commit `swarm-update.key`. Delete your copy once the secret is stored.

The workflow checks that the signature it just made verifies with the
committed public key. A secret that doesn't match that file fails the
release. A pull request never receives the secret.
