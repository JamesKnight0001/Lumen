# Desktop smoke-test checklist

Run these checks in a real Linux desktop session and on a supported Windows desktop after building the platform example. Xvfb verifies GTK's API and callback path but cannot verify window manager behavior, accessibility, or physical keyboard interaction.

## Linux GTK4

- [ ] Run the GTK4 example and confirm the decorated, resizable window appears.
- [ ] Click the button and confirm the Lumen callback runs once per activation.
- [ ] Toggle the checkbox and select an item from the list; confirm the status text changes.
- [ ] Press Control-S and confirm the save handler runs.
- [ ] Use Edit > Copy and Edit > Paste to round-trip Unicode text through the system clipboard.
- [ ] Open a local file, confirm its contents appear in the editor, then save to a new path.
- [ ] Cancel an open or save dialog and confirm the app remains usable.
- [ ] Close from the window decoration and confirm clean process exit.
- [ ] Resize the window and verify the widget layout follows GTK sizing behavior.
- [ ] Use Tab and Shift+Tab to move focus and Space/Enter to activate the button.
- [ ] Focus the text field and press Ctrl+S; confirm the note saves without inserting a character.
- [ ] Check the application with the desktop's high contrast theme, larger text, and a non-default scale factor.
- [ ] Inspect the window and button labels with the desktop accessibility inspector.

## Windows Win32

- [ ] Run the controls example and confirm the native decorated, resizable window appears.
- [ ] Click the button and confirm the Win32 command notification reaches Lumen.
- [ ] Type, select, and edit text in the native edit control.
- [ ] Toggle the checkbox and select an item from the list; confirm the status text changes.
- [ ] Press Control-S and confirm the save handler runs.
- [ ] Use Edit > Copy and Edit > Paste to round-trip text through the system clipboard.
- [ ] Open a local file, confirm its contents appear in the edit control, then save to a new path.
- [ ] Cancel an open or save dialog and confirm the app remains usable.
- [ ] Close from the window decoration and confirm the message loop exits cleanly.
- [ ] Resize the window and verify native control behavior remains usable.
- [ ] Use Tab and Shift+Tab for focus navigation and Space/Enter for button activation.
- [ ] Focus the edit control and press Ctrl+S; confirm the note saves without inserting a character.
- [ ] Check high contrast, larger text, 100%, 150%, and 200% display scaling across monitors.
- [ ] Confirm control geometry responds to a per-monitor DPI change.
- [ ] Inspect accessible names and roles with Windows Accessibility Insights or Narrator.

## Callback failure and teardown

- [ ] Verify a raised Lumen callback error is available from cffi.callback_error() after dispatch and does not exit or unwind through the native event loop.
- [ ] Verify a second callback_error() call returns nil after the pending message was consumed.
- [ ] Close/destroy the widget or window before releasing registered callback pointers; verify no native callback runs after release.
