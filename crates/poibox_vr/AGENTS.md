# poibox_vr

Detects a hand held next to the head with SteamVR (OpenVR, as a background
app, so it never starts SteamVR itself). Building needs CMake.

- `HandNearHead::spawn(distance_m, left)` starts a thread that retries
  `openvr::init` every 3 s until SteamVR runs, then polls poses every 50 ms
  while the panel is hidden. On Linux with an OpenXR-backed runtime, first
  check `XR_RUNTIME_JSON` and the loader's XDG/system active-runtime manifests.
  With none selected, wait without initializing xrizer or the OpenXR loader,
  avoiding native error spam during desktop use. Recheck every retry so later
  runtime selection is picked up; native SteamVR does not need this preflight.
  `waits_for_runtime_selection_without_initializing_xrizer` verifies that idle
  path without opening a VR session (ignored, requires this host configuration).
  `connected()`, `near()`, `set_distance()` and `set_left()` are lock-free.
- Distance is between the HMD and the left/right controller role, in the
  standing universe. `HYSTERESIS` (10 cm) stops flicker at the edge.
- Reconnects when SteamVR sends Quit, or when the headset pose stays invalid
  for `DEAD_AFTER` (10 s) because SteamVR died without one.
- `panel.rs` owns a dashboard overlay and thumbnail on the existing OpenVR
  worker. The function table is loaded with the exact `openvr_sys` version;
  handles are destroyed before the context. The key is `poibox.dashboard`,
  so only one instance can own the panel. `HandNearHead::stop()` joins the
  worker, releasing the dashboard on normal app shutdown.
- `Panel` exchanges a latest-only RGBA frame and bounded input events with
  the UI. Visible panels use `IVROverlay::WaitFrameSync` for the runtime’s
  vsync cadence, without an additional timer or fixed fps cap. A 100 ms
  timeout bounds shutdown if frame signals stop. Hidden panels retain the
  50 ms idle poll. SteamVR mouse scale matches the 1024×864 texture in pixels;
  events become normalized top-left coordinates before leaving this crate.
  `texture.rs` uploads changed frames to a persistent Vulkan image on its own
  device/queue; CPU readback comes from the UI renderer. Raw image replacement
  flickers during hover, so only the static thumbnail uses SetOverlayRaw.
  Required Vulkan extensions and the physical device come from SteamVR.
  A fence covers uploads and OpenVR copies; this queue is never shared with
  desktop rendering. Graphics resources outlive OpenVR shutdown, including
  when the panel is disabled or SteamVR reconnects.
  Frame requests pace the UI renderer; it can reuse an unchanged image instead
  of rendering/readback/uploading another frame at every vsync.
- Ignored `creates_and_destroys_native_dashboard_panel` needs running SteamVR
  and no other poibox instance. It checks registration, pixel mouse scale,
  persistent image updates and cleanup.
- Visibility requires the dashboard to be open, this overlay visible, and its
  dashboard tab active. This gate precedes WaitFrameSync; hidden panels request
  no UI frames. Queued frames and presses are cancelled on hiding.
- `startup.rs` queries registration once per second on the existing OpenVR
  worker and applies queued UI requests there. Its serde-derived JSON manifest
  names the current platform’s executable and `--steamvr` arguments. Register
  adds a persistent manifest and enables auto-launch; Unregister disables it,
  removes the manifest registration, then deletes the generated file. An
  unclaimed registered app key is identified with this process. No startup
  registration is created without an explicit UI request.
- `quit_requested()` records SteamVR’s Quit event for the panel-only lifecycle;
  normal desktop mode keeps its original reconnect behavior.
- Bindgen makes `EVREventType` signed with MSVC but unsigned on Linux, while
  `VREvent_t::eventType` stays `u32`. Normalize it to the generated enum type
  before matching/comparing constants; test fixtures cast back to the field.
- Controller gating polls before dashboard/startup work. `gate.rs` publishes a
  lock-free, monotonic 250 ms lease measured from before the pose API call;
  `near()` closes automatically if the tracking worker stalls. Expiry also
  discards the previous hysteresis latch. Stop/disconnect closes immediately.
  Distance requires connected, valid, `Running_OK` HMD/controller poses with
  finite positions; HMD/invalid controller indices are rejected. Compare raw
  tracking enum values because the wrapper panics on unknown/fallback results.
  INFO diagnostics record gate transitions, tracking quality changes, selected
  controller and measured distance, without audio or speech text. Tests simulate
  stalls and tracking loss without SteamVR or wall-clock sleeps.
- Dashboard and startup APIs require an active runtime directory containing the
  native SteamVR server. xrizer advertises these interfaces but aborts on
  unimplemented dashboard calls; reject them before creating graphics or
  querying registration. xrizer only creates OpenVR controllers after a
  compositor frame loop, which background apps never run, so on Linux `xr.rs`
  reads HMD/grip poses from a headless OpenXR session (`XR_MND_headless`,
  `khr/simple_controller` bindings, loader `libopenxr_loader.so.1`) instead.
  The OpenVR context stays open for Quit and reconnects. Ignored
  `tracks_both_controllers_through_a_headless_session` needs WiVRn. The ignored
  `xrizer_tracks_without_calling_steamvr_dashboard_stubs` test needs connected
  WiVRn/xrizer and verifies the panel-enabled worker survives and shuts down.
