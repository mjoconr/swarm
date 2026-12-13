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
| `Swarm-x86_64-apple-darwin.zip`, `Swarm-aarch64-apple-darwin.zip` | `Swarm.app` for that Mac architecture |
| `Swarm-x86_64-apple-darwin.dmg`, `Swarm-aarch64-apple-darwin.dmg` | Drag-install disk image: `Swarm.app` and a link to Applications |

There is one disk image per architecture because the two Mac builds run
on different runners. The app inside the zip is signed with the same
identity as the disk image when signing is configured.

## macOS signing secrets

The workflow reads five GitHub Actions secrets. Set them on
`mjoconr/swarm` with `gh secret set`. It prompts for the value, so the
secret does not go into shell history. Do not pass the value as an
argument.

| Secret | Value |
| --- | --- |
| `MACOS_CERT_P12_BASE64` | Base64 of the exported Developer ID Application `.p12` |
| `MACOS_CERT_PASSWORD` | Password chosen when exporting that `.p12` |
| `APPLE_ID` | Apple ID email used for notarization |
| `APPLE_APP_PASSWORD` | App-specific password for that Apple ID |
| `APPLE_TEAM_ID` | `D4M4UVCKA6` |

```
gh secret set MACOS_CERT_P12_BASE64 -R mjoconr/swarm
gh secret set MACOS_CERT_PASSWORD -R mjoconr/swarm
gh secret set APPLE_ID -R mjoconr/swarm
gh secret set APPLE_APP_PASSWORD -R mjoconr/swarm
gh secret set APPLE_TEAM_ID -R mjoconr/swarm
```

### Export the Developer ID certificate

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
6. Choose a password. That password is `MACOS_CERT_PASSWORD`.

Put the base64 on the clipboard, then paste it when `gh secret set`
prompts. The base64 command does not put the file's contents in shell
history:

```
base64 -i /path/to/Certificates.p12 | pbcopy
gh secret set MACOS_CERT_P12_BASE64 -R mjoconr/swarm
```

Clear the clipboard afterwards (`pbcopy < /dev/null`) and delete the
`.p12` once the secret is stored. Do not commit it.

### App-specific password

Notarization uses an app-specific password. The Apple ID needs
two-factor authentication.

1. Open [appleid.apple.com](https://appleid.apple.com) and sign in.
2. Go to **Sign-In and Security**, then **App-Specific Passwords**.
3. Generate a password. A label such as `Swarm notarization` is enough.
4. Paste it when `gh secret set APPLE_APP_PASSWORD` prompts.

## What the workflow does

When all five secrets are set, each Mac build:

1. Imports the `.p12` into a temporary keychain, then deletes the keychain
   and the decoded certificate afterwards (including when the job fails).
2. Signs `Swarm.app` with the Developer ID Application identity, the
   hardened runtime, a secure timestamp, and
   `packaging/macos/entitlements.plist`.
3. Notarizes with `xcrun notarytool submit --wait`, then
   `xcrun stapler staple`.
4. Puts that signed app in the zip.
5. Builds the DMG, signs it, notarizes it, and staples it.
6. Runs `spctl -a -vvv -t install` on the DMG and
   `codesign --verify --deep --strict` on the app and the DMG. If either
   check fails, the job fails.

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

When none of the five secrets are set (a fork, a manual run before the
commands above have been run, or a tag pushed too early), the Mac job
prints a warning and still succeeds. It builds an unsigned DMG, and the
app in the zip keeps the ad-hoc signature from `tools/build-macos.sh`.
Gatekeeper will quarantine that build. Secret values are never printed.

Pull requests always take that unsigned path. The workflow does not pass
the signing secrets into a pull request, and it does not publish a
release from one. The unsigned disk images and the Windows installer are
uploaded as workflow artifacts.

When some secrets are set and some are missing, the job fails and names
the missing ones. It does not publish that build as unsigned.

The Windows installer does not use a certificate. It is always unsigned.
SmartScreen can warn, the same way it does for `swarm.exe`.
