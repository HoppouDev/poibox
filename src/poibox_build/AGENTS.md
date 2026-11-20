# Python build tools

- This package runs from the checkout using uv's editable install. Native tools,
  pinned sources and intermediate artifacts stay under `target`; shipping output
  stays under `dist/<platform>`. Packaging assets remain in `packaging/`.
- `cli.py` owns Typer argument parsing. Build modules expose typed functions;
  `common.py` owns paths, downloads, version and process priority. Avoid path
  injection or importing scripts by filename. Use Loguru for tool messages;
  leave subprocess output attached so compiler diagnostics remain visible.
- `builds.py` runs stages in order in separate Python processes, preserving
  environment isolation. Keep per-platform packaging after the relevant app
  build, since the next build replaces that platform's shipping directory.
- Follow the packaging invariants in
  [Windows notes](../../packaging/windows/AGENTS.md) and
  [Linux notes](../../packaging/linux/AGENTS.md) when changing those modules.
- All functions, including tests, have type annotations. Strict basedpyright,
  Ruff and pytest run through prek. Keep tests offline and use temporary paths;
  actual installers and sandbox checks use private Wine/Flatpak environments.
