# poibox

Convert speech into VRChat chatbox messages using plain text or Unicode fonts,
with optional speech synthesis and local audio monitoring.

Speech recognition uses [Moondream Parakeet Ultra 0.6B](https://huggingface.co/moondream/parakeet-ultra),
post-trained from NVIDIA Parakeet TDT 0.6B v3, with the
[sherpa-onnx export](https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra).
The weights are licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
CPU uses the exported INT8 models; GPU builds quantize matrix weights locally.

## Install (Windows)

Needs [Scoop](https://scoop.sh) and the
[Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
with **Desktop development with C++**.

```powershell
scoop install git rustup cmake
rustup default stable
git clone https://github.com/HoppouDev/poibox
cd poibox
cargo run --release
```

## Install (Linux / PipeWire)

Install a recent stable [Rust toolchain](https://rustup.rs), then the build
tools, PipeWire 0.3.53 or newer with development libraries, and eSpeak NG for
your distribution.

Arch Linux:

```sh
sudo pacman -S --needed base-devel git cmake clang pkgconf alsa-lib \
  pipewire wireplumber espeak-ng xdg-utils
```

Debian / Ubuntu with PipeWire already running:

```sh
sudo apt install build-essential git cmake clang libclang-dev pkg-config \
  libasound2-dev libpipewire-0.3-dev libxkbcommon-dev libwayland-dev \
  libx11-dev libxi-dev libxrandr-dev libxcursor-dev libgl1-mesa-dev \
  libdbus-1-dev espeak-ng xdg-utils
```

Then:

```sh
git clone https://github.com/HoppouDev/poibox
cd poibox
nice -n 10 cargo run --release
```

Run poibox as your desktop user in the same session as PipeWire. It uses
native PipeWire for audio recording and playback, with ALSA
as a fallback when PipeWire is unavailable. Both Wayland and X11 are supported.
eSpeak NG comes from your system packages. Downloads are saved under
`$XDG_DATA_HOME/poibox` (normally `~/.local/share/poibox`), and settings under
`$XDG_CONFIG_HOME/poibox` (normally `~/.config/poibox`).

## Build all platforms

From an x64 Linux host with the Linux, Windows cross-build and packaging
requirements below installed, install [uv](https://docs.astral.sh/uv/) and
run `uv sync --locked` once. Python 3.12 or newer is required; uv manages the
Python dependencies and virtual environment. Then run:

```sh
uv run poibox-build all        # CPU apps and all packages
uv run poibox-build all --gpu  # GPU-capable apps and all packages
```

This builds the Linux app, AppImage and Flatpak, then the Windows app and
Inno Setup installer. Shipping files go to `dist/linux` and `dist/windows`.
It runs at below-normal priority with two compilation jobs by default;
use `--jobs N` to change that. Steps run in dependency order and stop on the
first error, so packaging never continues after a failed app build.

## Linux AppImage and Flatpak

Build the Linux shipping files first with `uv run poibox-build gpu`, then:

```sh
uv run poibox-build appimage
uv run poibox-build flatpak
```

The helpers use Python 3.12 or newer, `ldd`, `ldconfig`, the installed audio
libraries, `pactl` and eSpeak NG data. AppImage packaging downloads pinned
AppImage tools and needs `desktop-file-validate` (`desktop-file-utils`).
Flatpak packaging needs `flatpak`; it does not need an SDK or flatpak-builder.
Builds run at below-normal priority, with two AppImage compression workers.

Outputs are `dist/linux/poibox-<version>-x86_64.AppImage` and
`dist/linux/poibox-<version>-x86_64.flatpak`. Both include the speech runtime,
eSpeak NG data, audio client libraries and their dependencies. Models are
downloaded on first use. Rebuild packages after rebuilding the app, since
the Linux build helper refreshes `dist/linux`.

Run the AppImage directly:

```sh
chmod +x dist/linux/poibox-*-x86_64.AppImage
./dist/linux/poibox-*-x86_64.AppImage
```

It includes a matching glibc/loader. A desktop session, functioning graphics
drivers and PipeWire (or ALSA) are still required. If FUSE is unavailable,
add `--appimage-extract-and-run`. Keep the AppImage at a stable location when
registering SteamVR startup; moving it requires re-registration.

Install and run the Flatpak for your user:

```sh
flatpak install --user dist/linux/poibox-*-x86_64.flatpak
flatpak run io.github.HoppouDev.poibox
```

It uses the Freedesktop 26.08 runtime from Flathub. Settings and models live
under `~/.var/app/io.github.HoppouDev.poibox/{config,data}/poibox`, separately
from native installations. Recording, speech synthesis, GPU acceleration,
VRChat OSC and direct audio output are available in the desktop sandbox.
SteamVR 2.18.4 rejects sandboxed client process IDs, so the first Flatpak
launch disables hand-to-talk and the VR panel. Use AppImage/native for SteamVR
integration. Existing Flatpak settings are preserved.

## Build Windows on Linux

Use an x64 Linux host with Rust, Python 3.12 or newer, Git, Clang/libclang,
LLVM (including LLD), CMake and Ninja. On Arch Linux:

```sh
sudo pacman -S --needed base-devel git clang llvm lld cmake ninja python
```

On Debian / Ubuntu:

```sh
sudo apt install build-essential git clang libclang-dev llvm lld cmake \
  ninja-build python3
```

Install the cross-compilation tools once:

```sh
rustup target add x86_64-pc-windows-msvc
cargo install --locked cargo-xwin
```

Then, from the poibox folder:

```sh
uv run poibox-build windows        # CPU build
uv run poibox-build windows --gpu  # Optional GPU acceleration
```

The helper runs at below-normal priority with two jobs; use `--jobs N` to
change that. [cargo-xwin](https://github.com/rust-cross/cargo-xwin) downloads
and caches the Microsoft CRT and Windows SDK on its first run. Wine is not
needed to build.

The shipping executable is `dist/windows/poibox.exe`. CPU and GPU builds
refresh that folder; the last build replaces its contents. Build caches stay
in `target` (or your `CARGO_TARGET_DIR`). For GPU builds, keep the generated
DLLs and `WebGPU-*` license files beside it. GPU acceleration uses Direct3D 12
on Windows; the target PC also needs the
[current x64 Visual C++ Redistributable](https://aka.ms/vc14/vc_redist.x64.exe)
for the WebGPU plugin. Python and the Linux build tools are not needed on
the Windows PC. Models and voice components still install through the app.

## Windows installer

After building the Windows app, create its installer:

```sh
uv run poibox-build installer
```

On Linux, install Wine and `cabextract` first. The helper downloads a
hash-verified Inno Setup 7 compiler into `target/windows-installer`, using a
private Wine environment. It uses a desktop session; headless builders can
run it under `xvfb-run`. On Windows, install
[Inno Setup 7](https://jrsoftware.org/inno-setup/downloads) and run the helper
with `uv run poibox-build installer` in a Visual Studio developer terminal.

The result is `dist/windows/poibox-<version>-windows-x64-setup.exe`. It packages
the current CPU or GPU build in `dist/windows`; GPU installers include the
Visual C++ runtime beside the app, with no system-wide prerequisite installer.

Setup and the uninstaller use a dark theme. Installation is for the current
user, under `%LOCALAPPDATA%\Programs\poibox`, without administrator rights.
It adds a Start menu shortcut and a Windows Installed apps / Programs entry
with an automatically calculated installed size. This includes the shipped
app files; later model downloads are stored separately.

Uninstall from Windows Installed apps / Programs. Models and settings are
preserved. If you registered SteamVR startup, unregister it in poibox before
uninstalling. Rebuilding the Windows app refreshes `dist/windows`, so create
the installer again after each build.

## First start

On first start, poibox opens **Downloads**. Choose CPU or GPU processing,
then select **Install required components**. Text-only use needs about 483 MB
in CPU mode. Voice components are optional until speech synthesis is enabled.
Two components install in parallel; each shows its download or preparation
progress. You can switch views while installation continues. Failed components
can be retried individually without reinstalling successful ones.

Subsequently, run `cargo run --release` from the `poibox` folder.

## Use

1. In VRChat, turn on OSC (Action Menu → Options → OSC).
2. In **Recording**, select a recording device, then select **Start listening**
   in the header. The primary action stays available in every view.
   **Input gain** adjusts the recording level from -20 to +30 dB and can change
   while listening. It defaults to 0 dB and is remembered between sessions.
   **Input level** shows the adjusted peak level, so slider changes appear on
   the meter. Reduce gain if the meter turns red to avoid clipping.
   **Live** shows the chatbox preview, device level and session summary. Copy
   recognized text or clear the local preview using the buttons below it.
   The activity indicator shows **Listening** when speech is detected,
   **Processing** with the current loading, transcription or voice synthesis
   stage, and **Waiting** with the reason when idle or recording is inactive.
3. Under **Output**, enable chatbox output, speech synthesis, or both.
   For voice, select **Enable speech synthesis**, then choose
   **VRChat recording device** as the destination.
   On Linux, start listening and select **poibox Recording Device** as the
   VRChat audio input. poibox creates and connects the virtual recording device
   once. It stays available after poibox closes, and a PipeWire setting
   (`poibox.conf` in `~/.config/pipewire/pipewire-pulse.conf.d`) recreates it
   at login, so VRChat sees it even when started before poibox. Selecting
   **Playback device** as the destination removes both. This needs
   `pipewire-pulse` and `pactl` (`libpulse` on Arch, `pulseaudio-utils` on
   Debian/Ubuntu).
   On Windows, install [VB-CABLE](https://vb-audio.com/Cable/) and select
   **CABLE Output** as the VRChat recording device. poibox routes synthesized
   speech through CABLE Input.
   Keep your physical recording device selected as poibox's input. Leave direct
   output disabled to select a playback device or another virtual audio cable.
   To monitor speech while sending it to VRChat, select **Enable local audio
   monitoring** and choose a **Playback device**. Stop listening before changing
   these output settings. **Output → Speech synthesis → Voice** selects from
   28 American and British English voices. Bella is the default; your selection
   is saved and can change while listening, from the next sentence on.
   **Live → Read aloud** speaks pasted text (or **Paste** from the clipboard)
   with your selected voice and destination while listening with speech
   synthesis enabled. It is not sent to the chatbox.
   **Poi sounds → Choose folder…** opens your system's folder picker. When a
   finished sentence is only "poi", poibox plays a random WAV, MP3, Ogg or FLAC
   file from that folder instead of speaking it; the chatbox still shows the
   text. Speech synthesis must be enabled. The folder can change while
   listening; **Clear** turns the sounds off.
   VRChat running through Proton can receive chatbox OSC on the same machine.
   **Wait for sentence completion** is enabled by default. The chatbox and
   preview update after a pause, so others do not see unfinished text that
   may change meaning. Disable this setting for interim updates.
   Pauses determine sentence boundaries;
   continuous speech can be split after 15 seconds.
   While chatbox output is on, VRChat shows its typing indicator above you
   from when poibox hears speech until its text appears in the chatbox.
   With speech synthesis on, **Show each sentence as it is spoken** (enabled by
   default) adds each sentence to the chatbox when its voice starts playing,
   instead of showing the whole text at once; interim text is not sent. Your
   next utterance is added too if it starts while the previous one is still
   playing, or within **Join pause** (3 seconds by default) after it ends;
   otherwise the chatbox starts over, and a sentence that would overflow it
   starts a new page. VRChat accepts one message every 1.5 seconds, so two
   short sentences may appear together.
   Text longer than one chatbox (144 characters) scrolls: poibox shows it page
   by page, each for about as long as it takes to read.
   **Chatbox font** offers Magic, **Default (no formatting)** and **Look-alike**.
   Look-alike replaces 35 upper/lowercase letters with matching Unicode
   alternatives, preserving capitalization and leaving other letters unchanged.
   You can change it while listening; it affects the text preview and
   chatbox. Speech stays unchanged.
   The preview models VRChat's default bubble with word wrapping and a nine-line
   display limit. It shares the outgoing text's 144-character budget and shows
   the newest text that fits; emoji can count as two characters.
4. In **Recording → Recording activation**, choose **Controller near headset**
   to use controller proximity in SteamVR, or **Continuous recording** to keep
   recording without a controller gesture.

Settings are remembered between runs.

## SteamVR dashboard

With SteamVR running, open its dashboard and select the **poibox** tab.
You can also select **Open in SteamVR** in the desktop window. Use the
controller pointer and trigger to select controls, and controller scrolling
to reach longer settings pages. The panel shares the desktop window’s
settings, session controls and live preview, and works while that window is
minimized. Panel rendering follows SteamVR’s vsync while visible, without a
fixed fps cap. Rendering pauses when the dashboard is closed or another tab
is selected; speech processing and audio continue.

**Recording → SteamVR dashboard → Enable dashboard panel** is on by default.
Disable it to remove the tab while retaining controller proximity recording.
Closing poibox removes its panel; **Close poibox** also exits the desktop app.
SteamVR must already be running; poibox does not start it. The dashboard
requires a working Vulkan driver on Windows and Linux, independently of the
speech processing mode.

To launch poibox automatically with SteamVR, select **Register for SteamVR
startup** in the same settings card. SteamVR launches that executable in
panel-only mode, with no desktop window or taskbar entry. Launching poibox
normally still opens its desktop window. Select **Unregister startup app**
to disable automatic startup and remove its registration. SteamVR must be
running to manage registration. Unregister and register again if you move
the executable.
The panel-only app exits when SteamVR shuts down or you select **Close poibox**.

## Jarvis assistant

The **Jarvis** tab answers sentences that start with "Jarvis", such as "Jarvis,
how far is the Moon?". The answer is kept very short, spoken with your voice
output when speech synthesis is on (in its own **Voice**, Jessica by default, or
the speech voice) and sent to the chatbox as "Jarvis: …". It
works with any OpenAI-compatible API: set the **API base URL** (OpenRouter by
default) and an **API key**, which is stored only in `jarvis.key` beside your
poibox settings, readable by you alone. Choose the **Model** from the searchable
list the API provides (Claude Haiku 5.5 by default); its context and output
limits are shown and the output limit is respected. **Nitro routing** asks
OpenRouter for its fastest provider. **Web search** (OpenRouter only) lets
Jarvis look up current information, only when a question needs it;
OpenRouter charges a small fee per search.
Jarvis can always check the date and time: yours, UTC, or at any UTC offset.
**VR view** (Linux) lets Jarvis look through your left eye when you ask, such
as "Jarvis, what am I looking at?". It installs a small OpenXR layer, so
restart VRChat after turning it on; each look sends one image to the API.
"Jarvis, inflate" and "Jarvis, deflate" make your avatar 1 m taller or
shorter, within the world's size limits; they work instantly, with no API key.
**Read web pages** lets Jarvis open a public page when it needs the full text;
it needs a model that supports tool calls, and local or private network
addresses are never read. **Avatar and OSC control** lets Jarvis read your
avatar parameters over OSCQuery and change them, or send other VRChat OSC
messages, when you ask ("Jarvis, turn on my hat"). Answers are always plain
sentences: links, citations, lists, markdown and emoji are removed. It never
changes VRCFury tracking-control or version parameters.

**Remember conversations** keeps what you've told Jarvis between runs, saved
in poibox's data folder and readable by you alone; as it grows, older
exchanges are summarized. **Forget** clears it. Requests through OpenRouter
ask for prompt caching, so the repeated instructions and conversation cost
less.

## WayVR panel (Linux)

With [WayVR](https://wayvr.org) running, the footer shows **Open in WayVR**.
It saves your settings, reopens poibox as a floating WayVR panel and closes
the desktop window, so only one copy uses your microphone. WayVR also lists
installed poibox in its app launcher. Inside WayVR the footer shows **WayVR
panel**. The panel's close button only hides poibox, which keeps listening and
stays in WayVR's window list; use **Quit poibox** in the footer to exit.

## Optional GPU acceleration

Choose a device in **Compute → Compute device**. GPU-capable builds default to
the fastest graphics adapter, falling back to CPU when none is found; CPU-only
builds use the CPU. Adapters appear by their GPU names. GPU-capable builds use
WebGPU: Vulkan on Linux and Direct3D 12 on Windows, without CUDA or ROCm.
Stop listening and finish downloads before changing devices. Downloads prepares
separate GPU models with 8-bit matrix weights, keeping Parakeet and Kokoro
accelerated. It downloads
the original models (about 2.9 GB) and converts them locally once. Ultra requires
new speech downloads; existing Kokoro downloads are reused. Other operations
retain their original precision.
Switching back reuses your CPU models. Unsupported operations may still run
on the CPU. One Kokoro upsampling operation also runs on the CPU to avoid
distorted speech on AMD GPUs. Pronunciation and audio processing stay on the CPU.

Install Python 3.12 or newer alongside the normal build tools. From the poibox
folder, run `uv run poibox-build gpu` (use a Visual Studio developer
terminal on Windows). The helper downloads a pinned WebGPU plugin and builds
at below-normal priority with two jobs. Python is only needed for building.
Linux needs a working Vulkan driver and loader; Windows needs a DirectX 12
driver. See the [WebGPU runtime documentation](https://onnxruntime.ai/docs/execution-providers/WebGPU-ExecutionProvider.html).

Launch `dist/linux/poibox` or `dist/windows/poibox.exe`. Each build refreshes
its platform's shipping folder; build caches stay in `target`. Keep its shared
libraries or DLLs and accompanying licenses beside it. Select a GPU in
**Compute**, then install any missing models through Downloads.
A normal `cargo run --release` builds the CPU version again. CPU-only builds
list CPU as the available compute device. Existing GPU settings retain the
default graphics adapter.

## Compute scheduling

The **Compute** tab controls process priority and GPU work submission. Defaults
favor VRChat: CPU niceness 19, small GPU batches (four dispatches), and
below-normal GPU scheduling on Windows. Inference workers sleep between jobs
instead of busy-spinning.
These settings can increase transcription latency when the system is busy.

On Linux, set **CPU niceness** from 0 (normal priority) to 19 (most considerate).
Restart poibox after changing it. On Windows, values 0, 1–14 and 15–19 map to
Normal, Below normal and Idle process priority respectively. Windows also
provides an actual GPU scheduling priority; changes require a restart.

Linux WebGPU does not expose GPU queue priority. **GPU submission batches**
controls how much work is grouped for submission instead. Smaller batches give
other applications more opportunities to submit GPU work; driver scheduling
still determines contention. After the GPU has been used, restart poibox to
change its adapter or batch size. Speech recognition and Kokoro remain on
the selected GPU. These controls cannot
guarantee uninterrupted VRChat frame timing.

## Diagnosing delayed speech

For a timing log on Windows, close poibox and launch it from PowerShell:

```powershell
$env:POIBOX_DIAGNOSTICS = "1"
& "$env:LOCALAPPDATA\Programs\poibox\poibox.exe"
```

Reproduce a few slow phrases, then close poibox. Logs are saved in
`%LOCALAPPDATA%\poibox\logs\diagnostics-*.log`. On Linux, launch with
`POIBOX_DIAGNOSTICS=1` and find logs in the data folder's `logs` directory.
Timing logs contain queue delays, pronunciation and model inference durations,
resampling time, and audio already buffered for playback. Speech text and audio
are not recorded. The file shows the selected provider and priority settings too.
Logging is enabled only for launches with this environment variable set.
