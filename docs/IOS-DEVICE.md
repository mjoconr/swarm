# Install Swarm on your own iPhone

This is for an Intel Mac, Xcode, and a personal team. The bundle id is
`net.pineview.swarm`. The team is `D4M4UVCKA6`. Both are already set in
`ios/project.yml`.

The phone is arm64 even when the Mac is Intel. Xcode's build phase runs
`tools/build-ios.sh --xcode`, which compiles Rust for `aarch64-apple-ios`
when the destination is a phone. You do not run a separate cargo command
for the phone. The script also builds Opus the first time.

CI's unsigned simulator build is a different command (`tools/build-ios.sh`
with no arguments). That one targets the arm64 simulator and will not
install on a phone. On an Intel Mac the simulator, if you want it at
all, is `x86_64-apple-ios`, not `aarch64-apple-ios-sim`.

## What the Mac has to run

Xcode 26 needs macOS Sequoia 15.6 or later, and on an Intel Mac you want
the Universal download, not an Apple-silicon-only one. Xcode 26.3 is
the last 26.x release that still runs on Sequoia; it includes the iOS
26.2 SDK and can debug a phone on iOS 15 or later. A newer Xcode may
require macOS Tahoe, and Xcode 27 is published for Apple silicon. If
the App Store will not install Xcode on the Intel Mac, download the
newest Universal Xcode that lists your macOS from
[developer.apple.com/download](https://developer.apple.com/download/).
A Mac that cannot run Sequoia 15.6 cannot install Xcode 26, and a phone
on a new iOS will not take a build from an older SDK.

A personal-team install lasts about seven days. After that the phone
refuses to open Swarm until you Run it from Xcode again.

Finding people on the local network needs Apple's multicast entitlement.
A personal team does not get that. A contact you add by address still
works while the app is open.

## Steps

1. Install Xcode and open it once, so it finishes installing the extra
   components. If `xcode-select -p` does not point at
   `/Applications/Xcode.app`, run
   `sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`.

2. Install Rust if it is not there already
   (`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`),
   then:

       rustup target add aarch64-apple-ios

3. Install the build tools. Opus's build needs autoconf, automake and
   libtool. The Xcode project is generated, so XcodeGen is needed too:

       brew install autoconf automake libtool xcodegen

4. From the Swarm checkout, generate the project and open it:

       cd ios
       xcodegen generate
       open Swarm.xcodeproj

   `xcodegen generate` leaves `Info.plist` as it is. The scene manifest,
   the camera, microphone and local-network reasons, and the display
   name live in that file.

5. Select the Swarm target, then Signing & Capabilities. Leave
   "Automatically manage signing" on. The team should already be
   `D4M4UVCKA6` and the bundle identifier `net.pineview.swarm`. If
   Xcode shows a different team, pick that personal team. Do not change
   the bundle id. The target's entitlements file is `Swarm.entitlements`,
   which is what lets the phone keep a remembered passphrase.

   Screen sharing of the whole phone needs two more things, once, on a
   paid team:

   1. Select the **SwarmBroadcast** target. Signing & Capabilities:
      automatic signing, the same team, bundle id
      `net.pineview.swarm.Broadcast`.
   2. On **Swarm** and on **SwarmBroadcast**, add the App Groups
      capability if Xcode has not already, and tick
      `group.net.pineview.swarm`. That id is `group.` plus the app's
      bundle id. If you change `SWARM_IOS_BUNDLE_ID`, change the group
      and the extension id (`<bundle id>.Broadcast`) to match.
   3. If Xcode asks to register the App Group or the extra App ID,
      allow it. A free personal team cannot create App Groups. On that
      team, remove the App Groups capability from both targets. Share
      screen then shares only Swarm's own screen, and only while Swarm
      is open.

   After installing, tap Share screen, then Start Broadcast. iOS shows
   a red status bar while the phone is sharing. Stop from Swarm, or
   tap that bar or Control Centre.

6. Connect the iPhone with a cable. Unlock it and tap Trust. On the
   phone, open Settings, Privacy & Security, Developer Mode, turn it
   on, and let the phone restart.

7. In Xcode's toolbar, choose that iPhone as the run destination. It
   must be the phone, not a simulator. Press Run. The first build
   compiles the Rust app and Opus and can take a long time. Leave the
   cable in until it has installed.

8. If the phone says the developer is not trusted, open Settings,
   General, VPN & Device Management, and trust the certificate.

## Wireless debugging

Do this after a USB install has worked once. The Mac and the phone have
to be on the same Wi-Fi.

1. Leave the phone plugged in.
2. In Xcode, choose Window, Devices and Simulators.
3. Select the phone and tick Connect via network.
4. Wait until a network icon shows beside the phone, then unplug the
   cable. The phone stays in the run destination list, and Run uses
   Wi-Fi.

## The icon

The home-screen icon is the shared honeycomb and padlock, the asset
catalog at `assets/icon/ios` on main. The Xcode project points at that
catalog. It is the same artwork as the desktop, Android and Windows
icons (`assets/icon/swarm.svg`), not a second drawing.
