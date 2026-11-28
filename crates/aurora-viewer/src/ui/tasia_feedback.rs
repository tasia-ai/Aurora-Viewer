//! User-authored Tasia Feedback submission form.

use crate::{
    tasia_feedback,
    theme::Palette,
    ui::widgets::{self, ActionKind, action_button, action_button_if},
};
use egui::{RichText, Vec2};

pub struct Form {
    pub open: bool,
    title: String,
    description: String,
    category_id: String,
    pending: bool,
    result_rx: Option<crossbeam_channel::Receiver<Result<(), tasia_feedback::Error>>>,
    message: Option<(String, bool)>,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            open: false,
            title: String::new(),
            description: String::new(),
            category_id: "1".into(),
            pending: false,
            result_rx: None,
            message: None,
        }
    }
}

impl Form {
    pub fn open(&mut self) {
        self.open = true;
        if !self.pending {
            self.message = None;
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        runtime: &tokio::runtime::Handle,
        config: Option<(String, String)>,
        demo: bool,
    ) {
        self.poll();
        if !self.open {
            return;
        }

        let mut send = false;
        let mut close = false;
        let mut open_portal = false;
        let can_send = config.is_some()
            && !demo
            && !self.pending
            && !self.title.trim().is_empty()
            && !self.description.trim().is_empty()
            && self.category_id.parse::<u32>().is_ok_and(|id| id > 0);
        let response = widgets::Modal::new(egui::Id::unique("tasia_feedback_form")).show(ctx, |ui| {
            ui.set_width(420.0);
            widgets::section_header(ui, p, "message-report-filled", aurora_i18n::tr!("feedback-form-title"));
            ui.add_space(5.0);
            ui.label(RichText::new(aurora_i18n::tr!("feedback-form-privacy")).size(12.0).color(p.muted));

            ui.add_space(9.0);
            ui.label(RichText::new(aurora_i18n::tr!("feedback-form-subject")).color(p.ink));
            ui.add(
                egui::TextEdit::singleline(&mut self.title)
                    .char_limit(160)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(7.0);
            ui.label(RichText::new(aurora_i18n::tr!("feedback-form-description")).color(p.ink));
            ui.add(
                egui::TextEdit::multiline(&mut self.description)
                    .char_limit(10_000)
                    .desired_rows(6)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(7.0);
            ui.label(RichText::new(aurora_i18n::tr!("feedback-form-category-id")).color(p.ink));
            ui.add(
                egui::TextEdit::singleline(&mut self.category_id)
                    .char_limit(10)
                    .desired_width(110.0),
            );

            if demo {
                ui.add_space(7.0);
                ui.label(RichText::new(aurora_i18n::tr!("feedback-form-demo-disabled")).color(p.muted));
            } else if config.is_none() {
                ui.add_space(7.0);
                ui.label(RichText::new(aurora_i18n::tr!("feedback-form-unavailable")).color(p.muted));
            }
            if let Some((message, failed)) = &self.message {
                ui.add_space(7.0);
                ui.label(RichText::new(message).color(if *failed { p.danger } else { p.success }));
            }

            ui.add_space(11.0);
            ui.horizontal(|ui| {
                if action_button_if(
                    ui,
                    p,
                    "send-filled",
                    if self.pending {
                        aurora_i18n::tr!("feedback-form-sending")
                    } else {
                        aurora_i18n::tr!("feedback-form-send")
                    },
                    ActionKind::Primary,
                    Vec2::new(0.0, 30.0),
                    can_send,
                )
                .clicked()
                {
                    send = true;
                }
                if action_button_if(
                    ui,
                    p,
                    "x",
                    aurora_i18n::tr!("common-cancel"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 30.0),
                    !self.pending,
                )
                .clicked()
                {
                    close = true;
                }
                if action_button(
                    ui,
                    p,
                    "external-link",
                    aurora_i18n::tr!("feedback-form-open-portal"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 30.0),
                )
                .clicked()
                {
                    open_portal = true;
                }
            });
        });
        if response.should_close() {
            close = true;
        }
        if close {
            self.open = false;
        }
        if open_portal {
            ctx.open_url(egui::OpenUrl::new_tab(crate::links::NEW_ISSUE));
        }
        if send {
            let Some((base_url, token)) = config else { return };
            let Ok(category_id) = self.category_id.parse::<u32>() else { return };
            let submission = tasia_feedback::Submission {
                title: self.title.trim().to_owned(),
                description: self.description.trim().to_owned(),
                category_id,
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            self.result_rx = Some(rx);
            self.pending = true;
            self.message = Some((aurora_i18n::tr!("feedback-form-sending").to_owned(), false));
            let repaint = ctx.clone();
            runtime.spawn(async move {
                let result = tasia_feedback::submit(&base_url, &token, submission).await;
                let _ = tx.send(result);
                repaint.request_repaint();
            });
        }
    }

    fn poll(&mut self) {
        let Some(rx) = &self.result_rx else { return };
        let Ok(result) = rx.try_recv() else { return };
        self.result_rx = None;
        self.pending = false;
        match result {
            Ok(()) => {
                self.title.clear();
                self.description.clear();
                self.category_id = "1".into();
                self.message = Some((aurora_i18n::tr!("feedback-form-sent").to_owned(), false));
            }
            Err(error) => {
                log::warn!("Tasia Feedback submission failed: {error}");
                self.message = Some((
                    aurora_i18n::tr!("feedback-form-failed", error = error.to_string()).to_string(),
                    true,
                ));
            }
        }
    }
}
