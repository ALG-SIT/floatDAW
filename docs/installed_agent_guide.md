# Float DAW: installed headless workflow for Codex and Claude Code

This guide is embedded in `floatctl guide`. No source checkout, Rust, Node.js,
Python, DAW window, or agent-specific global configuration is required.

## Locate the installed CLI

macOS (adjust the app path if it was installed elsewhere):

```sh
CTL="/Applications/Float DAW.app/Contents/MacOS/floatctl"
"$CTL" guide
```

Windows PowerShell: use `floatctl.exe` inside the Float DAW installation directory,
alongside `float-desktop.exe`. The Start Menu shortcut's target identifies that
directory; it may be a per-user or all-users installation. For a per-user NSIS
installation, read its registered location:

```powershell
$installation = Get-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Float DAW'
$ctl = Join-Path $installation.InstallLocation.Trim('"') 'floatctl.exe'
& $ctl guide
```

For an all-users installation, use the same uninstall key under `HKLM:` instead.
The NSIS `both` mode uses MultiUser initialization; do not assume `/D=...` is
the final installation location. Per-user installs normally use
`$env:LOCALAPPDATA\Programs\Float DAW`.

The CLI locates the sibling runtime automatically. `FLOAT_DESKTOP_BIN` is an
optional explicit override, useful if the CLI has been copied elsewhere.
Adding the installation directory to PATH is optional.

## Start and discover the editing language

Use a new absolute project path. In the examples, replace `P` with that path.
`--no-audio` uses a paced audio backend so plugins can process without a sound
device. Omit it to use the configured device. GUI and headless share settings;
set `FLOAT_CONFIG_DIR` only when a separate settings directory is intended.

```sh
"$CTL" launch --project P --new-project --no-audio --http-port 0
"$CTL" --project P describe
"$CTL" --project P get_command_schema '{"kind":"add_track"}'
"$CTL" --project P get_command_schema '{"kind":"insert_effect"}'
"$CTL" --project P get_command_schema '{"kind":"add_clip"}'
```

`describe` publishes methods, parameter names, command availability and schema
version. `get_command_schema` returns the actual tagged Command JSON schema,
including MIDI content definitions. Discover UUIDs and revisions from `state`;
generate fresh UUIDs for new tracks, clips and plugin instances. Apply edits with
`apply_batch`, using its `batch.commands` array and `base_revision` fence.
Batch validation is atomic. Do not edit `project.json` directly.

For PowerShell or complicated JSON, write UTF-8 JSON-lines to a file and use
`floatctl --project P script FILE`. Each line is `{"method":"…","params":{…}}`.
The file runs sequential requests; all-or-nothing edits belong in one
`apply_batch` request. UTF-8 with or without an initial BOM is accepted,
including files written by Windows PowerShell 5. Pass Windows paths as Windows paths.

## Choose, play and preserve external plugins

```sh
"$CTL" --project P scan-plugins --seconds 120
```

The CLI repeats bounded discovery passes using the cache until scanning
finishes; it waits for the existing worker rather than starting overlapping
workers. Large cold installations may require several passes. A failed scan
can still contain usable entries; inspect availability and reasons for each
candidate. Individual RPCs are `start_plugin_scan`, `get_plugin_scan_status`,
and `get_plugin_catalog`. Select an enabled,
available `instrument` entry for a MIDI track or `effect` entry for processing.
Use the catalog's exact `id` with `insert_effect`; VST3 class IDs distinguish
products in a Waves shell. Add MIDI clips with musical ticks (960,000 ticks per
quarter note) or the timebase given by the schema. One chain has one instrument.

An existing VST3 project also needs the class-ID scan cache on this installation.
With a fresh configuration, scan before opening it. If it was already opened
with unresolved plugins, scan, then shut down without saving and relaunch the
project to rebuild its graph against the populated cache. Check plugin health
and preview fidelity: audible built-in fallback does not prove the requested
external instrument loaded.

Use `get_plugin_editor_state` to discover parameter IDs and ranges, then
`set_plugin_editor_parameters` with `instance_id`, `parameters` and
`base_revision` to change a preset's exposed controls atomically. Native editor
windows require GUI mode. A newly inserted sample instrument can have an empty
program: available health alone does not establish audible sound. Reopen a saved
project with its preserved plugin state for vendor presets not exposed as host
parameters. Vendor-specific `.nki`/`.nksf` files are not generic plugin states.
Plugin licensing, libraries and CPU architecture must match the installation.
The current external formats are VST3, AU on macOS, and CLAP. Legacy VST2
`.vst` bundles and cross-architecture bridges are not supported.

```sh
"$CTL" --project P play
"$CTL" --project P capture /absolute/path/check.wav --seconds 2
"$CTL" --project P stop
"$CTL" --project P state
"$CTL" --project P save_project '{}'
```

Check finite nonzero peak/RMS, zero dropped samples, runtime xrun deltas and
`tracks[].plugin_health` status/underrun deltas. `render_preview` and
`export_audio` provide file rendering; `analyze_project` (read-only) returns
whole-mix loudness, spectrum, clipping and stereo metrics; use `describe` for their parameter names.
Preview `fidelity` and export-progress `warnings` identify degraded processing
and unverified plugin loading readiness. A successful export request starts a
job: wait for its terminal progress event, then inspect the output audio.

After saving, verify `has_unsaved_changes=false`,
`plugin_state_capture_incomplete=false`, and external effects' `state_ref`.
`shutdown` does not save. Wait for shutdown to finish and the project session
lock to be released; retry launch if it reports a busy session lock. Reopen with `launch --project P --no-audio` (without
`--new-project`) and verify the saved state and audio again.

Automation is authenticated local access with the trusted UI's edit policy.
Protect `P/.floatdaw/automation.json`: it contains a per-launch token, which
must not be copied into reports, source control or messages. External MCP keeps
its separate proposal-only policy. Nothing in this workflow grants a cloud
upload or modifies Codex/Claude Code global configuration.
