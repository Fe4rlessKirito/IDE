//! The bottom-left error/success pill and its lifetime.

use super::*;

impl RushApp {
    /// Record an error to surface in the bottom-left pill (and the log).
    pub(super) fn report_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        tracing::warn!(target: "rush", "{message}");
        self.toast = Some(Toast {
            message,
            born: std::time::Instant::now(),
            sticky: false,
            kind: ToastKind::Error,
        });
    }

    /// A transient success message in the same bottom-left pill as errors.
    pub(super) fn report_success(&mut self, message: impl Into<String>) {
        self.toast = Some(Toast {
            message: message.into(),
            born: std::time::Instant::now(),
            sticky: false,
            kind: ToastKind::Success,
        });
    }

    /// A dismissible error pill pinned to the bottom-left corner. It fades and
    /// then dismisses itself after [`TOAST_LIFETIME`].
    pub(super) fn toast_pill(&mut self, ctx: &egui::Context) {
        let (message, age, sticky, kind) = match self.toast.as_ref() {
            Some(toast) => (
                toast.message.clone(),
                toast.born.elapsed().as_secs_f32(),
                toast.sticky,
                toast.kind,
            ),
            None => return,
        };
        let lifetime = if kind == ToastKind::Success {
            4.0
        } else {
            TOAST_LIFETIME
        };
        if !sticky && age >= lifetime {
            self.toast = None;
            return;
        }
        let (accent, icon) = match kind {
            ToastKind::Error => (theme::DANGER, icons::Icon::Alert),
            ToastKind::Success => (theme::SYN_STRING, icons::Icon::Check),
        };

        // Fade out over the last half second.
        let alpha = if sticky {
            1.0
        } else {
            ((lifetime - age) / 0.5).clamp(0.0, 1.0)
        };
        // Keep the clock ticking so the fade and self-dismiss actually run.
        ctx.request_repaint_after(std::time::Duration::from_millis(50));

        let mut dismiss = false;
        egui::Area::new(egui::Id::new("toast-pill"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(16.0, -16.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL_ALT.gamma_multiply(alpha))
                    .stroke(egui::Stroke::new(1.0_f32, accent.gamma_multiply(alpha)))
                    .corner_radius(egui::CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: egui::Color32::from_black_alpha((150.0 * alpha) as u8),
                    })
                    .inner_margin(egui::Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.set_max_width(430.0);
                        ui.horizontal(|ui| {
                            icons::icon(ui, icon, icons::GLYPH, accent.gamma_multiply(alpha));
                            ui.label(
                                egui::RichText::new(&message)
                                    .size(12.5)
                                    .color(theme::TEXT.gamma_multiply(alpha)),
                            );
                            if icons::icon_button(
                                ui,
                                icons::Icon::Close,
                                22.0,
                                theme::MUTED.gamma_multiply(alpha),
                            )
                            .on_hover_text("Dismiss")
                            .clicked()
                            {
                                dismiss = true;
                            }
                        });
                    });
            });
        if dismiss {
            self.toast = None;
        }
    }
}
