# GPUI window spike

A throwaway check for [ADR-012](../../docs/DECISIONS.md): does GPUI 0.3.0 build,
open a window, render text and take input on each OS? It is not part of
steward and is not built by the workspace gates or CI.

The window shows a title, the OS and architecture, and a button. Clicking
the button (or Tab to it and press Space or Enter) increments a counter.
Closing the window quits the program.

## What to check

1. It builds.
2. A window titled "steward GPUI spike" opens with readable text.
3. The button counts clicks.
4. Closing the window ends the process.
5. Optional: a screen reader (VoiceOver on macOS, Orca on Linux) announces
   the button as "Count clicks, button".

Report the result, the OS version and any error output. A screenshot helps.

## macOS (MacBook Pro M5)

GPUI compiles its Metal shaders at build time with the `metal` tool, which
comes with full Xcode, not the Command Line Tools alone.

```bash
xcode-select -p                                   # should print /Applications/Xcode.app/...
xcrun --sdk macosx metal --version                # should print a version
```

If either fails and Xcode is installed:

```bash
sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer
sudo xcodebuild -license accept
```

If `metal` is still missing, recent Xcode versions may ship the Metal
toolchain as a separate download. This command is not in the GPUI docs and
was not verified here; check `xcodebuild -help` first:

```bash
xcodebuild -downloadComponent MetalToolchain
```

Then build and run:

```bash
rustup update stable
git pull
cd spikes/gpui-window
cargo run --release
```

Without Xcode, try compiling the shaders at startup instead:

```bash
cargo run --release --features runtime_shaders
```

## Linux

Install the build and runtime libraries from the GPUI docs
(<https://gpui.rs/docs/platforms/linux/>), plus a Vulkan driver for your GPU.

Debian or Ubuntu:

```bash
sudo apt install build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1 mesa-vulkan-drivers
```

Fedora:

```bash
sudo dnf install gcc gcc-c++ pkgconf-pkg-config fontconfig-devel wayland-devel libxkbcommon-devel libxcb-devel libxkbcommon-x11-devel vulkan-loader mesa-vulkan-drivers
```

Arch:

```bash
sudo pacman -S --needed base-devel pkgconf fontconfig wayland libxkbcommon libxcb libxkbcommon-x11 vulkan-icd-loader
```

NVIDIA's proprietary driver ships its own Vulkan driver; skip `mesa-vulkan-drivers`
there. Check that Vulkan works with `vulkaninfo --summary` (package
`vulkan-tools`) if the window does not open.

Then:

```bash
rustup update stable
git pull
cd spikes/gpui-window
cargo run --release
```

GPUI picks Wayland when `WAYLAND_DISPLAY` is set and X11 otherwise. To test
the other backend in a Wayland session that also runs XWayland:

```bash
env -u WAYLAND_DISPLAY cargo run --release
```

Please report which backend ran (`echo $XDG_SESSION_TYPE`).

## Windows

Visual Studio Build Tools with "Desktop development with C++" and a Windows
SDK. Then `cargo run --release` from this folder.
