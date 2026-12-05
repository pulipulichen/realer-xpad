# Changelog

## 2026-12-05

- Draw checklist boxes at the task marker in both views, including empty `- [ ]` and `- [x]` items. Insert the Markdown separator with the first body text so keyboard and IME input preserve the task and its checked state. Check rendered pixels and undo in the UI tests ([#27](https://github.com/pulipulichen/realer-xpad/issues/27)).
- [CI run 47476591501](https://github.com/pulipulichen/realer-xpad/actions/runs/47476591501) at `d0d3e3c` passed Debian. Fedora's headless UI test found accent pixels for both empty boxes but counted four for the unchecked box against a minimum of 21. Allow antialiased pixels and check for visible unchecked ink and additional ink in the checked box.
- Keep original Markdown in the editor while drawing checklist boxes with the same layout in edit and read views. Defer Markdown restyling while an input method is composing ([#23](https://github.com/pulipulichen/realer-xpad/issues/23)).
- Reuse a modeless Text Cleanup window that operates on the selected note's current buffer and can switch notes ([#24](https://github.com/pulipulichen/realer-xpad/issues/24)).
- On [CI run 47473972793](https://github.com/pulipulichen/realer-xpad/actions/runs/47473972793) at `f8c1320`, all unit tests passed. The Text Cleanup UI test timed out requesting activation through GTK on headless Wayland. Drive focus changes through Sway's IPC in the headless test to exercise switching between the two windows.
- Add a red swatch and choose unused colors from visible notes before cycling through the palette. Cover color persistence, hidden notes, and manual color changes in regression tests ([#25](https://github.com/pulipulichen/realer-xpad/issues/25)).

## 2026-12-04

- Position new X11 notes using their mapped window bounds and monitor panel reservations in X11 root pixels. Verify the resulting position and request a smaller initial window when it exceeds the work area ([#17](https://github.com/pulipulichen/realer-xpad/issues/17)).
- Select the editor before presenting a new note and make one timestamped X11 activation request after placement if the newest note still needs focus ([#16](https://github.com/pulipulichen/realer-xpad/issues/16)).
- Check scaled coordinates, monitor-specific panel struts, visible frame bounds, and editor focus in regression tests.

## 2026-12-03

- Add shared Preferences for new-note size and pinning, with the same entry point from the tray, Notes Manager, and note menus (#10, #13, #14).
- Start in the background and create a new note on either left- or middle-click of the tray icon (#11, #12).
- Update AppImage smoke tests to check cold startup with both empty and populated note stores, then open a window with an explicit command.

## 2026-11-28

- Replace the note toolbar's zoom glyphs with bundled symbolic A+ and A− icons and show the keyboard shortcuts in the tooltips ([#8](https://github.com/pulipulichen/realer-xpad/issues/8)). Breeze's equivalent icons use arrows.
- On a Kubuntu 24.04 VM, KWin 5.27's Maximizing placement policy reproduced [#9](https://github.com/pulipulichen/realer-xpad/issues/9) with the previous AppImage: the initial Wayland window was 1280 × 900 on a 1280 × 900 output. Only for new notes outside Hyprland, request an ordinary initial window and try restoring it once if the compositor maximizes it or makes it fullscreen. Window rules can still enforce their own state or dimensions.
- Check the mapped note's content allocation and window state for the 300 × 300 default and a custom 420 × 260 size.
- [CI run 46106807006](https://github.com/pulipulichen/realer-xpad/actions/runs/46106807006) at `8cfb733`: Debian passed. Fedora's headless Wayland UI test allocated 800 × 1000 to the second note instead of 420 × 260, consistent with sway tiling half the 1600 × 1000 test output. The integration test now registers the same application ID as the AppImage so sway's floating rule matches.
- [Preview 0.0.1-dev.93](https://github.com/pulipulichen/realer-xpad/releases/tag/preview-0.0.1-dev.93-46107079908.1) at `ea9c55d` passed CI, but Kubuntu 24.04 exposed two remaining problems with the Maximizing placement policy. KWin maximized Wayland notes after the first frame, and X11/XWayland switched to an 853 × 600 restore geometry. Keep the requested size in KWin's initial size hints during placement and then enable ordinary resizing.

## 2026-11-25

- [CI run 45427356234](https://github.com/pulipulichen/realer-xpad/actions/runs/45427356234) at `9ca2996`: all builds passed, including the Flatpak SDK update and AppImage smoke test. The workflow skipped publishing because the run was triggered by a push to `main`, with no `v*` tag.
- Publish each successful AppImage build on `main` directly to GitHub Releases as a prerelease, using a preview tag tied to the workflow run. The version-tag release job still publishes the full set of packages.

## 2026-11-24

- [CI run 45425319205](https://github.com/pulipulichen/realer-xpad/actions/runs/45425319205) at `7b2c0d8`: the Flatpak builder failed while updating `org.gnome.Sdk//51` with `Invalid cross-device link`, then exited with code 139. Lint, both GTK test jobs, the Linux build, and AppImage passed.
- Mount the preinstalled Flatpak runtimes in a fresh Docker volume so OSTree can update SDK deployments on a writable filesystem. The next CI run on `main` verifies the build and bundle upload. This change does not create a release tag.
