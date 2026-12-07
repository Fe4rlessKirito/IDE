# Accessibility & the keyboard-only walkthrough

Rush is usable without a mouse. This page is the reference for the keyboard
walkthrough and records what is covered automatically.

## Guarantees

- **Every interactive control is focusable.** Buttons, icon buttons, text
  fields, sliders, checkboxes, tabs, file/session rows and composer labels are all
  reachable with **Tab** / **Shift+Tab** (they use a `click`-sense that includes
  egui's `FOCUSABLE` flag).
- **Focus is always visible.** A single foreground pass (`paint_focus_ring` at the
  end of `App::update`) draws a 2px accent ring around whatever widget has
  keyboard focus — including custom-painted controls that would otherwise give no
  hint.
- **No focus traps.** **Escape** releases focus (egui clears the focused widget
  and closes transient layers), and every modal/popup closes on Escape.
- **Icon-only controls are labelled.** Each icon carries a plain-language
  screen-reader name (`Icon::accessible_label`), e.g. "Close", "Toggle panel",
  "New project".
- **Readable at any contrast / size.** Settings → Appearance has a **High
  contrast** theme (pure-black surfaces, brighter borders/text, thicker strokes)
  and a **Text size** slider (0.8×–1.6×) that zooms the whole UI.

## Walkthrough — core flows

### Home

1. **Tab** from the top bar into the **Settings search** box; keep Tab to reach the
   **Projects** rail, the **New session** button and the session rows.
2. **Enter** activates the focused project / session / button.

### Editing (three panes)

1. The **top bar** (`home`, chat-panel toggle, chat tabs, tools-panel toggle,
   window controls) is a single Tab row.
2. **Ctrl+P** — command palette (commands **and** files); type, **↑/↓** to move,
   **Enter** to run, **Escape** to dismiss.
3. **Ctrl+F / Ctrl+H** — find / replace; **Enter**/**Shift+Enter** next/prev;
   **Esc** closes.
4. Editor navigation: **F12** definition, **Ctrl+F12** type def, **Shift+F12**
   references, **Ctrl+T** workspace symbols, **Ctrl+.** code actions,
   **Ctrl+Space** completion, **F2** rename, **Shift+Alt+F** format.
5. **Shift+Tab** cycles the autonomy mode; **Esc** interrupts a running turn.

### Settings

1. On the Settings page the left nav is a Tab ring; the **search box** filters
   (type "contrast" → Appearance).
2. **Settings → Appearance**: Tab to the **High contrast** toggle and the **Text
   size** slider (←/→ adjust); **General/Controls/…** the same.
3. **Settings → Controls** rebinds `save`/`close`/`palette`/`find`/`send`/`terminal`.

### Dialogs

Approval, Review, git diff, Help, Logs, restart-restore and the quit/close
confirmations are modals over a scrim: **Tab** cycles their buttons, **Enter**
activates, **Escape**/the ✕ closes. The palette and model/effort menus take focus
into their own list.

## Automated coverage

Headless egui tests in `crates/ide-gui/src/app.rs` (`mod tests`):

- `keyboard_tab_cycles_focus_across_controls` — Tab visits controls in order;
  Shift+Tab walks back.
- `icon_buttons_are_keyboard_focusable` — icon-only controls are Tab-reachable.
- `escape_releases_focus_and_tab_reaches_inputs` — Tab reaches text inputs and
  Escape releases focus (no trap).
- `focus_ring_paints_only_when_something_is_focused` — the focus ring paints for a
  focused widget and is a no-op otherwise.
- `every_icon_has_a_screen_reader_label` — no icon-only control is unlabelled.

## Residual

- A human end-to-end pass on a real device with a screen reader (Narrator) is
  still recommended before 1.0; high-DPI is exercised by the text-scale setting
  but not on a physical high-DPI panel.
