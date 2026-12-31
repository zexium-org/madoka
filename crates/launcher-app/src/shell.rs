//! contixion 殻 (段1: 起動・画面遷移・一覧表示)。
//!
//! 導線の設計:
//! - 目的地は SideNav の4件のみ (インスタンス / 新規作成 / タスク / 設定)。
//!   編集は目的地ではなく、選択したインスタンスの子画面。入口は一覧行の
//!   「編集」だけに一本化し、戻る操作も1つだけ置く。
//! - インスタンス操作は一覧行に集約する (起動 / 編集)。選択状態・サイドバー・
//!   右クリックメニューという並行経路は持たない。行のボタンが直接対象を指す。
//! - 各画面の主操作はヘッダ右端の1つだけ。同じ操作のボタンを複数置かない。
//! - 情報は「名前 / 種別・版 / グループ」の1行に整理し、詳細は編集画面へ寄せる。

use std::sync::mpsc::{Receiver, channel};

use contixion::editing::Editing;
use contixion::host::{MenuLayers, Ui};
use contixion::platform::{Window, WindowConfig};
use contixion::shell::{Chrome, Parts, Shell, run};
use contixion::text::FontSystem;
use contixion::tokens::{Scale, Theme};
use contixion::widget::{PointerEvent, Pool, WidgetId, Widgets};
use contixion::widgets::view::View;
use contixion::widgets::{
    ButtonSize, ButtonState, ButtonTreatment, ButtonVariant, SidenavItem, SidenavState,
};
use launcher_core::{Instance, InstanceId};
use rust_i18n::t;

use crate::deeplink::{self, DeepLinkAction};
use crate::ops::{Loaded, Services};
use crate::strings;

mod screens;

const NAV_W: f32 = 208.0;
const HEADER_H: f32 = 56.0;
const ROW_H: f32 = 56.0;

/// 画面。`Edit` はインスタンス一覧の子画面で、SideNav には出さない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    NewInstance,
    Tasks,
    Settings,
    Edit,
}

impl Screen {
    /// SideNav の位置。子画面は親の位置を指す。
    const fn nav_index(self) -> usize {
        match self {
            Self::Main | Self::Edit => 0,
            Self::NewInstance => 1,
            Self::Tasks => 2,
            Self::Settings => 3,
        }
    }

    const fn from_nav(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Main),
            1 => Some(Self::NewInstance),
            2 => Some(Self::Tasks),
            3 => Some(Self::Settings),
            _ => None,
        }
    }
}

/// ボタン1個分の操作。描画のたびに割り当て直す。
#[derive(Debug, Clone, Copy)]
pub(super) enum Command {
    NewInstance,
    Launch(InstanceId),
    Edit(InstanceId),
    Back,
}

pub struct ShellApp {
    scale: Scale,
    theme: Theme,
    chrome: Chrome,
    ui: Ui<Slot>,
    editing: Editing,
    services: Services,
    screen: Screen,
    nav: SidenavState,
    buttons: Pool<ButtonState>,
    commands: Vec<Command>,
    instances: Vec<Instance>,
    failures: Vec<String>,
    notice: Option<String>,
    editing_id: Option<InstanceId>,
    loaded: Option<Receiver<Result<Loaded, String>>>,
}

contixion::editor_fields!(ShellApp, editing, chrome, scale);

contixion::widget_slots!(ShellApp, ui, pub enum Slot {
    Nav => nav,
    Buttons => buttons,
});

impl ShellApp {
    #[must_use]
    pub fn new(fonts: FontSystem, services: Services) -> Self {
        strings::set_locale(services.locale());
        let theme = match services.theme_name() {
            Some("dark") => Theme::Dark,
            _ => Theme::Light,
        };
        let mut app = Self {
            scale: Scale::Desktop,
            theme,
            chrome: Chrome::new(fonts),
            ui: Ui::new(MenuLayers::declared()),
            editing: Editing::new(),
            services,
            screen: Screen::Main,
            nav: SidenavState::new()
                .with_items([
                    SidenavItem::new(t!("tab_instances").into_owned(), "instances"),
                    SidenavItem::new(t!("tab_new").into_owned(), "new"),
                    SidenavItem::new(t!("tab_tasks").into_owned(), "tasks"),
                    SidenavItem::new(t!("tab_settings").into_owned(), "settings"),
                ])
                .with_selected_index(0),
            buttons: Pool::new(),
            commands: Vec::new(),
            instances: Vec::new(),
            failures: Vec::new(),
            notice: None,
            editing_id: None,
            loaded: None,
        };
        app.reload();
        app
    }

    /// 一覧を読み直す。結果は `tick` で受け取る。
    fn reload(&mut self) {
        let (tx, rx) = channel();
        self.loaded = Some(rx);
        let services = self.services.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let result = match runtime {
                Ok(runtime) => runtime
                    .block_on(services.list())
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = tx.send(result);
        });
    }

    fn launch(&mut self, id: InstanceId) {
        let services = self.services.clone();
        let handle = services.board.add(t!("launch").into_owned());
        std::thread::spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                runtime.block_on(services.launch(handle, id));
            }
        });
        self.screen = Screen::Tasks;
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::NewInstance => self.screen = Screen::NewInstance,
            Command::Launch(id) => self.launch(id),
            Command::Edit(id) => {
                self.editing_id = Some(id);
                self.screen = Screen::Edit;
            }
            Command::Back => self.screen = Screen::Main,
        }
        self.nav.selected_index = Some(self.screen.nav_index());
    }

    pub(super) fn button(&mut self, label: String, command: Command, primary: bool) -> View {
        let (theme, scale) = (self.theme, self.scale);
        let (index, button) = self
            .buttons
            .next_with(|| ButtonState::new("").with_size(ButtonSize::M));
        button.label = label;
        button.options.variant = if primary {
            ButtonVariant::Accent
        } else {
            ButtonVariant::Secondary
        };
        button.options.style = if primary {
            ButtonTreatment::Fill
        } else {
            ButtonTreatment::Outline
        };
        self.commands.push(command);
        button
            .view(theme, scale)
            .height(36.0)
            .target(WidgetId::new(Slot::Buttons, Some(index)).tag())
    }

    pub(super) fn header(&mut self, title: String, action: Option<View>) -> View {
        let palette = self.theme.palette(self.scale);
        let mut row = View::row()
            .height(HEADER_H)
            .pad(24.0, 0.0, 24.0, 0.0)
            .gap(16.0)
            .align_center()
            .with(
                View::text(title, 20.0, 700.0, palette.text)
                    .height(28.0)
                    .grow(1.0),
            );
        if let Some(action) = action {
            row = row.with(action);
        }
        row
    }

    fn main_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let add = self.button(t!("add_instance").into_owned(), Command::NewInstance, true);
        let title = format!("{} ({})", t!("tab_instances"), self.instances.len());
        let mut page = View::column()
            .width(width)
            .with(self.header(title, Some(add)));
        if let Some(notice) = &self.notice {
            page = page.with(View::row().pad(24.0, 8.0, 24.0, 8.0).with(View::text(
                notice.clone(),
                13.0,
                400.0,
                palette.sub,
            )));
        }
        for failure in &self.failures {
            page = page.with(View::row().pad(24.0, 4.0, 24.0, 4.0).with(View::text(
                failure.clone(),
                13.0,
                400.0,
                palette.sub,
            )));
        }
        if self.instances.is_empty() {
            page = page.with(
                View::column()
                    .pad(24.0, 32.0, 24.0, 0.0)
                    .gap(12.0)
                    .with(View::text(
                        t!("no_instances").into_owned(),
                        15.0,
                        400.0,
                        palette.sub,
                    )),
            );
            return page;
        }
        let rows: Vec<(InstanceId, String, String)> = self
            .instances
            .iter()
            .map(|instance| {
                let config = &instance.config;
                let mut meta = format!(
                    "{} {}",
                    strings::kind_label(config.kind),
                    config.version_label()
                );
                if let Some(group) = &config.group {
                    meta.push_str(" / ");
                    meta.push_str(group);
                }
                (config.id, config.name.clone(), meta)
            })
            .collect();
        for (id, name, meta) in rows {
            let launch = self.button(t!("launch").into_owned(), Command::Launch(id), true);
            let edit = self.button(t!("edit").into_owned(), Command::Edit(id), false);
            page = page.with(
                View::row()
                    .height(ROW_H)
                    .pad(24.0, 0.0, 24.0, 0.0)
                    .gap(12.0)
                    .align_center()
                    .border_bottom(1.0, palette.card_border)
                    .with(
                        View::column()
                            .grow(1.0)
                            .gap(2.0)
                            .with(View::text(name, 15.0, 600.0, palette.text))
                            .with(View::text(meta, 13.0, 400.0, palette.sub)),
                    )
                    .with(edit)
                    .with(launch),
            );
        }
        page
    }
}

impl Shell for ShellApp {
    const LABEL: &'static str = "Madoka Launcher";

    fn parts(&mut self, [lw, lh]: [f32; 2]) -> Parts {
        self.buttons.begin();
        self.commands.clear();
        let palette = self.theme.palette(self.scale);
        let content_w = (lw - NAV_W).max(0.0);
        let page = match self.screen {
            Screen::Main => self.main_view(content_w),
            Screen::NewInstance => self.placeholder(
                content_w,
                t!("tab_new").into_owned(),
                t!("coming_soon").into_owned(),
            ),
            Screen::Tasks => self.tasks_view(content_w),
            Screen::Settings => self.settings_view(content_w),
            Screen::Edit => self.edit_view(content_w),
        };
        let nav = self
            .target_widget(Slot::Nav, self.nav.view(self.theme, self.scale))
            .width(NAV_W)
            .height(lh)
            .pad(12.0, 16.0, 12.0, 16.0)
            .fill(palette.bar_bg)
            .border(1.0, palette.card_border);
        Parts {
            theme: self.theme,
            bg: palette.bg,
            header: View::empty(),
            header_h: 0.0,
            content: View::row().size(lw, lh).with(nav).with(page),
            footer: View::empty(),
            footer_h: 0.0,
            drag_label: None,
        }
    }

    fn tick(&mut self, _lap: contixion::app::Lap) {
        if let Some(rx) = &self.loaded
            && let Ok(result) = rx.try_recv()
        {
            self.loaded = None;
            match result {
                Ok(loaded) => {
                    self.instances = loaded.instances;
                    self.failures = loaded.failures;
                    self.notice = None;
                }
                Err(error) => self.notice = Some(error),
            }
        }
        if let Some(url) = deeplink::poll_incoming()
            && let Some((_, action)) = deeplink::parse_targeted(&url)
        {
            match action {
                DeepLinkAction::ShowUpdates => self.screen = Screen::Tasks,
                DeepLinkAction::ViewPackage(_)
                | DeepLinkAction::InstallPackage(_)
                | DeepLinkAction::Focus => {}
            }
            self.nav.selected_index = Some(self.screen.nav_index());
        }
    }

    fn animating(&self) -> bool {
        self.loaded.is_some() || self.services.board.has_active()
    }

    fn apply(&mut self, _window: &Window, event: PointerEvent<Slot>) {
        match event {
            PointerEvent::Item {
                slot: Slot::Nav,
                item: Some(index),
            } => {
                if let Some(screen) = Screen::from_nav(index) {
                    self.screen = screen;
                    self.nav.selected_index = Some(index);
                    if screen == Screen::Main {
                        self.reload();
                    }
                }
            }
            PointerEvent::Clicked(Slot::Buttons) => {
                if let Some(index) = self.buttons.take_clicked()
                    && let Some(command) = self.commands.get(index).copied()
                {
                    self.command(command);
                }
            }
            _ => {}
        }
    }
}

/// contixion 殻で起動し、終了まで実行する。
///
/// # Errors
/// フォント初期化またはウィンドウ実行に失敗した場合。
pub fn run_shell(services: Services) -> Result<(), Box<dyn std::error::Error>> {
    let fonts = FontSystem::system()?;
    run(
        WindowConfig {
            title: strings::APP_TITLE.to_owned(),
            size: [1100, 720],
            position: None,
        },
        move |_| ShellApp::new(fonts, services),
    )?;
    Ok(())
}
