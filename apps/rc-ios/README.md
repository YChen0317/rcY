# rcY for iOS and iPadOS

The iPhone and iPad app controls Windows, macOS and Linux computers. For pairing, gestures and sideloading, see the [user guide](../../docs/guides/ios.en.md) or [中文版](../../docs/guides/ios.md). For hardware checks, use the [device checklist](TESTING.md).

## Where to make changes

| Area | Entry points |
| --- | --- |
| Shared mobile engine | [rc-mobile](../../crates/rc-mobile/src/) handles discovery, storage, files and sessions. Both mobile platforms use this crate. The shared viewer lives in [rc-viewer](../../crates/rc-viewer/src/) |
| Bridge | Keep the [Rust C ABI](../../crates/rc-ios/src/lib.rs), [C header](RcCore/include/rc_core.h) and [Swift callbacks](RemoteControl/Core/RcBridge.swift) in sync. Preserve `RcCallbacks` field order, types and ownership rules |
| Lifecycle and media | [AppModel](RemoteControl/State/AppModel.swift) coordinates sessions and background recovery. See [VideoPipeline](RemoteControl/Video/VideoPipeline.swift) for video and [Core](RemoteControl/Core/) for audio, PiP, the clipboard and mouse input |
| UI | [Devices](RemoteControl/Devices/) handles pairing and permissions, [Hub](RemoteControl/Hub/) shows previews, [Session](RemoteControl/Session/) handles fullscreen input and [Files](RemoteControl/Files/) handles transfers |
| Pure Swift logic | [Logic](RemoteControl/Logic/) includes gestures, monitor switching, keyboard mappings and display preferences. Add cases to [RemoteControlTests](RemoteControlTests/) |

When changing the bridge, run these checks from the repository root. The Python script compares callback fields and exported names. Use Xcode to check Swift types and linking.

```sh
python3 -I apps/rc-ios/scripts/check-bridge.py
cargo test --locked -p rc-ios -p rc-mobile -p rc-viewer --lib
```

## Local development on macOS

Use Xcode with the iOS 26 SDK, an installed iPad simulator, [rustup](https://rustup.rs/) and [XcodeGen](https://github.com/yonaskolb/XcodeGen). The deployment target is iOS 16. Edit [project.yml](project.yml) to change the generated project.

Run the simulator logic tests from the repository root. They can run without a host app or a Rust framework.

```sh
(
  cd apps/rc-ios || exit 1
  xcodegen generate
  SIM=$(python3 scripts/select-simulator.py)
  xcrun simctl bootstatus "$SIM" -b
  xcodebuild test -project RemoteControl.xcodeproj -scheme RemoteControlLogicTests \
    -destination "id=$SIM" -parallel-testing-enabled NO -only-testing:RemoteControlTests
)
```

For the full app, build the Rust library and select your development team in Xcode before running on a device.

```sh
PROFILE=dev bash apps/rc-ios/scripts/build-core.sh
(cd apps/rc-ios && xcodegen generate)
open apps/rc-ios/RemoteControl.xcodeproj
```

The [build script](scripts/build-core.sh) produces `build/RcCore.xcframework` for devices and the local simulator architecture. Set `IOS_SIM_TARGET` to override the simulator target. Without `PROFILE=dev` the script uses the slower `ios-dist` profile.

## Platform constraints

- Keep `Network.framework` linked for network path monitoring. Before updating network dependencies, check the iOS `libc` pin in [Cargo.toml](../../crates/rc-ios/Cargo.toml) and the [netdev patch](../../vendor/netdev/PATCHES.md). The pin preserves route constants that netwatch uses on iOS.
- Discovery uses local network permission and unicast queries because the app lacks the multicast entitlement. Test permission denial and recovery on a device.
- Wait for the requested monitor ID and a fresh picture before enabling input after a display switch. Keep a same-display window switch on the live stream when capture has not changed.
- A temporarily inactive app may still be visible. Without active PiP, the app pauses video in the background and checks elapsed time on return. iOS may suspend the Rust timer. Keep the Swift timeout and the shared engine's `BACKGROUND_LIMIT` aligned.

## CI and IPA versions

| Workflow | Version to verify | Unsigned IPA |
| --- | --- | --- |
| [iOS](../../.github/workflows/ios.yml), manual | `MARKETING_VERSION` from [project.yml](project.yml) | `remote-control.ipa` inside the `remote-control-ios-unsigned` artifact |
| [Release](../../.github/workflows/release.yml), when iOS is selected | Full version from the tag, matching [Cargo.toml](../../Cargo.toml) | `rcY-v<version>-ios-arm64-unsigned.ipa` on GitHub Releases |

Both use the workflow run number for `CFBundleVersion`. To check a downloaded archive from the repository root, set `IPA`, `VERSION` and `RUN_NUMBER` to the file path, expected version and run number from the same build.

```sh
python3 -I apps/rc-ios/scripts/verify-ipa.py "$IPA" "$VERSION" "$RUN_NUMBER"
```

The in-app checker selects the newest `ios-v*` or `v*` release in the selected channel with `rcY-v<version>-ios-arm64-unsigned.ipa` or the legacy `remote-control-ios-unsigned.ipa`. It checks the file size against the release metadata and the SHA-256 digest against both GitHub and `SHA256SUMS` before offering to export the IPA. Sign it before installing on a device. Actions artifacts remain a separate manual download.
