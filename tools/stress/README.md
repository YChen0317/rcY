# Privacy & Virtual Display Stress Suite

Use [this runner](privacy-vdisplay-stress.mjs) for attended Windows end-to-end tests. It launches viewers with a separate `APPDATA` under the output directory and can reuse your real device key to connect.

> [!WARNING]
> Only target an authorized test computer with a local recovery path. The runner can close **all** virtual displays on the host, including existing ones. The golden suite can lock the workstation. Save any work first and keep logs private.

## Usage

From the repository root, check the options first. The second command runs the suite. Replace `test-pc` with the intended test device.

```powershell
node tools/stress/privacy-vdisplay-stress.mjs --help
node tools/stress/privacy-vdisplay-stress.mjs --device test-pc --exe target/debug/remote-control.exe
```

## Options

- `--device <name-or-id>`: Required. Target host resolved via `remote-control devices --json`.
- `--suite <s1-s5|golden|perm|all>`: Suite to run (default: `s1-s5`).
- `--exe <path>`: Path to local `remote-control.exe` (default: `target/fast/remote-control.exe`, fallback `target/release/remote-control.exe`).
- `--out <dir>`: Output directory for logs, `summary.json`, and isolated `APPDATA` (default: timestamped dir under `os.tmpdir()`).
- `--help`, `-h`: Print CLI usage and exit.

## Suites

- `s1-s5`: Interleaved add/remove with physical privacy (`S1`), rapid privacy toggle x3 (`S2`), slot 0 + 4 normal virtual display quota (`S3`), hard-kill grace reconnect (`S4`), and overlay display switching (`S5`).
- `golden`: Core regression checks `GP-1` through `GP-8` (mode retention, middle deletion, repeated toggles, add/remove under privacy, slot 0 quota, grace reuse, lock/unlock reconcile, overlay switching).
- `perm`: Suite A (`A1`–`A3` chained long-run and grace/post-grace disconnect) and Suite B (`B1`–`B4` `auto_privacy` x `remember_vdisp` matrix).
- `all`: Runs `s1-s5`, `golden`, and `perm` sequentially.
