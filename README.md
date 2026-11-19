# poibox

Talk, and your words show up in the VRChat chatbox, plain or in a fancy
Unicode font. It can also read them aloud.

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
native PipeWire for both microphone capture and speech playback, with ALSA
as a fallback when PipeWire is unavailable. Both Wayland and X11 are supported.
eSpeak NG comes from your system packages. Downloads are saved under
`$XDG_DATA_HOME/poibox` (normally `~/.local/share/poibox`), and settings under
`$XDG_CONFIG_HOME/poibox` (normally `~/.config/poibox`).

## First start

On first start, poibox asks to download its speech and voice models (about
630 MB). Click **Download all**. Next time, just run `cargo run --release`
from the `poibox` folder.

## Use

1. In VRChat, turn on OSC (Action Menu → Options → OSC).
2. Pick your microphone, then press **Start listening** and talk.
3. Under **Output**, choose the chatbox, speaking aloud, or both. To have
   VRChat hear the voice, pick a virtual audio cable as the speaker. On Linux,
   use a PipeWire virtual sink and select its monitor as VRChat's microphone;
   a graph tool such as qpwgraph can route the audio. VRChat running through
   Proton can receive chatbox OSC on the same machine.
   **Wait for a finished sentence** is on by default: the chatbox and preview
   update after a pause, so others don't see unfinished text that may change
   meaning. Turn it off for live updates. Pauses determine sentence boundaries;
   continuous speech can be split after 15 seconds.
   **Chatbox font** offers Magic, **Default (no formatting)** and **Look-alike**.
   Look-alike replaces 35 upper/lowercase letters with matching Unicode
   alternatives, preserving capitalization and leaving other letters unchanged.
   You can change it while listening; it affects the text preview and
   chatbox. Speech stays unchanged.
   The preview models VRChat's default bubble with word wrapping and a nine-line
   display limit. It shares the outgoing text's 144-character budget and shows
   the newest text that fits; emoji can count as two characters.
4. **Push to talk** listens only while your chosen hand is next to your head
   in SteamVR. Turn it off to always listen.

Settings are remembered between runs.
