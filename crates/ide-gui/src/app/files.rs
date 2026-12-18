//! Open-file lifecycle: opening, restoring, saving, closing, dirty checks, crash backups and scroll persistence.

use super::*;

impl RushApp {
    /// Write one open file to disk. Returns whether it succeeded.
    pub(super) fn save_file_at(&mut self, index: usize) -> bool {
        let result = match self.files.get(index) {
            Some(file) => std::fs::write(&file.path, file.buffer.text().as_bytes()),
            None => return false,
        };
        match result {
            Ok(()) => {
                if let Some(file) = self.files.get_mut(index) {
                    file.dirty = false;
                    crate::backup::remove(&file.path);
                }
                self.lsp_change_active();
                true
            }
            Err(err) => {
                self.report_error(format!("save failed: {err}"));
                false
            }
        }
    }

    /// Mirror dirty buffers to the backup dir every couple of seconds so a
    /// crash/force-quit can be recovered on the next launch.
    pub(super) fn autosave_backups(&mut self) {
        let now = Instant::now();
        let mut due: Vec<(PathBuf, String)> = Vec::new();
        for file in &self.files {
            if !file.dirty {
                continue;
            }
            let stale = self
                .last_backup
                .get(&file.path)
                .map(|last| now.duration_since(*last).as_secs_f32() >= 2.0)
                .unwrap_or(true);
            if stale {
                due.push((file.path.clone(), file.buffer.text()));
            }
        }
        for (path, text) in due {
            if crate::backup::write(&path, &text).is_ok() {
                self.last_backup.insert(path, now);
            }
        }
    }

    pub(super) fn open_file(&mut self, path: PathBuf) {
        // Opening a file is a user action: the editor owns the centre. The
        // right panel is never force-opened; the tree is only revealed if the
        // user already has the tools panel open.
        self.show_home = false;
        if self.show_extras {
            self.reveal_path(&path);
        }
        if let Some(index) = self.files.iter().position(|file| file.path == path) {
            self.active_file = Some(index);
            self.persist_open_files();
            return;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                self.files.push(OpenFile {
                    path: path.clone(),
                    buffer: ide_editor::TextBuffer::from_str(&text),
                    dirty: false,
                });
                self.active_file = Some(self.files.len() - 1);
                self.lsp_open_active(self.files.len() - 1);
                self.persist_open_files();
            }
            Err(err) => self.report_error(format!("open failed: {err}")),
        }
    }

    /// Remember the currently-open files (and the active one) so the next launch
    /// can restore the workspace.
    pub(super) fn persist_open_files(&mut self) {
        if self.restoring_open_files {
            return;
        }
        let paths: Vec<PathBuf> = self.files.iter().map(|file| file.path.clone()).collect();
        let active = self
            .active_file
            .and_then(|index| self.files.get(index))
            .map(|file| file.path.clone());
        let ui = &mut self.core.config_mut().ui;
        if ui.open_files != paths || ui.active_file != active {
            ui.open_files = paths;
            ui.active_file = active;
            self.save_config();
        }
    }

    /// Record the active editor's scroll offset so it can be restored next time.
    pub(super) fn flush_scroll(&mut self) {
        let Some(key) = self.active_scroll_key.clone() else {
            return;
        };
        let y = self.active_scroll_y;
        let changed = {
            let map = &mut self.core.config_mut().ui.file_scroll;
            match map.get(&key) {
                Some(existing) if (existing - y).abs() < 0.5 => false,
                _ => {
                    map.insert(key, y);
                    true
                }
            }
        };
        if changed {
            self.save_config();
        }
    }

    /// Reopen the files that were open at the last quit (existing text files
    /// only, capped), restoring the active one. Called once at startup.
    pub(super) fn restore_open_files(&mut self) {
        let saved = self.core.config().ui.open_files.clone();
        let active = self.core.config().ui.active_file.clone();
        let to_open: Vec<PathBuf> = saved
            .into_iter()
            .take(20)
            .filter(|path| path.is_file() && is_text_file(path))
            .collect();
        if to_open.is_empty() {
            return;
        }
        self.restoring_open_files = true;
        for path in to_open {
            // Skip anything already open (e.g. the command-line file).
            if !self.files.iter().any(|file| file.path == path) {
                self.open_file(path);
            }
        }
        self.restoring_open_files = false;
        if let Some(active) = active {
            if let Some(index) = self.files.iter().position(|file| file.path == active) {
                self.active_file = Some(index);
            }
        }
        self.persist_open_files();
    }

    pub(super) fn save_file(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(file) = self.files.get_mut(index) else {
            return;
        };
        let path = file.path.clone();
        let result = std::fs::write(&path, file.buffer.text().as_bytes());
        if result.is_ok() {
            file.dirty = false;
        }
        match result {
            Ok(()) => {
                crate::backup::remove(&path);
                self.report_success(format!(
                    "Saved {}",
                    path.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string())
                ));
                self.lsp_change_active();
            }
            Err(err) => self.report_error(format!("save failed: {err}")),
        }
    }

    pub(super) fn close_file(&mut self, index: usize) {
        if index >= self.files.len() {
            return;
        }
        // Don't silently discard unsaved edits: ask first.
        if self.files[index].dirty {
            self.pending_close = Some(index);
            return;
        }
        self.do_close_file(index);
    }

    /// Close a file without prompting (already clean, or the edit was discarded).
    pub(super) fn do_close_file(&mut self, index: usize) {
        if index >= self.files.len() {
            return;
        }
        // Remember where the active editor was before the file set changes.
        self.flush_scroll();
        if let Some(file) = self.files.get(index) {
            if let Some(lsp) = &self.lsp {
                lsp.close(&file.path);
            }
            let key = path_key(&file.path);
            self.lsp_opened.remove(&key);
            self.lsp_synced.remove(&key);
            crate::backup::remove(&file.path);
        }
        self.files.remove(index);
        self.active_file = if self.files.is_empty() {
            None
        } else {
            Some(index.min(self.files.len() - 1))
        };
        self.persist_open_files();
    }

    /// Whether any open file has unsaved edits.
    pub(super) fn any_dirty(&self) -> bool {
        self.files.iter().any(|file| file.dirty)
    }

    /// Attach the active file's current contents to the next message (capped so
    /// one big file can't blow the context). With no open file, let the user
    /// pick a file instead of showing an error for an attach action.
    pub(super) fn attach_active_file(&mut self) {
        let Some(index) = self.active_file else {
            self.attach_file_dialog();
            return;
        };
        let Some(file) = self.files.get(index) else {
            return;
        };
        let label = file
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        self.push_text_attachment(label, file.buffer.text(), Some(file.path.clone()));
    }

    /// Pick a text file and attach its contents as context.
    fn attach_file_dialog(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Attach file as context")
            .pick_file()
        else {
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.report_error(format!("could not read file: {err}"));
                return;
            }
        };
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        self.push_text_attachment(
            label,
            String::from_utf8_lossy(&bytes).into_owned(),
            Some(path),
        );
    }

    /// Add a text attachment, skipping duplicates and capping its size.
    fn push_text_attachment(&mut self, label: String, mut text: String, path: Option<PathBuf>) {
        if self.attachments.iter().any(|item| item.label == label) {
            return;
        }
        if text.chars().count() > MAX_ATTACH_CHARS {
            text = text.chars().take(MAX_ATTACH_CHARS).collect();
            text.push_str("\n… (truncated)");
        }
        self.attachments.push(Attachment {
            label,
            text,
            image: None,
            path,
        });
    }

    /// Attach an image file (PNG/JPEG) to the next message.
    pub(super) fn attach_image_file(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg"])
            .pick_file()
        else {
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.report_error(format!("could not read image: {err}"));
                return;
            }
        };
        let Some((width, height, rgba)) = decode_image_rgba(&bytes) else {
            self.report_error("could not decode that image (PNG or JPEG)");
            return;
        };
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let media_type = if extension == "jpg" || extension == "jpeg" {
            "image/jpeg"
        } else {
            "image/png"
        };
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "image".to_string());
        self.attachments.push(Attachment {
            label: label.clone(),
            text: String::new(),
            image: Some(ImageAttachment {
                label,
                media_type: media_type.to_string(),
                data: base64::engine::general_purpose::STANDARD.encode(&bytes),
                width,
                height,
                rgba,
                texture: None,
            }),
            path: Some(path),
        });
    }

    /// If the composer has focus and the clipboard holds an image, attach it
    /// instead of letting the text widget paste nothing.
    pub(super) fn paste_image_if_available(&mut self, ctx: &egui::Context) {
        let Some(id) = self.composer_input_id else {
            return;
        };
        if !ctx.memory(|memory| memory.has_focus(id)) {
            return;
        }
        let pasting = ctx.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)))
        });
        if !pasting {
            return;
        }
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return;
        };
        let Ok(image) = clipboard.get_image() else {
            return;
        };
        let Some(data) = encode_png_base64(image.width, image.height, &image.bytes) else {
            return;
        };
        let label = format!(
            "Image {}",
            self.attachments
                .iter()
                .filter(|attachment| attachment.image.is_some())
                .count()
                + 1
        );
        self.attachments.push(Attachment {
            label: label.clone(),
            text: String::new(),
            image: Some(ImageAttachment {
                label,
                media_type: "image/png".to_string(),
                data,
                width: image.width,
                height: image.height,
                rgba: image.bytes.into_owned(),
                texture: None,
            }),
            path: None,
        });
        // Consume the paste so the text widget does not also receive it.
        ctx.input_mut(|input| {
            input
                .events
                .retain(|event| !matches!(event, egui::Event::Paste(_)));
        });
        self.report_success("Image pasted");
    }

    /// Open/close the full-screen image preview and reset its zoom/pan.
    pub(super) fn set_preview(&mut self, image: Option<ImageAttachment>) {
        self.preview = image;
        self.preview_zoom = 1.0;
        self.preview_pan = egui::Vec2::ZERO;
    }

    /// Full-screen, animated image preview for an attachment.
    pub(super) fn image_preview(&mut self, ctx: &egui::Context) {
        let Some(attachment) = self.preview.as_mut() else {
            // Reset the open animation so the next preview grows from small again.
            ctx.animate_bool_with_time(egui::Id::new("image-preview-open"), false, 0.18);
            return;
        };
        let label = attachment.label.clone();
        let texture = attachment.texture(ctx).cloned();
        let Some(texture) = texture else {
            return;
        };
        let t = ctx.animate_bool_with_time(egui::Id::new("image-preview-open"), true, 0.28);
        let eased = ease_out(t);
        if t < 1.0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        let screen = ctx.screen_rect();
        let max = screen.size() * 0.78;
        let aspect = texture.size()[0] as f32 / texture.size()[1].max(1) as f32;
        let base = if max.x / max.y > aspect {
            egui::vec2(max.y * aspect, max.y)
        } else {
            egui::vec2(max.x, max.x / aspect)
        };
        // Wheel zooms around the pointer; drag pans (see the image Area below).
        let wheel = ctx.input(|input| input.smooth_scroll_delta.y);
        if wheel.abs() > 0.0 {
            let old_zoom = self.preview_zoom;
            let new_zoom = (old_zoom * (1.0 + wheel * 0.0018)).clamp(0.5, 8.0);
            if (new_zoom - old_zoom).abs() > f32::EPSILON {
                if let Some(pointer) = ctx.pointer_latest_pos() {
                    let center = screen.center() + self.preview_pan;
                    let rel = pointer - center;
                    self.preview_pan += rel - rel * (new_zoom / old_zoom);
                }
                self.preview_zoom = new_zoom;
                ctx.request_repaint();
            }
        }
        // Start small and ease out to full size, then apply user zoom.
        let size = base * (0.42 + 0.58 * eased) * self.preview_zoom;
        // Keep at least the image edges reachable when it is larger than the screen.
        let max_pan = egui::vec2(
            ((size.x - screen.width()).max(0.0)) * 0.5,
            ((size.y - screen.height()).max(0.0)) * 0.5,
        );
        self.preview_pan.x = self.preview_pan.x.clamp(-max_pan.x, max_pan.x);
        self.preview_pan.y = self.preview_pan.y.clamp(-max_pan.y, max_pan.y);
        let image_center = screen.center() + self.preview_pan;
        let mut close = false;
        let mut copy = false;
        let mut image_rect = egui::Rect::NOTHING;
        let mut close_rect = egui::Rect::NOTHING;
        let mut copy_rect = egui::Rect::NOTHING;

        // Dim the whole window first; the image Area is created afterwards so it
        // sits on top of this scrim.
        egui::Area::new(egui::Id::new("image-preview-scrim"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let rect = egui::Rect::from_min_size(screen.min, screen.size());
                ui.allocate_rect(rect, egui::Sense::hover());
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    egui::Color32::from_black_alpha((180.0 * eased) as u8),
                );
            });

        egui::Area::new(egui::Id::new("image-preview"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                image_rect = egui::Rect::from_center_size(image_center, size);
                let image_response = ui.allocate_rect(image_rect, egui::Sense::click_and_drag());
                if image_response.dragged() {
                    self.preview_pan += image_response.drag_delta();
                    ctx.request_repaint();
                }
                if image_response.double_clicked() {
                    self.preview_zoom = 1.0;
                    self.preview_pan = egui::Vec2::ZERO;
                }
                if image_response.hovered() {
                    ui.ctx().set_cursor_icon(if image_response.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
                ui.painter().image(
                    texture.id(),
                    image_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::from_white_alpha((255.0 * eased) as u8),
                );
                ui.painter().rect_stroke(
                    image_rect,
                    egui::CornerRadius::same(10),
                    egui::Stroke::new(1.0_f32, theme::BORDER),
                    egui::StrokeKind::Inside,
                );
                // Controls stay pinned to the screen so zoom/pan cannot move them
                // out of reach.
                close_rect = egui::Rect::from_min_size(
                    egui::pos2(screen.right() - 42.0, screen.top() + 8.0),
                    egui::vec2(32.0, 32.0),
                );
                let response = ui.put(
                    close_rect,
                    egui::Button::new(egui::RichText::new("×").size(20.0).color(theme::TEXT))
                        .frame(false),
                );
                if response.clicked() {
                    close = true;
                }
                copy_rect = egui::Rect::from_center_size(
                    egui::pos2(screen.center().x, screen.bottom() - 38.0),
                    egui::vec2(104.0, 28.0),
                );
                let response = ui.put(
                    copy_rect,
                    egui::Button::new(
                        egui::RichText::new("Copy image")
                            .size(12.0)
                            .color(theme::TEXT),
                    )
                    .fill(theme::PANEL_ALT)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8)),
                );
                if response.clicked() {
                    copy = true;
                }
                ui.painter().text(
                    egui::pos2(screen.left() + 24.0, screen.top() + 64.0),
                    egui::Align2::LEFT_CENTER,
                    &label,
                    egui::FontId::proportional(12.0),
                    theme::MUTED,
                );
            });

        // Clicking anywhere outside the image (or its controls) closes it.
        // Ignore clicks while the open animation runs so the click that opened
        // the preview cannot immediately dismiss it.
        if t >= 1.0 && !close && !copy {
            let clicked =
                ctx.input(|input| (input.pointer.any_click(), input.pointer.interact_pos()));
            if clicked.0 {
                let on_image = clicked.1.is_some_and(|pos| image_rect.contains(pos));
                let on_controls = clicked
                    .1
                    .is_some_and(|pos| close_rect.contains(pos) || copy_rect.contains(pos));
                if !on_image && !on_controls {
                    close = true;
                }
            }
        }

        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if copy {
            let copied = self.preview.as_ref().map(|image| {
                arboard::Clipboard::new().and_then(|mut clipboard| {
                    clipboard.set_image(arboard::ImageData {
                        width: image.width,
                        height: image.height,
                        bytes: std::borrow::Cow::Owned(image.rgba.clone()),
                    })
                })
            });
            if let Some(result) = copied {
                match result {
                    Ok(()) => self.report_success("Image copied"),
                    Err(err) => self.report_error(format!("copy failed: {err}")),
                }
            }
        }
        if close {
            self.set_preview(None);
        }
    }
}
