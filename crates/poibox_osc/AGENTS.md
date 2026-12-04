# poibox_osc

Rate-limited sender for the VRChat chatbox over OSC.

- `Chatbox::new()` runs a current-thread tokio runtime on its own thread.
  VRChat is found with OSCQuery/mDNS via `vrchat_osc`. Only addresses belonging
  to this machine are accepted. OSC and OSCQuery addresses are paired by client
  name only: Windows VRChat advertises OSC at its LAN address but OSCQuery at
  127.0.0.1 (where its HTTP server listens), so keying by IP never completes a
  pair there. One complete pair receives text, typing and commands. Avatar
  type queries and writes use that same pair, never a wildcard broadcast.
- `set(text)` is latest-wins (`tokio::sync::watch`) and ignores repeats. Long
  text is paged: public `pages()` splits at spaces into pages within
  `MAX_CHARS` (144) UTF-16 units and `MAX_LINES` (9) lines, splitting only
  words longer than a page. Each page stays up `reading_time()` (60 ms per
  unit, at least `MIN_INTERVAL`) unless new text arrives. `Pager` continues text
  that extends the previous text (re-sending a page that grew) and restarts
  otherwise. CRLF/CR normalize to LF; supplementary characters are never split.
  The app preview shows `pages()`'s first page, as VRChat does.
- Sends `/chatbox/input [text, true, false]` (send now, no notification
  sound) at most every `MIN_INTERVAL` (1.5 s). VRChat documents no exact
  limit.
- If no VRChat client is found yet, the text is retried up to 5 times.
- `set_after(delay, make)` queues a closure on a third task that sleeps until
  each due time in order, then publishes `make()`'s text (`None` sends nothing).
  `cancel_delayed()` drops pending closures and interrupts the current delay
  on Stop, so old work cannot hold up captions from a later listening run.
- `query(path)` and `send(address, Value)` (async, any runtime) go through a
  request channel to a fourth task on the OSC runtime. `query` reads VRChat's
  OSCQuery node (`get_parameter_from_addr`) and lists endpoints as
  `path type = value`,
  sorted, capped at 200 lines. `send` reads an avatar parameter's declared type
  tag first (`T`/`F`, `i`, `f`) and converts the value (`typed`), text included:
  models send "false" or "0.5" as strings; other addresses use the value as
  given. `lists_avatar_parameters` (ignored) only reads from a running VRChat.
  OSCQuery reads have a separate 5 s timeout per local candidate. Requests
  race candidates during discovery and keep the first success, cancelling the
  rest. The selection stays fixed while healthy; a failed selected query starts
  discovery again. Stale candidates must not hide a successful response.
  Text and typing probe
  the root first, and parameter writes keep the client whose type query won.
  The ignored stalled-query regression uses unadvertised loopback sockets only.
- `set_typing(bool)` is a second latest-wins channel sending
  `/chatbox/typing [bool]` on its own task (joined with the text task), so the
  text rate limit never delays it. Like text, a state that reached no client is
  retried up to 5 times (500 ms apart). The app sets it while
  `Activity::is_speech()` (hearing or transcribing, never model loading) and
  chatbox output is on. With sentence sync, `awaiting_text` counts finished
  utterances whose first sentence is not shown yet; typing stays on until that
  text is sent. Disabling chatbox output or stopping listening clears it.
- Never test against a fake `VRChat-Client-*` service: mDNS lowercases the
  registered name, the case-sensitive pattern skips it, and messages reach any
  real VRChat on the network instead.
- The chatbox hides on its own once updates stop, so nothing is cleared.
