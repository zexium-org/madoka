//! 一覧以外の画面。主操作は置かず、情報表示に絞る (段2で移行)。

use contixion::widgets::view::View;
use launcher_core::TaskState;
use rust_i18n::t;

use super::{Command, ShellApp};
use crate::strings;

impl ShellApp {
    pub(super) fn placeholder(&mut self, width: f32, title: String, body: String) -> View {
        let palette = self.theme.palette(self.scale);
        View::column()
            .width(width)
            .with(self.header(title, None))
            .with(View::column().pad(24.0, 16.0, 24.0, 0.0).with(View::text(
                body,
                14.0,
                400.0,
                palette.sub,
            )))
    }

    pub(super) fn tasks_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let tasks = self.services.board.snapshot();
        let mut page = View::column()
            .width(width)
            .with(self.header(t!("tab_tasks").into_owned(), None));
        if tasks.is_empty() {
            return page.with(View::column().pad(24.0, 16.0, 24.0, 0.0).with(View::text(
                t!("no_tasks").into_owned(),
                14.0,
                400.0,
                palette.sub,
            )));
        }
        for task in tasks {
            let state = match &task.state {
                TaskState::Queued => t!("queued").into_owned(),
                TaskState::Running { done, total, .. } => format!("{done}/{total}"),
                TaskState::Succeeded => t!("succeeded").into_owned(),
                TaskState::Failed { reason } => reason.clone(),
            };
            page = page.with(
                View::row()
                    .height(44.0)
                    .pad(24.0, 0.0, 24.0, 0.0)
                    .gap(16.0)
                    .align_center()
                    .border_bottom(1.0, palette.card_border)
                    .with(View::text(task.title, 14.0, 600.0, palette.text).grow(1.0))
                    .with(View::text(state, 13.0, 400.0, palette.sub)),
            );
        }
        page
    }

    pub(super) fn settings_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let rows = [
            (
                t!("data_directory").into_owned(),
                self.services.root().display().to_string(),
            ),
            (
                t!("language").into_owned(),
                self.services.locale().label().to_owned(),
            ),
            (
                t!("launcher_version").into_owned(),
                strings::APP_VERSION.to_owned(),
            ),
        ];
        let mut page = View::column()
            .width(width)
            .with(self.header(t!("tab_settings").into_owned(), None));
        for (label, value) in rows {
            page = page.with(
                View::row()
                    .height(44.0)
                    .pad(24.0, 0.0, 24.0, 0.0)
                    .gap(16.0)
                    .align_center()
                    .border_bottom(1.0, palette.card_border)
                    .with(View::text(label, 14.0, 600.0, palette.text).width(220.0))
                    .with(View::text(value, 14.0, 400.0, palette.sub)),
            );
        }
        page
    }

    pub(super) fn edit_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let back = self.button(t!("back").into_owned(), Command::Back, false);
        let instance = self.editing_id.and_then(|id| {
            self.instances
                .iter()
                .find(|instance| instance.config.id == id)
        });
        let (title, body) = instance.map_or_else(
            || (t!("edit").into_owned(), t!("no_instances").into_owned()),
            |instance| {
                let config = &instance.config;
                (
                    config.name.clone(),
                    format!(
                        "{} {}",
                        strings::kind_label(config.kind),
                        config.version_label()
                    ),
                )
            },
        );
        View::column()
            .width(width)
            .with(self.header(title, Some(back)))
            .with(View::column().pad(24.0, 16.0, 24.0, 0.0).with(View::text(
                body,
                14.0,
                400.0,
                palette.sub,
            )))
    }
}
