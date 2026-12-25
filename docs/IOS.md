# Swarm on iPhone

This is the design note for an iPhone build, and the description of the
first slice that is in the tree now. The slice is a foreground app: the
shared phone window, an identity created or restored on the phone, and
text chat while the app is open. Call audio, file picking,
notifications and ringing are marked `TODO(ios)` and refuse with a
sentence the window can show. The camera is AVFoundation: the back
camera reads a QR code, and a call can use the front or the back.
Share screen uses ReplayKit. During a share, a silent audio session
uses the existing audio background mode so pictures still go out after
the person leaves Swarm. Otherwise nothing here keeps the process
alive after iOS suspends it.

Android is the model. `android/` is a thin wrapper around the same
window and the same controller. `ios/` is that wrapper for UIKit.
`tools/build-ios.sh` is the build, the way `tools/build-android.sh` is
for the APK. To put it on your own iPhone from Xcode, follow
[IOS-DEVICE.md](IOS-DEVICE.md).

## What this slice does

`ios/` is a Cargo binary, `swarm-ios`. On iOS its `main` sets the phone
hooks and calls `swarm_desktop::run_ios`, which opens `PhoneWindow`:
the same Slint layout the Android activity opens, list first. Creating
an identity, restoring one from the 12 words, unlocking, and sending
text all go through the shared controller, so group chats and a second
device of the same person work too, for as long as the app is in the
foreground and the two sides can address each other.

The data folder is `Library/Application Support/Swarm` inside the app
container. iOS sets `HOME` to that container, and the container root is
not writable, so creating `$HOME/.swarm` fails with `Operation not
permitted`. `Library` is one of the directories iOS creates;
`Application Support` is created if it isn't there yet. An older build
that already has `$HOME/.swarm` keeps that folder. `SWARM_HOME`, if
set, still says where the folder is. The log is `log` in the data
folder. A file offered to the phone is saved in `Documents`, because
the system file picker is not wired up yet. Short-lived files use the
container's `tmp` (`TMPDIR`, or `$HOME/tmp` when that isn't set). The
store is the same encrypted store as everywhere else. Cache that
belongs to the store (posts, profiles) stays in the data folder:
`Library/Caches` can be purged.

A call is placed by the real call code. Opening the microphone still
returns the `TODO(ios)` error, so the call ends rather than hang. The
camera does open: the back camera for a QR code, and the front or the
back for a video call. `SWARM_CAMERA=test` still draws a test pattern.

On any system that is not iOS the `swarm-ios` binary only prints how to
build it, so `cargo test` on a computer still compiles the workspace.

Build, on a Mac with Xcode:

    rustup target add aarch64-apple-ios-sim
    # autoconf, automake and libtool, for the bundled Opus library
    tools/build-ios.sh

That writes an unsigned simulator app to `target/ios/Swarm.app` and
prints the path. `tools/build-ios.sh --device` is the same for an
arm64 device, still unsigned. `ios/project.yml` is an XcodeGen spec
that runs the same script, for someone who wants Xcode's Run button.
Xcode exports `SDKROOT` into that script. The script drops it before
Opus's `configure`, so an Intel Mac can build from Xcode in one step.
A failed build puts `ios/Info.plist` back if a step changed it.
The CI job runs the script for the simulator and does not sign.

The bundle id is `SWARM_IOS_BUNDLE_ID`, default `net.pineview.swarm`.
The minimum iOS version is 16, in the script, in `ios/Info.plist`, and
in `ios/project.yml`. The short version in the built Info.plist
(`CFBundleShortVersionString`) is `SWARM_RELEASE_VERSION` when that is
three numbers (the same rule as the Mac bundle and the APK), and
`ios/Cargo.toml` otherwise. The build (`CFBundleVersion`) is
`SWARM_BUILD_NUMBER`, the GitHub Actions run number, or 0 when that
is unset. The Mac bundle uses the same pair.

## How Slint runs on iOS

Swarm is on Slint 1.18.1. On iOS that release uses the winit backend
and the Skia renderer on Metal. The features on the iOS dependency are
`std`, `compat-1-2`, `backend-winit`, `renderer-skia` and
`renderer-software`. The software renderer is only so the shared
in-memory snapshot code type-checks, the same as on Android. Winit
still opens the phone window with Skia when Skia is compiled in. FemtoVG's
OpenGL path is the Android renderer, and `renderer-skia-opengl` is the
combination Slint's own notes say to leave off on iOS. Fonts come from
Core Text. The desktop dependency's `fontconfig-dlopen` feature stays
on the desktop target only, the same way the Android target has its
own feature set, so a Linux or Mac build does not start linking Metal
or Skia.

The window is a normal Rust `main`. `run_ios` opens `PhoneWindow`, and
`run` on that window enters winit's event loop, which calls
`UIApplicationMain`. Before it does,
Slint registers the class `SlintWindowSceneDelegate`. `ios/Info.plist`
names that class in `UIApplicationSceneManifest`. iOS 27 refuses to
launch an app that has no scene manifest, which is why the key is
already present. `CADisableMinimumFrameDurationOnPhone` is set so
animations can follow a ProMotion display.

Skia's library is the prebuilt binary `skia-bindings` downloads for
`aarch64-apple-ios-sim` (and the device and Intel-simulator triples).
The first build needs a network. If the feature combination Slint asks
for is not one of the published binaries, that crate compiles Skia from
source instead, which is a long build and the thing to look at if the
simulator job times out.

The iOS backend is the stock winit backend from crates.io, pinned to
1.18.1 by the same resolution as the desktop. It is not vendored.

### What the vendored Slint is for

`vendor/i-slint-core` is Slint 1.18.1 with one Swarm change: a press
that is not on a link is passed through, so a chat line that contains
a link can still be selected and, on a phone, long-pressed to copy.
That change is in the shared core, so the iPhone build has it too.

`vendor/i-slint-backend-android-activity` is the Android keyboard fix
(a password field, and a keyboard whose connection is replaced). It is
compiled only for Android. The iOS software keyboard is winit's, and
nobody has yet watched a passphrase typed on it. That is the first
thing to check on a simulator: the Android bug was a password field
losing the last composed word.

Slint's iOS backend already reads and writes
`UIPasteboard.generalPasteboard`, which is how Copy on a chat line and
a field's own paste work. The system Paste menu does not appear on a
Slint text field, so the iPhone window has a Paste button beside the
device link, a contact's code, the passphrase, the 12 recovery words,
and the message box. Those buttons use the same pasteboard.

## Audio

Calls are Opus at 48 kHz, already in `swarm-core`, with the echo
canceller in `sonora`. The platform half is `swarm_app::audio`, which
uses `cpal`: PulseAudio or ALSA, WASAPI, Core Audio on macOS, and a
Java `AudioRecord` on Android because the platform owns the
microphone.

iOS is the same kind of special case as Android. Core Audio will open
a stream, and `cpal` 0.18 does know iOS, but a stream opened with no
`AVAudioSession` records silence or fails, ignores the silent switch,
and has no story for a real phone call or Siri taking the audio. The
session wants play-and-record, voice-chat mode, and Bluetooth allowed,
and it wants the interruption notifications. The call UI lists iPhone,
Speaker, and any headphones or Bluetooth device that's connected, so
the person can pick where the call plays. A headset plugged in or
connected mid-call takes the route; Swarm does not force the speaker
back on. Leaving Swarm during a call still keeps audio going.

Opus itself is built by `tools/build-ios.sh` for the iOS SDK and linked
statically. The crate would otherwise take whatever `pkg-config` finds,
which on a Mac is Homebrew's Opus, the wrong platform. That is the same
reason the Android script builds Opus first.

## Camera and video

`app/src/camera_macos.rs` is AVFoundation on macOS. The iPhone capture
session is the same framework (`app/src/camera_ios.m`), with the iOS
permission prompt and the phone's front and back cameras. Pictures are
turned upright for how the phone is held. If the person has said no,
the window says to allow Camera in Settings, not a technical error.
The test pattern still works, because that path never opens a device.

Video on the graphics chip goes through `swarm_core::video::Hardware`.
Android's implementation is `media/src/video_android.rs` (MediaCodec,
encode only). The iPhone one should be VideoToolbox,
`VTCompressionSession` and `VTDecompressionSession`, in
`media/src/video_ios.rs`. That file currently only explains why the
chip is not registered. Decode belongs in it too: a call has to decode
what the other side sent, and Android's backend does not. Until then
`hardware::init` leaves video on OpenH264, which is the software codec
every other platform already falls back to. On a phone that codec is
the expensive one; 720p is the practical size to expect from it.

Screen sharing is ReplayKit. Tapping Share screen prefers a Broadcast
Upload Extension (`ios/Broadcast`), which captures the whole phone
after the person taps Start Broadcast. The extension writes the newest
RGB picture into the App Group `group.<bundle id>`; the app reads that
file and feeds the same `Screen` pipeline as a desktop share. The
extension stays under ReplayKit's memory limit by scaling to 1280 on
the long side and keeping only one frame. If the extension or App
Group is missing, ReplayKit captures Swarm itself while the app is
open. Stopping in Swarm, or from the red status bar or Control Centre,
ends the share. A personal/free team cannot use App Groups, so that
install shares only Swarm's own screen. See
[IOS-DEVICE.md](IOS-DEVICE.md) for the Xcode steps.

## Networking

The node is the same one. It speaks QUIC over UDP port 1977, IPv6
first and IPv4 as well, with nothing in between the two devices.

Unicast UDP works in the foreground without a special entitlement.
Addresses come from `getifaddrs`, the same walk macOS uses, so the
phone can tell a contact where it is. The ioctl that asks Darwin
whether an IPv6 address is temporary is sized for macOS. If that ioctl
fails on iOS, the address is kept, temporary ones included, so a failed
query does not leave the phone with no address. Confirming the
`in6_ifreq` size against the iOS SDK is a small follow-up, marked on
the ioctl.

The local-network privacy prompt is `NSLocalNetworkUsageDescription`
in the plist, and `_swarm._udp` is declared as a Bonjour service. The
simulator uses the Mac's network stack, with the simulator's usual
limits on which interfaces it shows.

### Multicast discovery

Finding people on the same network is mDNS, DNS-SD's `_swarm._udp`,
the packets `swarm_core::mdns` already builds, joined with
`IP_ADD_MEMBERSHIP` / `IPV6_JOIN_GROUP`. The code is shared. On a
device, joining those groups needs the entitlement
`com.apple.developer.networking.multicast`.

Apple grants that entitlement per developer team. The request is a
form on the developer account, not a switch in the project, and a
provisioning profile has to carry the entitlement afterwards. It needs
a paid developer account. The simulator is looser and often joins
without it, so a green simulator build says nothing about a device.

`ios/Swarm.entitlements` holds the Keychain keys a signed build needs
(`application-identifier` and `keychain-access-groups` for
`$(AppIdentifierPrefix)net.pineview.swarm`). Without them, Keychain
calls fail with `-34018` and a remembered passphrase is not kept.
`tools/build-ios.sh` always embeds those on a signed build. Multicast
is added only when `SWARM_IOS_MULTICAST_ENTITLEMENT=1` and
`IOS_CODE_SIGN_IDENTITY` is set. Putting the multicast entitlement on
a build whose profile does not have it makes the install fail, which
is why it stays off until the grant exists.

There is no Android-style multicast lock to hold. The sockets are
enough once the entitlement is on the profile.

## The background

iOS suspends an app that is not on screen. The process stops being
scheduled. Its UDP sockets go quiet. There is no equivalent of
`SwarmService`: the Android foreground service, with its notification,
is what keeps the phone connected with the screen off. Apple's
background modes do not replace it. An active call is the exception:
`UIBackgroundModes` includes `audio`, and the call's `AVAudioSession`
stays active, so leaving the app during a call keeps the microphone
and speaker going. iOS still pauses camera capture in the background
without a multitasking-camera entitlement; the picture starts again
when Swarm is in front. Fetch runs when the system feels like it.
A notification-service extension does not get a long-lived socket.
Claiming the VoIP background mode without PushKit and CallKit is how
an app loses the ability to use that mode.

So a backgrounded iPhone cannot sit on UDP 1977 the way the Android
service does, and it cannot ring for a call that arrives then. Three
ways to live with that:

### Foreground only

The app works while it is open and stops when it is not. Messages
still wait on the sender, which is already how Swarm works, and they
are delivered the next time the phone is open and can see the sender
or another device that has them. Calls to the phone while it is
suspended are missed. No extra machine, no Apple push service, no
device token stored anywhere. This is what the slice in the tree does.
It is also the option that leaves the no-servers design alone.

### Another of your devices

A person can already have eight devices, and a message reaches every
one that is connected. A laptop that is on, or the headless node the
owner already runs, holds the conversation. The phone reads it when it
is next open. Nothing new is introduced. The thing that is given up is
the phone ringing, and the phone receiving, during the whole time iOS
has suspended it. "Calls ring every device" stays true of the devices
that are awake.

### PushKit, CallKit, and an always-on sender

A VoIP push wakes the app. Since iOS 13 the app has to report that
push to CallKit as an incoming call immediately, or Apple stops
delivering the pushes and, after enough misses, stops them for good.
The push has to be a real call. Using it as a generic "you have a
message" wake is the misuse Apple shuts down.

Alert pushes are the lighter tool for messages: a banner, no socket,
and the app runs properly only after the person taps. Silent pushes
are throttled and are not a way to receive a call.

Either kind of push is sent through APNs. APNs is Apple's service, and
the sender needs the team's APNs key. Something that is awake has to
notice that the phone is not connected and ask APNs to poke it. The
natural something is a device the person already runs, the headless
node in particular: it is already one of their devices, it already
receives their messages, and it could remember the phone's push token.
The push itself should be a wake, or at most a name. The ciphertext
stays on the devices and moves over Swarm's own UDP once the phone is
awake. That keeps the message bodies end to end encrypted.

What it does cost, against the no-servers design:

- The wake path depends on Apple.
- The always-on device holds push tokens, which are a new secret, and
  it holds the APNs key, which must stay out of the repository the way
  the macOS signing secrets already do.
- A person with no always-on device gets the foreground behaviour.
  The sender has to be optional and off unless it is configured.
- A public relay that is not one of the person's own devices would be
  a server in the middle. That is a different product. The headless
  node stays "another of your devices" only while it is theirs and
  they run it.

CallKit is the ringing UI for the VoIP path. It is also the right
ringer for a call that arrives while the app is already open, which
can be built before any push exists.

## Distribution and the licence

Swarm is GPL-3.0-or-later. The App Store's terms and a locked phone
sit badly with that. The GPL gives a recipient the right to run, study,
share and modify the program, and version 3 asks for installation
information on a user product so a modified version can actually be
installed. The App Store agreement restricts what the recipient may do
with the binary, and a non-jailbroken iPhone installs only what Apple
has signed. The practical result is that a recipient of an App Store
build cannot install their own modified Swarm. That conflict is why
this note does not assume an App Store release. It is the owner's
decision, and it is the same shape of decision as Android: the APK is
sideloaded, not put in a store.

The other channels, and what each one is:

- TestFlight. Still Apple's signature and Apple's tester terms. Useful
  for the owner's own phones. A tester does not get a build they can
  replace with their own.
- Ad hoc. The owner signs for up to 100 registered devices. The
  profile expires. Same install lock for anyone who is not the signer.
- A personal team, the free Apple ID. A person builds the app and
  signs it for their own phone. The signature lasts about seven days,
  then the phone wants it signed again. Push and the multicast
  entitlement are not available on a free team. This is the channel
  that matches "here is the source, build it", which is what the GPL
  is for.
- A paid developer account. Required for the multicast entitlement,
  for push, and for a signature that lasts more than a week. The team
  id set aside for that, when signing secrets exist, is `D4M4UVCKA6`.
  The build script uses it only then, and only if `APPLE_TEAM_ID` is
  not set to something else. CI does not sign.

Uploading anywhere Apple distributes from also asks about encryption
export. Swarm's cryptography is the thing that answer is about. The
plist deliberately does not claim the app is exempt.

The keys in the data folder live in the app container, which iCloud backup
will copy unless the folder is excluded (`NSURLIsExcludedFromBackupKey`).
That call is not in this slice. It should land before anyone unlocks a
real identity on a device build.

## What each piece takes

| Piece | Where it stands |
| --- | --- |
| Phone window, identity, text, group chats, a second device, encrypted store, unicast UDP while the app is open | This slice. The controller is the one Android already runs. |
| Addresses | In this slice, via `getifaddrs`. The temporary-address ioctl still needs its size checked on the iOS SDK. |
| Opening a link | A small hook, `UIApplication.shared.open`, the same shape as Android's `openLink`. |
| File picker | A small hook, `UIDocumentPickerViewController`, the same shape as Android's `chooseFile`. A file offered to you already falls back to `Documents`. |
| Notifications while the app is open | A small hook, User Notifications, the same shape as `notifyMessage`. They do not arrive once the app is suspended. |
| Ringtone while the app is open | Play the samples `ringtone` already produces, through the audio session. |
| Call audio | The Android microphone bridge, in `AVAudioSession` terms: the session, then the Core Audio stream `cpal` can open, then interruptions. Opus and the echo canceller stay. |
| Camera | AVFoundation, in `camera_ios`. Back camera for a QR code, front or back for a call. Permission denied is a plain sentence. |
| VideoToolbox | A new file the size of `video_android.rs`, plus decode. OpenH264 remains the fallback and is what a call would use until then. |
| Screen sharing | ReplayKit. Broadcast Upload Extension for the whole phone; in-app capture if the App Group is not available. |
| Multicast on a device | The sockets are already shared. The work is Apple's entitlement, a profile that contains it, and a device test. |
| Keep the keys out of iCloud backup | One Foundation call on the data folder. Small, and it belongs before a real identity is unlocked on a phone. |
| Background calls and messages | Not a port of the Android service. One of the three choices above. The push choice adds CallKit, a token store, and an APNs sender on the always-on device, with the APNs key kept like the macOS signing secrets. |
| A signed device install | The script already waits for `IOS_CODE_SIGN_IDENTITY`. What is missing is the certificate and the profile, which live outside the repository. |

## Decisions

1. Background behaviour. Foreground only, which is this slice. Or the
   phone catches up from another of the person's devices when it is
   next open. Or an optional always-on device of theirs sends pushes:
   CallKit for calls, alert pushes for messages, the push a wake or a
   name, the ciphertext still on the devices.
2. If the push path is in scope: that the headless node may store the
   phone's push token and hold the APNs key, and that a person with no
   such device simply has the foreground app.
3. Distribution. Source and a personal-team or paid-team sideload, ad
   hoc for a known list of devices, TestFlight for the owner's phones,
   or the App Store. The licence section is why the App Store is the
   one that needs an explicit decision rather than a default.
4. The bundle id `net.pineview.swarm`.
5. The team `D4M4UVCKA6`: that it is the team for this fork, and whether
   to file the multicast entitlement request now. The request needs the
   paid account, and the device discovery work waits on Apple's answer.
6. The minimum iOS version. This slice uses 16. The scene manifest is
   already in the plist because iOS 27 requires it.
7. Excluding the data folder from iCloud backup before any device build
   is used with a real identity.
8. What the next slice is. Foreground audio and the camera are the
   pieces that match Android and do not change the architecture. The
   push path does.
