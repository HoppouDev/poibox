# poibox_osc

Rate-limited sender for the VRChat chatbox over OSC.

- `Chatbox::new()` runs a current-thread tokio runtime on its own thread.
  VRChat is found with OSCQuery/mDNS via `vrchat_osc`.
- `set(text)` is latest-wins (`tokio::sync::watch`) and ignores repeats; the
  text is cut to its last `MAX_CHARS` (144) characters.
- Sends `/chatbox/input [text, true, false]` (send now, no notification
  sound) at most every `MIN_INTERVAL` (1.5 s). VRChat documents no exact
  limit.
- If no VRChat client is found yet, the text is retried up to 5 times.
- The chatbox hides on its own once updates stop, so nothing is cleared.
