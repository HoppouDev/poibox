# poibox

Talk, and your words show up in the VRChat chatbox in a ɱαɠιƈ font. It can
also read them aloud.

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

On first start, poibox asks to download its speech and voice models (about
630 MB). Click **Download all**. Next time, just run `cargo run --release`
from the `poibox` folder.

## Use

1. In VRChat, turn on OSC (Action Menu → Options → OSC).
2. Pick your microphone, then press **Start listening** and talk.
3. Under **Output**, choose the chatbox, speaking aloud, or both. To have
   VRChat hear the voice, pick a virtual audio cable as the speaker.
4. **Push to talk** listens only while your chosen hand is next to your head
   in SteamVR. Turn it off to always listen.

Settings are remembered between runs.
