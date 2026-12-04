# PoiBox

PoiBox turns your speech into VRChat chatbox messages, optionally in Unicode fonts, and can speak them into VRChat with a synthesized voice.

Speech recognition runs locally with one of two models:

- [Oruk Fourier 2B](https://huggingface.co/oruk/oruk-fourier-2b) (default): English only.
  Its [CC BY-NC 4.0](https://creativecommons.org/licenses/by-nc/4.0/) license requires a separate license from Oruk for commercial use.
- [Parakeet Ultra 0.6B](https://huggingface.co/moondream/parakeet-ultra): multilingual, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

## Install

PoiBox is built from source.
`cargo run --release` builds and starts it.
Run it again from the `poibox` folder whenever you want to start PoiBox.

### Windows

Install [Scoop](https://scoop.sh) and the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **Desktop development with C++** workload, then run in PowerShell:

```powershell
scoop install git rustup cmake llvm
rustup default stable
git clone https://github.com/HoppouDev/poibox
cd poibox
cargo run --release
```

To send the synthesized voice into VRChat, also install [VB-CABLE](https://vb-audio.com/Cable/).

### Linux

PoiBox needs PipeWire 0.3.53 or newer.
Install [Rust](https://rustup.rs) 1.98 or newer, then the build dependencies for your distribution.

Arch:

```sh
sudo pacman -S --needed base-devel git cmake clang pkgconf alsa-lib \
  pipewire wireplumber libpulse espeak-ng xdg-utils
```

Debian / Ubuntu:

```sh
sudo apt install build-essential git cmake clang libclang-dev pkg-config \
  libasound2-dev libpipewire-0.3-dev libxkbcommon-dev libwayland-dev \
  libx11-dev libxi-dev libxrandr-dev libxcursor-dev libgl1-mesa-dev \
  libdbus-1-dev pulseaudio-utils espeak-ng xdg-utils
```

Then build and start PoiBox at low priority, so the build doesn't slow down other apps:

```sh
git clone https://github.com/HoppouDev/poibox
cd poibox
nice -n 10 cargo run --release
```

### GPU acceleration (optional)

`cargo run --release` builds a CPU-only version.
For GPU support, install Python 3.12+ and [uv](https://docs.astral.sh/uv/), then run this in the `poibox` folder (on Windows, in a Visual Studio developer terminal):

```sh
uv run poibox-build gpu
```

Start the result, `dist/linux/poibox` or `dist/windows/poibox.exe`, keeping the other files in that folder with it.
Then choose your GPU in **Compute**.
On Windows, the GPU version also needs the [x64 Visual C++ Redistributable](https://aka.ms/vc14/vc_redist.x64.exe).
If you have two GPUs, choose the one that isn't rendering VR, since sharing it slows down both speech and VR.

### Packages

To build an AppImage, a Flatpak and a Windows installer, set up the [packaging tools](AGENTS.md#build) on an x64 Linux machine, then run:

```sh
uv run poibox-build all  # add --gpu for GPU builds
```

The AppImage and Flatpak go to `dist/linux`, and `poibox.exe` and its installer go to `dist/windows`.
The Flatpak can't connect to SteamVR, so use the AppImage if you need SteamVR features.

## Use

1. On first start, PoiBox opens **Downloads**.
   Install the required components there.
2. In VRChat, turn on OSC (Action Menu → Options → OSC).
3. In PoiBox, choose your microphone in **Recording**, then select **Start listening**.
4. To speak with the synthesized voice, select **Enable speech synthesis** in **Output** and choose **VRChat recording device** as the destination.
5. In VRChat, select **poibox Recording Device** (Linux) or **CABLE Output** (Windows) as your microphone.

Jarvis is an optional voice assistant that answers sentences starting with "Hey Jarvis".
To use it, turn it on and set its API key in the **Jarvis** tab.

If speech is delayed, start PoiBox with the environment variable `POIBOX_DIAGNOSTICS=1` and reproduce the delay.
Timing logs are saved in the `logs` folder inside `~/.local/share/poibox` (Linux) or `%LOCALAPPDATA%\poibox` (Windows).
