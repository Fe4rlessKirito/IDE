//! The eframe frame loop: poll ordering, startup timing, dropped-file handling, modal ordering, focus ring and frame stats.

use std::time::Instant;

use super::*;

impl eframe::App for RushApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        // The composer re-sets this while it draws; if the composer isn't on
        // screen this frame, the mention popup must not linger at a stale spot.
        self.mention_input_rect = None;
        // Record the first-frame startup time (main sets `BOOT` at entry). Written
        // to `<config>/startup_ms.txt` so the harness can read it deterministically.
        if !self.startup_logged {
            self.startup_logged = true;
            if let Some(boot) = crate::BOOT.get() {
                let ms = boot.elapsed().as_millis();
                tracing::info!(startup_ms = ms as u64, "first frame");
                let path = ide_core::config::Config::dir().join("startup_ms.txt");
                let _ = std::fs::write(path, ms.to_string());
            }
        }
        self.poll_browser();
        self.sync_browser_visibility();
        self.poll_agent();
        self.poll_project_load();
        self.poll_git();
        self.poll_mcp();
        self.poll_approval();
        self.poll_probe();
        self.poll_models();
        self.poll_model_metadata();
        self.poll_update();
        self.poll_folder_picker();
        self.poll_github_login();
        self.ensure_github_login();
        self.poll_lsp();
        // Keep polling while model lists load (the manager updates live).
        if !self.models_fetching.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        // Debounced document sync so we don't flood the language server.
        if let Some(since) = self.lsp_dirty_at {
            if since.elapsed() > std::time::Duration::from_millis(350) {
                self.lsp_dirty_at = None;
                self.lsp_change_active();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            }
        }

        if self.show_icons {
            self.icons_gallery(ctx);
            return;
        }

        // Guard against losing unsaved edits when the window is closed (the
        // custom title bar, the palette's Quit, or the OS).
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.allow_quit && self.any_dirty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending_quit = true;
            } else if !self.allow_quit {
                // No unsaved work: record the scroll position before we exit.
                self.flush_scroll();
            }
        }

        // Mirror dirty buffers to the crash-safe backup dir.
        self.autosave_backups();

        // Drag-and-drop: open dropped files, or switch to a dropped folder.
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        for path in dropped {
            if path.is_dir() {
                self.project_path = path.display().to_string();
                self.open_project();
            } else {
                self.open_file(path);
            }
        }

        let save_binding = self.binding("save");
        if key_spec_matches(ctx, &save_binding) {
            self.save_file();
        }
        let close_binding = self.binding("close");
        if key_spec_matches(ctx, &close_binding) {
            if let Some(index) = self.active_file {
                self.close_file(index);
            }
        }
        // In-file find/replace.
        let find_binding = self.binding("find");
        if key_spec_matches(ctx, &find_binding) {
            self.find_open = true;
            self.find_request_focus = true;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::H)) {
            self.find_open = true;
            self.find_replace_open = true;
            self.find_request_focus = true;
        }
        if self.find_open {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.find_open = false;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F3)) {
                if ctx.input(|i| i.modifiers.shift) {
                    self.find_prev();
                } else {
                    self.find_next();
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                if ctx.input(|i| i.modifiers.shift) {
                    self.find_prev();
                } else {
                    self.find_next();
                }
            }
            self.recompute_find();
        }
        let send_binding = self.binding("send");
        if key_spec_matches(ctx, &send_binding) {
            self.send();
        }
        let palette_binding = self.binding("palette");
        if key_spec_matches(ctx, &palette_binding) {
            self.palette_open = !self.palette_open;
            self.palette_query.clear();
            self.palette_index = 0;
        }
        // Language-server actions.
        if ctx.input(|i| i.key_pressed(egui::Key::F12)) {
            if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift) {
                self.request_implementation();
            } else if ctx.input(|i| i.modifiers.ctrl) {
                self.request_type_definition();
            } else if ctx.input(|i| i.modifiers.shift) {
                self.request_references();
            } else {
                self.request_definition();
            }
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::T)) {
            self.workspace_symbols_open = !self.workspace_symbols_open;
            if self.workspace_symbols_open {
                self.workspace_query.clear();
                self.request_workspace_symbols();
            }
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Period)) {
            self.request_code_actions();
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Space)) {
            self.request_signature();
        }
        if ctx.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Space))
        {
            self.request_completion();
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::H)) {
            self.request_hover();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F2)) && self.active_file.is_some() {
            self.rename_open = true;
            self.rename_input.clear();
        }
        if ctx.input(|i| i.modifiers.shift && i.modifiers.alt && i.key_pressed(egui::Key::F)) {
            self.request_format();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.hover_text = None;
            self.signature_help.clear();
            self.completion_items.clear();
            self.completion_request = None;
        }
        // Quick actions that mirror the welcome buttons and the tools panel.
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::R)) {
            self.open_tool_tab(SidebarTab::Review);
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::B)) {
            self.open_tool_tab(SidebarTab::Browser);
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::T)) {
            self.toggle_terminal();
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::E)) {
            self.focus_explorer();
            self.show_home = false;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::M)) {
            self.open_tool_tab(SidebarTab::Memory);
            self.show_home = false;
        }
        // Shift+Tab cycles autonomy mode (as in Claude Code / Cursor).
        if ctx.input(|i| i.key_pressed(egui::Key::Tab) && i.modifiers.shift) {
            self.mode = self.mode.next();
        }
        // Esc interrupts a running turn.
        if self.busy && !self.palette_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stop_agent();
        }
        // Toggle the integrated terminal (default Ctrl+`).
        let terminal_binding = self.binding("terminal");
        if key_spec_matches(ctx, &terminal_binding) {
            self.toggle_terminal();
        }

        self.top_bar(ctx);
        // With a file open the editor owns the centre; the agent chat rides in
        // a panel on the left (the tools panel stays on the right).
        if !self.show_home
            && !self.show_settings
            && !self.show_agent_setup
            && self.active_file.is_some()
            && self.show_chat_panel
        {
            self.chat_side_panel(ctx);
        }
        if !self.show_home
            && !self.show_settings
            && !self.show_agent_setup
            && self.active_file.is_some()
            && !self.show_chat_panel
        {
            self.chat_collapsed_rail(ctx);
        }
        if !self.show_home && !self.show_settings && !self.show_agent_setup {
            self.extra_panel(ctx);
        }
        self.main_panel(ctx);
        self.panel_toggle(ctx);
        self.integrations_modal(ctx);
        self.model_manager_modal(ctx);
        self.new_project_modal(ctx);
        self.rename_modal(ctx);
        self.close_confirm_window(ctx);
        self.quit_confirm_window(ctx);
        self.restore_window(ctx);
        self.approval_window(ctx);
        self.git_window(ctx);
        self.review_window(ctx);
        self.help_window(ctx);
        // First run: offer the three agent capabilities once (skippable).
        if !self.show_home
            && !self.show_settings
            && !self.show_agent_setup
            && !self.core.config().ui.agent_setup_seen
            && !self.busy
            && !demo_harness()
        {
            self.show_agent_setup = true;
            self.agent_setup_step = self.core.config().ui.agent_setup_step.min(2) as usize;
        }
        self.logs_window(ctx);
        self.context_window(ctx);
        self.palette(ctx);
        self.model_menu(ctx);
        self.effort_menu(ctx);
        self.mention_menu(ctx);
        self.completion_popup(ctx);
        self.references_window(ctx);
        self.workspace_symbols_window(ctx);
        self.code_actions_window(ctx);
        self.find_bar(ctx);
        self.image_preview(ctx);
        self.toast_pill(ctx);

        // One foreground pass gives every focused control (including custom-
        // painted ones) a visible focus ring for keyboard navigation.
        let skip: Vec<egui::Id> = [
            self.composer_input_id,
            self.terminal_input_id,
            self.editor_focus_id,
        ]
        .into_iter()
        .flatten()
        .collect();
        paint_focus_ring(ctx, &skip);

        // Poll the shell while the terminal tab is visible; egui otherwise
        // sleeps between input events and would never drain the PTY.
        if self.show_extras
            && !self.show_home
            && self.active_tool_tab() == Some(SidebarTab::Terminal)
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }

        record_frame(self, frame_start, ctx);
    }
}

/// Record this frame's UI build time and, while the typing/scroll harness is
/// active, drive continuous repaints and write the latency summary when done.
pub(super) fn record_frame(app: &mut RushApp, start: Instant, ctx: &egui::Context) {
    let ms = start.elapsed().as_secs_f32() * 1000.0;
    if app.frame_ms.len() >= 1200 {
        app.frame_ms.remove(0);
    }
    app.frame_ms.push(ms);
    if app.typing_frames_left > 0 {
        match app.typing_mode {
            1 => {
                // Simulate typing at a fixed spot: insert then remove a char on
                // alternating frames, so the line stays short (measuring relayout
                // cost, not an ever-growing line) while the revision bumps each
                // frame and the view stays on that line.
                if let Some(index) = app.active_file {
                    let pos = match app.typing_pos {
                        Some(pos) => pos,
                        None => {
                            let buffer = &app.files[index].buffer;
                            let pos = buffer.line_to_char(5000).min(buffer.len_chars());
                            app.typing_pos = Some(pos);
                            pos
                        }
                    };
                    let buffer = &mut app.files[index].buffer;
                    let caret = if app.typing_toggle {
                        if pos < buffer.len_chars() {
                            buffer.remove(pos, pos + 1);
                        }
                        pos
                    } else {
                        buffer.insert(pos, "x");
                        pos + 1
                    };
                    app.typing_toggle = !app.typing_toggle;
                    if let Some(key) = app.active_scroll_key.clone() {
                        if let Some(state) = app.editor_states.get_mut(&key) {
                            state.reset(caret);
                        }
                    }
                }
            }
            2 => {
                if let Some(key) = app.active_scroll_key.clone() {
                    if let Some(state) = app.editor_states.get_mut(&key) {
                        state.set_scroll_y(app.active_scroll_y + 40.0);
                    }
                }
            }
            _ => {}
        }
        app.typing_frames_left -= 1;
        ctx.request_repaint();
        if app.typing_frames_left == 0 {
            write_frame_stats(app);
        }
    }
}

/// Write the p50/p95/max frame times (ms) to `<config>/frame_ms.txt`.
pub(super) fn write_frame_stats(app: &RushApp) {
    let mut sorted = app.frame_ms.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pick = |q: f32| -> f32 {
        if sorted.is_empty() {
            return 0.0;
        }
        let idx = ((sorted.len() as f32 - 1.0) * q).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    };
    let out = format!(
        "frames={}\np50={:.2}\np95={:.2}\nmax={:.2}\n",
        sorted.len(),
        pick(0.50),
        pick(0.95),
        sorted.last().copied().unwrap_or(0.0),
    );
    tracing::info!(summary = %out.replace('\n', " "), "frame latency");
    let path = ide_core::config::Config::dir().join("frame_ms.txt");
    let _ = std::fs::write(path, out);
}

/// Ask the desktop window manager to round the window's corners (Windows 11).
/// A maximized window keeps square corners automatically, so this only shows
/// while the window is floating.
pub(super) fn round_window_corners(cc: &eframe::CreationContext<'_>) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
        if let Ok(handle) = cc.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                dwm_round_corners(win32.hwnd.get());
            }
        }
    }
    #[cfg(not(windows))]
    let _ = cc;
}

#[cfg(windows)]
pub(super) fn dwm_round_corners(hwnd: isize) {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const core::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    // DWMWA_WINDOW_CORNER_PREFERENCE / DWMWCP_ROUND (Windows 11 22000+).
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
    let preference: u32 = DWMWCP_ROUND;
    // Best-effort: older Windows just returns an error we ignore.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        );
    }
}
