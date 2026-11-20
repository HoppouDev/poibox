# Windows packaging

- `uv run poibox-build installer` packages the current `dist/windows` output;
  run the Windows build helper first. The app version comes from root
  `Cargo.toml`. Setup executables are written to `dist/windows` and are never
  included in the next payload.
- `poibox.iss` requires Inno Setup 7. `WizardStyle=modern dark` styles both Setup
  and Uninstall. Keep `PrivilegesRequired=lowest`, no privilege override, and
  a Local AppData default directory. Shortcuts and uninstall registration are
  per-user. The stable AppId is shared by CPU/GPU builds and upgrades.
- Let Inno calculate `EstimatedSize`; do not hardcode `UninstallDisplaySize` or
  write a second uninstall registry entry. Installed app files and the generated
  uninstaller count; model downloads and settings remain separate user data.
- Linux builds use a hash-pinned compiler installed only in the private Wine
  prefix under `target/windows-installer`. Keep compiler/cache data out of dist.
  GPU installers extract x64 CRT DLLs from the pinned official Microsoft package
  with `cabextract`; they never run the elevated redistributable installer.
  Native Windows uses `VCToolsRedistDir` from a developer terminal instead.
- The runtime pin is 14.52.37029; cabinet `a4` is its x64 minimum CRT payload.
  If updating the archive, verify its layout and hash before changing extraction.
  Update app-local runtime pins to ship security fixes with future installers.
- Only owned runtime files are cleared during upgrades (including GPU to CPU).
  Never recursively delete the app directory, models or configuration during
  uninstall. SteamVR startup should be unregistered in the app before removal.
- `uv run pytest tests/test_windows.py tests/test_common.py` checks payload
  selection, local runtime validation and cached-download integrity offline. Use
  a separate private Wine prefix for actual install/uninstall checks; verify
  HKCU registration, a positive calculated size, no HKLM entry and retained
  data.
