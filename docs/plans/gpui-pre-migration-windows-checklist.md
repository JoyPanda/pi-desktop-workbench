# Windows regression runbook — gpui-pre migration Phase 1 (D10 gate)

**Branch:** `feat/gpui-pre-foundation` · **Plan:** `docs/plans/gpui-pre-migration.md`
**Why this exists:** the fork's Windows-only hunks (manifest no-op, white-clear
removal) and the free ClearType upstream were compiled but never run on Windows —
the development host is macOS. A cross `cargo check --target x86_64-pc-windows-msvc`
from macOS was attempted and blocks at `ring`'s C code (no Windows SDK headers);
real hardware is the gate.

Run on a Windows 10/11 machine with the MSVC toolchain (rustup `stable-x86_64-pc-windows-msvc`).

## 1. Compile + link

```powershell
git fetch origin && git checkout feat/gpui-pre-foundation
cargo check -p orbit-pi --all-targets
cargo build -p orbit-pi
```

What this proves:
- The `windows 0.58` (gpui-component) / `windows 0.62` (gpui-pre-windows) /
  `windows-sys 0.61` / `resvg 0.45` (GdiPlus) dependency graph coexists.
- **No CVT1100 duplicate resource** at link: the fork no-ops gpui-pre's manifest
  embed, so the app's own `resources/windows.manifest` is the only `RT_MANIFEST`.
  A successful link is the proof; a resource viewer on `orbit-pi.exe` can confirm
  exactly one manifest, containing `PerMonitorV2` and `longPathAware`.

## 2. Test suite

```powershell
cargo test -p orbit-pi
```

Expected: **1552 passed / 0 failed / 7 ignored** (same as macOS). Notes:
- `FakePi`'s Windows branch (`ping -n 60 … > nul`) is unaffected by the stdin-drain
  fix: `cmd` keeps its own stdout handle, so no early `ProcessExited`.
- The `#[cfg(windows)]` ClearType paths in gpui-pre-windows now compile for real.
- If a test fails here but passes on macOS, capture the name + output and bring it
  back — do not "fix" it by relaxing assertions (plan D5).

## 3. Visual / behavior checklist (run the app: `cargo run -p orbit-pi`)

ClearType (the patch that retired):
- [ ] Text edges show subpixel color fringing at 100% scale (screenshot + zoom),
      not grayscale antialiasing. Requires Windows font smoothing set to ClearType
      (default; `SPI_GETFONTSMOOTHINGTYPE`). Compare against a grayscale render if
      unsure — this is the regression D4's version lock protects.

White-clear removal (fork hunk):
- [ ] First frame on a dark theme: no white flash.
- [ ] Resize the window rapidly on a dark theme: no white flashes.
- [ ] (If reproducible) device-lost recovery (GPU driver reset / sleep-wake): no
      white frame.

DPI + manifest:
- [ ] Move the window between monitors with different scale factors: text stays
      crisp, no bitmap stretch (per-monitor-v2).
- [ ] Open a workspace whose path exceeds 260 characters: file tree / git ops work
      (`longPathAware`).

Selection + scrolling (plan §7, same items as macOS):
- [ ] Drag-select across transcript blocks, past the panel edge; word/line grains;
      double/triple-click cycling; right-click Copy Selection / Copy Message.
- [ ] While output streams: scrolled-up reader stays put; trackpad/wheel flick
      still follows the tail; jump-to-latest + unread dot work.
- [ ] Diff pane select + copy.

## 4. Report

Record pass/fail per item with screenshots for the visual ones. Any failure is a
blocking finding for the Phase 1 merge (D10); bring it back to the migration
session with the exact repro. All-pass closes step 7's Windows half; the macOS
half (human review of the fork hunks + interactive checklist) is tracked in the
plan's §6.