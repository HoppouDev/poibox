# poibox_vr

Detects a hand held next to the head with SteamVR (OpenVR, as a background
app, so it never starts SteamVR itself). Building needs CMake.

- `HandNearHead::spawn(distance_m, left)` starts a thread that retries
  `openvr::init` every 3 s until SteamVR runs, then polls poses every 50 ms.
  `connected()`, `near()`, `set_distance()` and `set_left()` are lock-free.
- Distance is between the HMD and the left/right controller role, in the
  standing universe. `HYSTERESIS` (10 cm) stops flicker at the edge.
- Reconnects when SteamVR sends Quit, or when the headset pose stays invalid
  for `DEAD_AFTER` (10 s) because SteamVR died without one.
