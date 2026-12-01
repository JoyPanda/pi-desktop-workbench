## Review — gpui-pre migration fork-patch audit

**Method.** I verified both vendored trees byte-for-byte against the pristine crates.io 0.3.3 tarballs (streamed to stdout, no files written). `gpui-pre` sha256 matches `UPSTREAM.md` (`f8b0f6f5…`); the vendored tree differs from pristine in **exactly five files** — `Cargo.toml` (fork header + dropped `[[example]]`/`[[test]]` targets only), `build.rs`, `src/elements/list.rs`, `src/window.rs`, `src/app/test_context.rs`. `gpui-pre-windows` differs in **exactly one** — `src/directx_renderer.rs`. No undocumented hunks exist. Every claim below is grounded in the vendored source, the pristine diff, or the locked `gpui-base-0.6.0`/`gpui-component-0.6.0` registry sources.

---

### Hunk 1 — `list.rs` three wheel fixes — **SOUND**

Evidence (vendored `third_party/gpui-pre/src/elements/list.rs`):
- Clamp-before-delta: `:919` `let base = self.scroll_top(scroll_top).min(scroll_max).max(px(0.));` then `:920` `new_scroll_top = (base - delta.y)…`. Pristine subtracted from the unclamped past-the-end sentinel first.
- Top-of-viewport row: `:950` `visible_range(&self.items, height, &new_logical_scroll_top)` (pristine passed the incoming `scroll_top` sentinel).
- Live-offset listener: `:1611-1613` reads `event.delta.pixel_delta(...)`, `list_state.logical_scroll_top()`, `list_state.viewport_bounds().size.height` per event; pristine captured `prepaint.layout.scroll_top` + a frame-local `accumulated_scroll_delta` and coalesced every delta onto the first-paint offset.

**FollowMode / stop_following double-correction check (owner ask):** no double correction. `scroll()` calls `stop_following()` for `delta.y > 0` (`:942`), so the next `layout_items` tail-force (`:1049-1056`, gated on `follow_state.is_following()`) is decoupled before it can re-pin; the reader lands exactly one notch above the true bottom. Scrolling down (`delta.y < 0`) clamps to `scroll_max`, sets `logical_scroll_top = None` (`:930-932`), leaves `is_following` true, and the tail-force reproduces the same position — idempotent. `rebase_pending_scroll` (`:937`) is upstream, unchanged; the fork only renamed the local. The live-read fix is precisely what removes the gesture-replay yank.

**Adversarial scenario that would break it:** a remeasure that changes `logical_scroll_top` *between* paint and the wheel event now applies the delta to the new live position rather than the stale painted one — but that is the intended behavior, and sequential coalesced events accumulate correctly because each `scroll()` updates `logical_scroll_top` before the next reads it. No regression found.

**Recommendation:** keep. Consumers are real (`message_scroller.rs:97` `visible_range.start`, `:213` `is_following_tail`, `:258` `remeasure_items`).

---

### Hunk 2 — `directx_renderer.rs` transparent clear — **SOUND** (with a ClearType invariant to record)

Evidence: `third_party/gpui-pre-windows/src/directx_renderer.rs:354-359` clears `[0.0;4]` for every appearance; pristine cleared `Opaque => [1.0;4]`. The `_background_appearance` param is retained for `draw`/`render_to_image` callers.

**ClearType-over-transparent-clear check (owner ask):** composition preserves the opaque backdrop ClearType needs, for two independent reasons:
1. The subpixel pipeline uses dual-source blending (`SrcBlend = SRC1_COLOR`, `DestBlend = INV_SRC1_COLOR`, `:1513-1514`) and **masks out alpha writes** (`:1519-1520`). Glyph RGB blends against whatever opaque destination is already in the framebuffer — the app's background quad — not against the clear.
2. `gpui_component::Root` paints `.bg(theme.background).size_full()` (`root.rs:589-590`) before any text, so every glyph sits on an opaque quad. The default swapchain is `CreateSwapChainForComposition` with `DXGI_ALPHA_MODE_PREMULTIPLIED` (`:1314-1317`; selection is by `disable_direct_composition` env, `:877`, not by appearance), and that surface is opaque (alpha=1) wherever the bg quad covers. The transparent clear is fully covered in-frame.

**Adversarial scenario:** subpixel text drawn over a region with *no* opaque bg quad would fringe against transparency — but that is a pre-existing GPUI constraint (the blend-state comment at `:1516` says transparent subpixel text is meaningless), not introduced by this fork, and the app's full-window Root bg precludes it. The only behavioral delta is the flash color during resize/first-frame/device-lost (transparent vs white), which is the intended fix and matches the retired 0.2.2 patch.

**Recommendation:** keep. Record two invariants in `UPSTREAM.md`: the window must stay `WindowBackgroundAppearance::Opaque` (`main_window.rs:166`) and Root must keep a full-window opaque bg. Owner's Windows regression pass empirically confirms ClearType.

---

### Hunk 3 — `build.rs` manifest no-op — **SOUND** (complete)

Evidence: `third_party/gpui-pre/build.rs:3-14` removes the `embed_resource()` call; pristine embedded `resources/windows/gpui.manifest.xml`. The `windows-manifest` feature stays declared (`Cargo.toml:90`) because `gpui-pre-platform` enables it unconditionally (`gpui-pre-platform-0.3.3/Cargo.toml:84`).

**Completeness check (owner ask):** gpui-pre is the **only** manifest embedder in the family. `gpui-pre-windows/build.rs` compiles HLSL only; `gpui-component`/`gpui-base`/`gpui-ai`/`gpui-component-macros`/`gpui-kit-assets` contain no `embed_resource`/`RT_MANIFEST`. The app's `crates/orbit-pi/build.rs:149` emits `1 24 "windows.manifest"` (the sole RT_MANIFEST). No second consumer → no residual CVT1100 risk.

**Recommendation:** keep. D9 satisfied.

---

### Hunk 4 — `window.rs` `cfg(test)` `is_dirty` — **SOUND** (production-isolated)

Evidence: `third_party/gpui-pre/src/window.rs:2546-2551`, gated `#[cfg(any(test, feature = "test-support"))]`; a pure reader of `self.invalidator.is_dirty()`. `test-support` is a **dev-dependency** feature only (`crates/orbit-pi/Cargo.toml:233-236`), so this is not compiled into production. Sole consumer: `message_scroller.rs:1234-1235` (`simulate_next_frame(cx) > 0 && window.is_dirty()`).

**Recommendation:** keep. Zero production surface.

---

### Hunk 5 — `window.rs` dispatch-time modality refresh — **SOUND for production; RISK on rationale/verification** (HIGH SCRUTINY)

Evidence: pristine marked dirty pre-dispatch (`if last_input_modality != old_modality { self.refresh() }`); the fork captures `modality_changed` at `:5234` and refreshes **after** dispatch at `:5375-5382`, before the `caused_invalidation` check (`:5384`). The modality **value** is still assigned pre-dispatch (`:5228-5233`) in both versions.

**Adversarial testing of "modality only affects paint":**
- The claim is **technically inaccurate**: modality also gates `HitboxId::is_hovered` (`window.rs:774-783`, returns false under keyboard modality), which is read during *mouse dispatch* and by `on_hover` listeners (`div.rs:1705-1709`). **However**, because the modality assignment stays pre-dispatch, every dispatch-time read sees the same value in both versions. The fork removes only the *forced synchronous draw*, not any dispatch-time modality read.
- **First key after mouse move:** `dispatch_key_event` draws iff `is_dirty` (`:5623`). On a *clean* window the fork dispatches against the last frame — which is current by definition (any state change would have dirtied it). Key dispatch uses the dispatch tree + focus, neither of which depends on hover-modality, so the removed forced draw changes no key routing.
- **Focus-visible latency:** the ring paints on the next frame via the post-dispatch `refresh()` (waker fires, `:203-205`) instead of mid-dispatch. Same pixels, ≤1 frame, and the fork *coalesces* away an intermediate ring-at-old-focus frame that upstream could present. No rendered-output regression; arguably cleaner.
- **Rapid modality flips:** `refresh()` is idempotent; final modality = last event; one coalesced draw. No accumulation.
- **Nested/queued dispatch:** the fork is *safer*. `dispatch_mouse_event` `mem::take`s `mouse_listeners` (`:5580`) and restores them after (`:5601`); a nested `dispatch_key_event` that draws mid-mouse-dispatch would rebuild `rendered_frame.mouse_listeners` and then have them clobbered by the restore. Upstream's pre-dispatch modality refresh made such a mid-dispatch draw more likely; the fork reduces it.
- **`input_rate_tracker`:** `set_dirty(true)` increments `update_count` (`:203`); the fork refreshes before the `caused_invalidation` comparison, so modality flips still count identically.

**Production verdict:** no rendered-output or routing change. The probe-harness motivation does **not** leak into production behavior.

**The RISK (P2, documentation/verification):** the stated mechanism in `UPSTREAM.md` hunk 4 does not fully account for the fix:
1. It claims "`dispatch_key_event`/`dispatch_mouse_event` begin by drawing a dirty window." **`dispatch_mouse_event` does not draw** — it begins with `hit_test` (`:5564-5565`); only `dispatch_key_event` draws (`:5623`).
2. `VisualTestContext::draw` itself calls `window.refresh()` (`test_context.rs:915`), leaving the window dirty. So the *first* key's pre-dispatch draw in `dispatch_key_event` still fires in the fork (dirty from the probe, not from modality). Hunk 5 alone therefore does not eliminate the first-key probe-frame replacement; the harness's repaint-before-each-press (`test_harness.rs:16-25`) plus hunk 6 are what keep probes alive across keys.

**Recommendation:** keep the hunk (production-sound), but (a) correct the two `UPSTREAM.md` imprecisions, and (b) have the owner name/bisect the specific regression test that required hunk 5, since the documented mechanism doesn't by itself explain a first-key fix. This is a verification gap, not a demonstrated defect — the suite passes.

---

### Hunk 6 — `test_context.rs` arena-clear deferral — **SOUND** (production-isolated)

Evidence: `third_party/gpui-pre/src/app/test_context.rs:917-922` replaces `arena_scope.exit(&cx.element_arena).clear(cx)` with `let _arena_clear = arena_scope.exit(&cx.element_arena);`. The module is gated `#[cfg(any(test, feature = "test-support"))]` (`app.rs:71-72`), dev-only.

**Safety check:** `ArenaClearNeeded` is `#[must_use]` but has **no `Drop` impl** (`window.rs:458-490`) — dropping it without `.clear()` is safe (no panic); binding to `_arena_clear` suppresses the lint. `ElementArenaScope::exit`/`Drop` still balances `begin_scope`/`end_scope` (`:417-427`, `:431-456`), so scope depth stays correct. The clear is deferred to the next real `Window::draw`, which prepaints the probe's `next_frame.deferred_draws` *before* clearing — fixing the "ArenaRef after Arena cleared" panic. The `Window::draw` arena machinery is upstream, untouched.

**Recommendation:** keep. Zero production effect.

---

## Merge-readiness summary — the three owner-flagged focus points

### A. Hunk 5 dispatch timing — **OK with notes**
Production behavior is preserved: modality assignment stays pre-dispatch, the removed forced draw changes no key routing or final pixels, and nested dispatch is safer. The "modality only affects paint" claim is imprecise (modality gates `is_hovered` used in dispatch) but the fork doesn't alter dispatch-time reads. **Gate condition:** fix the two `UPSTREAM.md` imprecisions and identify the gating regression test (the probe's own `refresh()` means hunk 5 alone doesn't explain a first-key fix). Non-blocking for merge given the passing suite; recommend before release.

### B. Root native-selection suppression — **RISK (fragile by construction), test is adequate**
Mechanism verified: `Root` paints `.child(TextSelectionLayer).child(self.view)` (`root.rs:594-595`), so the layer's capture handler (which **resets** suppression, `gpui-base text_selection.rs:1888`) registers before the app's root `capture_any_mouse_down` (which **sets** it, `app/view.rs:607-609`). Capture runs in registration order (reset→set); bubble runs reverse, so the layer's bubble check (`:1898/:1909`) sees the flag set → inert. Suppression is per-press, re-asserted every press by the shell root.

**What breaks it silently:** any upstream change that (a) moves the layer's reset from capture to bubble, (b) paints/registers the layer *after* the child (e.g., as a top overlay), or (c) adds a second reset before the bubble check. All flip reset-after-set and re-enable native selection with no compile error.

**Test adequacy:** `root_native_selection_stays_inert_while_the_app_owns_selection` (`main_window.rs:307-329`) has a live control (`suppress=false` selects) proving the layer is active, and the suppressed arm asserts empty. It uses `Root::new(probe).bordered(false)` — the same paint order as production (Root's direct child), so it **does fail** if the ordering breaks in this configuration. Gap: it won't catch a break that only manifests in the real app's deeper tree, but the suppression lives on the shell root (Root's direct child), matching the probe.

**More robust alternatives:** the cleanest is **not mounting the layer**, but `gpui-component-0.6.0` `Root` exposes no opt-out (`bordered`/`window_shadow_size` are the only builders; `TextSelectionLayer` is unconditional at `root.rs:594`). Permanent suppression is impossible without forking gpui-base (the layer resets every capture) — rejected by D6. So the current capture-order hatch is the least-fork option available at 0.6.0. **Recommendation:** keep, but add a comment pinning the invariant ("layer must paint before the app view; reset must stay in capture") and keep the regression test as the tripwire; revisit if a future gpui-component offers a layer opt-out. Merge-OK with the fragility recorded.

### C. `bordered(false)` on Root — **SOUND**
`bordered()` controls only Root's in-scene `window_border()` wrapper (`root.rs:600-607`), never the platform's native decoration. On macOS/Windows `window_decorations()` is `Decorations::Server` (`platform.rs:924-925`; app default `WindowDecorations::Server`, `window.rs:1579`), and the Server branch of `WindowBorder::render` adds no padding/border/shadow and never calls `set_client_inset` (`window_border.rs:147-216`); `SHADOW_SIZE = px(0)` on non-Linux (`:12-15`). So `bordered(false)` is a **visual no-op on macOS/Windows** — native titlebar/traffic lights (`platform.rs:1646-1668`, `appears_transparent`) are untouched. On Linux it avoids the 20px CSD shadow inset (`SHADOW_SIZE = px(20)`, `:14`) the app never wanted. Platform decoration is preserved on all three platforms; no macOS/Windows side effect.

---

## Overall merge verdict: **OK with notes**

All six hunks are exactly as documented, minimal, and production-sound; hunks 4 and 6 are fully test-isolated; hunk 3 is complete; hunks 1 and 2 are correct with invariants worth recording. No P0/P1 blockers found. Carry-forward notes (all P2, non-blocking):
1. **A:** correct `UPSTREAM.md` hunk 4 (`dispatch_mouse_event` doesn't draw; probe's own `refresh()` dirties the window) and name the gating regression test for hunk 5.
2. **B:** record the capture-order fragility and keep the tripwire test; no layer opt-out exists at gpui-component 0.6.0.
3. **2:** record the Opaque-window + full-window-Root-bg invariants that ClearType correctness depends on.

The D4 version lock (`=0.3.3`/`=0.6.0`) is what keeps every finding above reproducible; a float would silently invalidate the ClearType, suppression-order, and dispatch-timing analyses. Owner's Windows regression (D10) passed; this report is the human-review input for the merge gate.

*Read-only confirmed: no files or directories were created; pristine-crate comparison was streamed to stdout only.*