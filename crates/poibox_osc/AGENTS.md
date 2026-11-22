# poibox_osc

Rate-limited sender for the VRChat chatbox over OSC.

- `Chatbox::new()` runs a current-thread tokio runtime on its own thread.
  VRChat is found with OSCQuery/mDNS via `vrchat_osc`.
- `set(text)` is latest-wins (`tokio::sync::watch`) and ignores repeats; the
  text is cut to its last `MAX_CHARS` (144) UTF-16 units and `MAX_LINES` (9)
  explicit lines by public `fit()`, also used by the preview. CRLF/CR normalize
  to LF, and supplementary Unicode characters are never split.
- Sends `/chatbox/input [text, true, false]` (send now, no notification
  sound) at most every `MIN_INTERVAL` (1.5 s). VRChat documents no exact
  limit.
- If no VRChat client is found yet, the text is retried up to 5 times.
- `set_typing(bool)` is a second latest-wins channel sending
  `/chatbox/typing [bool]` on its own task (joined with the text task), so the
  text rate limit never delays it. Like text, a state that reached no client is
  retried up to 5 times (500 ms apart). The app sets it while
  `Activity::is_speech()` (hearing or transcribing, never model loading) and
  chatbox output is on; disabling chatbox output clears it.
- Never test against a fake `VRChat-Client-*` service: mDNS lowercases the
  registered name, the case-sensitive pattern skips it, and messages reach any
  real VRChat on the network instead.
- The chatbox hides on its own once updates stop, so nothing is cleared.
