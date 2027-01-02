//! contixion 殻 (段1: 起動・画面遷移・一覧表示 / 段2スライスA: Settings・Tasks・Main /
//! 段2スライスB: NewInstance / 段2スライスC: Edit)。
//!
//! 導線の設計:
//! - 目的地は SideNav の4件のみ (インスタンス / 新規作成 / タスク / 設定)。
//!   編集は目的地ではなく、選択したインスタンスの子画面。入口は一覧行の
//!   「編集」だけに一本化し、戻る操作も1つだけ置く。
//! - 一覧行の主操作は起動だけ。編集 / フォルダ / 複製 / 削除は行の
//!   「…」で開くメニューへ集約する。選択状態・サイドバー・右クリック
//!   メニューという並行経路は持たない。削除確認も同じ行の中で完結する。
//!   更新ボタンは置かず、一覧へ戻るたびに読み直す。
//! - 各画面の主操作は1つだけ (Main: 新規作成、行: 起動)。同じ操作のボタンを
//!   複数置かない。設定は保存ボタンを持たず、変更を即時に反映する。
//! - 情報は「名前 / 種別・版 / グループ / プラグイン数」の1行に整理し、
//!   詳細は編集画面へ寄せる。意図が分かる操作はアイコンだけにし、
//!   ラベルはホバー時のツールチップで出す。選択肢・名前・版など
//!   文字自体が情報のものだけ文字を残す。
//! - SideNav は固定表示 (header オーバーレイ)、本文だけが縦スクロールする。

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::IpAddr;
use std::sync::mpsc::{Receiver, Sender, channel};

use contixion::app::Gfx;
use contixion::editing::Editing;
use contixion::host::{MenuLayers, Ui};
use contixion::icons::IconName;
use contixion::platform::{Waker, Window, WindowConfig};
use contixion::shell::{Chrome, Parts, Shell, run};
use contixion::text::FontSystem;
use contixion::tokens::{Scale, Theme};
use contixion::widget::{PointerEvent, Pool, ScrollHost, WidgetId, Widgets};
use contixion::widgets::view::View;
use contixion::widgets::{
    ActionButtonSize, ActionButtonState, ButtonSize, ButtonState, ButtonTreatment, ButtonVariant,
    DropzoneState, ScrollAxes, ScrollViewState, SidenavItem, SidenavState,
};
use launcher_core::{Instance, InstanceId, Kind, Package, SortOrder};
use rust_i18n::t;

use crate::deeplink;
use crate::i18n::Locale;
use crate::ops::{AppUpdates, Browsed, Loaded, RestoreReport, Services, installed_fonts};
use crate::strings;

mod edit;
mod markdown;
mod new_instance;
mod screens;

use edit::EditState;
use new_instance::NewInstanceState;
use screens::{SettingsState, UpdateState};

const NAV_W: f32 = 64.0;
const HEADER_H: f32 = 56.0;
const ROW_H: f32 = 64.0;

/// 文字幅の概算。全角はフォントサイズ、半角はその約6割。
/// チップの折り返し判定とツールチップ幅に使う。実測より少し広く取る。
pub(super) fn text_width_estimate(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|c| {
            if (c as u32) < 0x1100 {
                font_size * 0.62
            } else {
                font_size * 1.05
            }
        })
        .sum()
}

/// 種別ごとのアイコン。一覧のアバターと新規作成のカードで共用する。
pub(super) const fn kind_icon(kind: Kind) -> IconName {
    match kind {
        Kind::Ymm4 => IconName::Filmstrip,
        Kind::Aviutl | Kind::Aviutl2 => IconName::Video,
        Kind::Neoutl => IconName::RocketQuickActions,
        Kind::Freya => IconName::MovieCamera,
        Kind::Macutl => IconName::App,
        Kind::Zerium => IconName::Layers,
        Kind::Svvm => IconName::Plugin,
        Kind::Beutl => IconName::Filmstrip,
    }
}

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
#[derive(Debug, Clone)]
pub(super) enum Command {
    NewInstance,
    Launch(InstanceId),
    ToggleRowMenu(InstanceId),
    Edit(InstanceId),
    OpenFolder(InstanceId),
    Duplicate(InstanceId),
    Delete(InstanceId),
    ConfirmDelete(InstanceId),
    CancelDelete,
    Back,
    ResetThemeColor,
    OpenDataDirectory,
    CheckUpdate,
    ApplyUpdate,
    SelectKind(usize),
    SelectEdition(bool),
    SelectVersion(usize),
    SelectAddon(usize),
    ReloadVersions,
    PickSource,
    ClearSource,
    SubmitNewInstance,
    CancelNewInstance,
    EditTab(usize),
    EditReloadCatalog,
    EditInstall(String),
    EditOpen(String),
    EditConfirmPending,
    EditCancelPending,
    EditRemove(String),
    EditRemoveDeprecated(String),
    EditCloseDeprecated,
    EditSuppressDeprecated,
    EditRequestUpdateAll,
    EditConfirmUpdateAll,
    EditCancelUpdateAll,
    EditTogglePause(String, bool),
    EditScan,
    EditCategory(Option<String>),
    EditToggleCategories,
    EditTag(String),
    EditTagsClear,
    EditToggleTags,
    EditSort(SortOrder),
    EditStatus(usize),
    EditAuthor(String),
    EditDetails(Option<String>),
    EditPrevShot,
    EditNextShot,
    EditTogglePreview,
    EditLicense(Option<String>),
    EditOpenLink(String),
    EditCommonsSelectAll,
    EditCommonsDeselectAll,
    EditCopySelectedCommons,
    EditCopyCommons(String),
    EditOpenCommons(String),
    EditOpenCommonsGuide,
    EditLoadSampleJson,
    EditRegisterJson,
    EditExportConfig,
    EditImportConfig,
    EditSaveSettings,
    EditShowMore,
}

/// 非同期操作の結果。`tick` で受け取る。
enum Event {
    Loaded(Result<Loaded, String>),
    /// 保存・フォルダを開く等、失敗だけを知らせる操作。
    Saved(Result<(), String>),
    Fonts(Result<Vec<String>, String>),
    UpdateChecked {
        manual: bool,
        result: Result<Option<String>, String>,
    },
    SelfUpdated(Result<(), String>),
    PortableSwitched {
        enabled: bool,
        result: Result<(), String>,
    },
    /// 削除・複製の完了。一覧を読み直す。
    Finished,
    VersionsLoaded {
        kind: launcher_core::Kind,
        result: Result<launcher_providers::Versions, String>,
    },
    /// `None` はフォルダ選択の取消。
    SourcePicked(Option<std::path::PathBuf>),
    Created {
        id: Option<InstanceId>,
        recommended: bool,
    },
    ConfigRestored(RestoreReport),
    CatalogLoaded {
        id: InstanceId,
        result: Result<Vec<Package>, String>,
    },
    Planned {
        id: InstanceId,
        result: Box<Result<(Package, launcher_core::InstallPlan), String>>,
    },
    AppUpdatesLoaded {
        id: InstanceId,
        result: Result<AppUpdates, String>,
    },
    UpdatedAll {
        id: InstanceId,
        browse: Vec<Package>,
    },
    Browsed {
        id: InstanceId,
        package: Box<Package>,
        result: Result<Option<Browsed>, String>,
    },
    /// 名前・グループ保存と pause 切替の完了。一覧を読み直す。
    Updated(Result<(), String>),
    ManualScanned(Result<Vec<String>, String>),
    ConfigExported(Result<Option<String>, String>),
    ConfigImported {
        id: InstanceId,
        content: Option<String>,
    },
    ImageLoaded {
        id: InstanceId,
        url: String,
        result: Result<edit::DecodedImage, String>,
    },
}

pub struct ShellApp<'d> {
    scale: Scale,
    theme: Theme,
    chrome: Chrome,
    ui: Ui<Slot>,
    editing: Editing,
    services: Services,
    screen: Screen,
    nav: SidenavState,
    scroll: ScrollViewState,
    buttons: Pool<ButtonState>,
    commands: Vec<Command>,
    action_buttons: Pool<ActionButtonState>,
    action_commands: Vec<Command>,
    instances: Vec<Instance>,
    /// 一覧差し替えの版数。編集画面の Instance キャッシュ無効化に使う。
    instances_rev: u64,
    /// 編集画面用 Instance の共有コピー。毎フレーム deep clone しない。
    edit_instance: Option<(u64, InstanceId, std::rc::Rc<Instance>)>,
    failures: Vec<String>,
    notice: Option<String>,
    edit: EditState,
    /// 離れた編集画面の状態。開き直すとタブ・検索・詳細を復元する。
    saved_edits: HashMap<InstanceId, EditState>,
    /// 「…」メニューを開いている行。
    row_menu: Option<InstanceId>,
    pending_delete: Option<InstanceId>,
    hide_deprecated_notice: bool,
    browse_queue: VecDeque<(InstanceId, Package, url::Url)>,
    browsing: bool,
    /// 起動時 URL。一覧の読込後に実行する。
    pending_deeplink: Option<String>,
    shot_texture: Option<contixion::gpu::Texture<'d, contixion::gpu::AnyTextureKind>>,
    shot_url: Option<String>,
    settings: SettingsState,
    new_instance: NewInstanceState,
    /// OS ファイルの落下を受けるだけの欄。表示はしないが、slot が無いと
    /// 殻が受理先を見つけられず `accept_files` に空が渡る。
    dropzone: DropzoneState,
    waker: Waker,
    events: Receiver<Event>,
    sender: Sender<Event>,
    pending: usize,
}

contixion::editor_fields!(ShellApp<'_>, editing, chrome, scale);

contixion::widget_slots!(ShellApp<'_>, ui, pub enum Slot {
    Nav => nav,
    Buttons => buttons,
    ActionButtons => action_buttons,
    Token => settings.token [Text, Ime],
    Dns => settings.dns [Text, Ime],
    ThemeColor => settings.theme_color [Text, Ime],
    DarkMode => settings.dark,
    Portable => settings.portable_switch,
    FontPicker => settings.font_picker,
    LocalePicker => settings.locale_picker,
    ThemeSwatches => settings.theme_swatches,
    NewName => new_instance.name [Text, Ime],
    NewGroup => new_instance.group [Text, Ime],
    NewAppImage => new_instance.app_image,
    NewRecommended => new_instance.recommended,
    EditTabs => edit.tabs,
    EditSearch => edit.search [Text, Ime],
    EditHideDeprecated => edit.hide_deprecated_check,
    EditCommons => edit.commons_checks,
    EditJson => edit.json [Text, Ime],
    EditName => edit.name [Text, Ime],
    EditGroup => edit.group [Text, Ime],
    Dropzone => dropzone,
    Scroll => scroll,
}
menus {
    FontPicker => settings.font_menu,
    LocalePicker => settings.locale_menu,
}
scrolls [
    ScrollHost::page(Slot::Scroll),
]);

impl ShellApp<'_> {
    #[must_use]
    pub fn new(fonts: FontSystem, services: Services, waker: Waker) -> Self {
        strings::set_locale(services.locale());
        // 保存形式は "Light"/"Dark" だが、小文字で書かれた旧設定も
        // 読めるよう大小を無視する。未指定は Dark。
        let theme = if services
            .theme_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("light"))
        {
            Theme::Light
        } else {
            Theme::Dark
        };
        contixion::tokens::set_accent_seed(screens::accent_seed(services.theme_color()));
        // deeplink は受信した瞬間だけ起こす。周期 wake は idle 時も画面全体の
        // 再構築を起こすため置かない (`tick` の poll は wake 後に進む)。
        deeplink::set_wake_callback(waker.clone().into_fn());
        let hide_deprecated_notice = services.hides_deprecated_notice();
        let settings = SettingsState::new(&services, theme == Theme::Dark);
        let new_instance = NewInstanceState::new(services.host);
        let (sender, events) = channel();
        let mut app = Self {
            scale: Scale::Desktop,
            theme,
            chrome: Chrome::new(fonts),
            ui: Ui::new(MenuLayers::declared()),
            editing: Editing::new(),
            services,
            screen: Screen::Main,
            nav: SidenavState::new()
                .with_selected_index(0)
                .with_icon_only(true),
            scroll: ScrollViewState::new(ScrollAxes::Vertical),
            buttons: Pool::new(),
            commands: Vec::new(),
            action_buttons: Pool::new(),
            action_commands: Vec::new(),
            instances: Vec::new(),
            instances_rev: 0,
            edit_instance: None,
            failures: Vec::new(),
            notice: None,
            edit: EditState::default(),
            saved_edits: HashMap::new(),
            row_menu: None,
            pending_delete: None,
            hide_deprecated_notice,
            browse_queue: VecDeque::new(),
            browsing: false,
            pending_deeplink: deeplink::url_from_args(),
            shot_texture: None,
            shot_url: None,
            settings,
            new_instance,
            dropzone: DropzoneState::default(),
            waker,
            events,
            sender,
            pending: 0,
        };
        app.rebuild_nav();
        app.reload();
        app.spawn(|_| async move {
            Event::Fonts(installed_fonts().await.map_err(|error| error.to_string()))
        });
        app.check_update(false);
        app
    }

    /// `work` を専用スレッドの tokio ランタイムで実行し、結果を `tick` へ渡す。
    fn spawn<F, Fut>(&mut self, work: F)
    where
        F: FnOnce(Services) -> Fut + Send + 'static,
        Fut: Future<Output = Event>,
    {
        self.pending += 1;
        let sender = self.sender.clone();
        let waker = self.waker.clone();
        let services = self.services.clone();
        std::thread::spawn(move || {
            let event = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime.block_on(work(services)),
                Err(error) => Event::Saved(Err(error.to_string())),
            };
            let _ = sender.send(event);
            waker.wake();
        });
    }

    /// 一覧を読み直す。結果は `tick` で受け取る。
    fn reload(&mut self) {
        self.spawn(|services| async move {
            Event::Loaded(services.list().await.map_err(|error| error.to_string()))
        });
    }

    fn save<F, Fut>(&mut self, work: F)
    where
        F: FnOnce(Services) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), crate::ops::OpError>>,
    {
        self.spawn(|services| async move {
            Event::Saved(work(services).await.map_err(|error| error.to_string()))
        });
    }

    fn check_update(&mut self, manual: bool) {
        self.settings.update = UpdateState::Checking;
        self.spawn(move |services| async move {
            Event::UpdateChecked {
                manual,
                result: services
                    .check_update()
                    .await
                    .map_err(|error| error.to_string()),
            }
        });
    }

    fn instance(&self, id: InstanceId) -> Option<&Instance> {
        self.instances
            .iter()
            .find(|instance| instance.config.id == id)
    }

    fn rebuild_nav(&mut self) {
        let active = self
            .services
            .board
            .snapshot()
            .iter()
            .filter(|task| task.state.is_active())
            .count();
        // 通知はバッジで出す: 読込失敗は一覧、実行中はタスク、
        // 本体更新は設定。ラベルはツールチップと読み上げ用。
        let badge = |count: usize| (count > 0).then_some(count as u32);
        let update = matches!(self.settings.update, UpdateState::Available(_));
        self.nav.items = vec![
            SidenavItem::new(t!("tab_instances").into_owned(), "instances")
                .with_icon(IconName::Apps)
                .with_badge(badge(self.failures.len())),
            SidenavItem::new(t!("tab_new").into_owned(), "new").with_icon(IconName::Add),
            SidenavItem::new(t!("tab_tasks").into_owned(), "tasks")
                .with_icon(IconName::ListBulleted)
                .with_badge(badge(active)),
            SidenavItem::new(t!("tab_settings").into_owned(), "settings")
                .with_icon(IconName::Settings)
                .with_badge(update.then_some(1)),
        ];
        self.nav.selected_index = Some(self.screen.nav_index());
    }

    fn goto(&mut self, screen: Screen) {
        self.pending_delete = None;
        self.row_menu = None;
        if screen != Screen::Edit {
            self.stash_edit();
        }
        self.screen = screen;
        if screen == Screen::NewInstance {
            self.enter_new_instance();
        }
        self.nav.selected_index = Some(screen.nav_index());
        self.scroll_page_to_top();
    }

    fn launch(&mut self, id: InstanceId) {
        let Some(instance) = self.instance(id) else {
            return;
        };
        let title = format!("{}: {}", t!("task_launch"), instance.config.name);
        let handle = self.services.board.add(title);
        self.spawn(move |services| async move {
            services.launch(handle, id).await;
            Event::Finished
        });
        self.goto(Screen::Tasks);
    }

    fn duplicate(&mut self, id: InstanceId) {
        let Some(instance) = self.instance(id) else {
            return;
        };
        if instance.is_running() {
            self.notice = Some(t!("instance_running_error").into_owned());
            return;
        }
        let name = format!("{}{}", instance.config.name, t!("copy_suffix"));
        let title = format!("{}: {}", t!("task_duplicate"), instance.config.name);
        let handle = self.services.board.add(title);
        self.spawn(move |services| async move {
            let _ = services.duplicate(handle, id, name).await;
            Event::Finished
        });
        self.goto(Screen::Tasks);
    }

    fn confirm_delete(&mut self, id: InstanceId) {
        if self.pending_delete != Some(id) {
            return;
        }
        self.pending_delete = None;
        let Some(instance) = self.instance(id) else {
            return;
        };
        if instance.is_running() {
            self.notice = Some(t!("instance_running_error").into_owned());
            return;
        }
        let title = format!("{}: {}", t!("task_delete"), instance.config.name);
        let handle = self.services.board.add(title);
        self.spawn(move |services| async move {
            services.delete(handle, id).await;
            Event::Finished
        });
        self.goto(Screen::Tasks);
    }

    fn apply_theme_color(&mut self, stored: Option<String>) {
        self.apply_theme_color_inner(stored, true);
    }

    /// テーマ色を即時反映して保存する。`rewrite` が偽のときは入力欄の
    /// 文字列を書き換えない (入力中の即時反映でカーソルを乱さないため)。
    fn apply_theme_color_inner(&mut self, stored: Option<String>, rewrite: bool) {
        let hex = stored
            .as_deref()
            .unwrap_or(screens::DEFAULT_THEME_HEX)
            .to_owned();
        if rewrite {
            self.settings.theme_color.input.text.clone_from(&hex);
        }
        self.settings.saved_theme_hex.clone_from(&hex);
        self.settings.theme_swatches.selected = screens::THEME_PRESETS
            .iter()
            .any(|(_, preset)| *preset == hex)
            .then_some(hex);
        contixion::tokens::set_accent_seed(screens::accent_seed(stored.as_deref()));
        self.save(move |services| services.save_theme_color(stored));
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::NewInstance => self.goto(Screen::NewInstance),
            Command::Launch(id) => self.launch(id),
            Command::ToggleRowMenu(id) => {
                self.pending_delete = None;
                self.row_menu = (self.row_menu != Some(id)).then_some(id);
            }
            Command::Edit(id) => {
                self.notice = None;
                self.row_menu = None;
                self.open_edit(id, |_| {});
            }
            Command::OpenFolder(id) => {
                self.row_menu = None;
                if let Some(instance) = self.instance(id) {
                    let dir = instance.dir.clone();
                    self.save(move |services| services.open_folder(dir));
                }
            }
            Command::Duplicate(id) => {
                self.row_menu = None;
                self.duplicate(id);
            }
            Command::Delete(id) => self.pending_delete = Some(id),
            Command::ConfirmDelete(id) => self.confirm_delete(id),
            Command::CancelDelete => self.pending_delete = None,
            Command::Back => self.goto(Screen::Main),
            Command::ResetThemeColor => self.apply_theme_color(None),
            Command::OpenDataDirectory => {
                let dir = self.services.root().to_path_buf();
                self.save(move |services| services.open_folder(dir));
            }
            Command::CheckUpdate => {
                self.notice = None;
                self.check_update(true);
            }
            Command::ApplyUpdate => self.apply_update(),
            command @ (Command::SelectKind(_)
            | Command::SelectEdition(_)
            | Command::SelectVersion(_)
            | Command::SelectAddon(_)
            | Command::ReloadVersions
            | Command::PickSource
            | Command::ClearSource
            | Command::SubmitNewInstance
            | Command::CancelNewInstance) => self.new_instance_command(command),
            command @ (Command::EditTab(_)
            | Command::EditReloadCatalog
            | Command::EditInstall(_)
            | Command::EditOpen(_)
            | Command::EditConfirmPending
            | Command::EditCancelPending
            | Command::EditRemove(_)
            | Command::EditRemoveDeprecated(_)
            | Command::EditCloseDeprecated
            | Command::EditSuppressDeprecated
            | Command::EditRequestUpdateAll
            | Command::EditConfirmUpdateAll
            | Command::EditCancelUpdateAll
            | Command::EditTogglePause(..)
            | Command::EditScan
            | Command::EditCategory(_)
            | Command::EditToggleCategories
            | Command::EditTag(_)
            | Command::EditTagsClear
            | Command::EditToggleTags
            | Command::EditSort(_)
            | Command::EditStatus(_)
            | Command::EditAuthor(_)
            | Command::EditDetails(_)
            | Command::EditPrevShot
            | Command::EditNextShot
            | Command::EditTogglePreview
            | Command::EditLicense(_)
            | Command::EditOpenLink(_)
            | Command::EditCommonsSelectAll
            | Command::EditCommonsDeselectAll
            | Command::EditCopySelectedCommons
            | Command::EditCopyCommons(_)
            | Command::EditOpenCommons(_)
            | Command::EditOpenCommonsGuide
            | Command::EditLoadSampleJson
            | Command::EditRegisterJson
            | Command::EditExportConfig
            | Command::EditImportConfig
            | Command::EditSaveSettings
            | Command::EditShowMore) => self.edit_command(command),
        }
    }

    fn apply_update(&mut self) {
        let UpdateState::Available(version) = &self.settings.update else {
            return;
        };
        let version = version.clone();
        let title = format!("{}: v{version}", t!("task_self_update"));
        let handle = self.services.board.add(title);
        self.settings.update = UpdateState::Installing(version.clone());
        self.spawn(move |services| async move {
            Event::SelfUpdated(
                services
                    .self_update(handle, version)
                    .await
                    .map_err(|error| error.to_string()),
            )
        });
    }

    /// Switch の切替後処理。状態はホストが既に切り替えている。
    fn switch_changed(&mut self, slot: Slot) {
        match slot {
            Slot::NewAppImage => self.app_image_changed(),
            Slot::DarkMode => {
                let dark = self.settings.dark.is_selected;
                self.theme = if dark { Theme::Dark } else { Theme::Light };
                // 保存形式は "Light"/"Dark"。
                let name = if dark { "Dark" } else { "Light" }.to_owned();
                self.save(move |services| services.save_theme(name));
            }
            Slot::Portable => {
                let enabled = self.settings.portable_switch.is_selected;
                let handle = self.services.board.add(t!("task_portable").into_owned());
                self.spawn(move |services| async move {
                    Event::PortableSwitched {
                        enabled,
                        result: services
                            .switch_portable(handle, enabled)
                            .await
                            .map_err(|error| error.to_string()),
                    }
                });
            }
            _ => {}
        }
    }

    /// 設定の即時反映。Picker の選択と入力欄の確定を拾って保存する。
    /// 保存ボタンは置かない。トークンと DNS はフォーカスが外れた時点で、
    /// テーマ色は有効な `#RRGGBB` になった時点で反映する。
    fn poll_settings(&mut self) {
        if let Some(value) = self.settings.font_picker.value.clone() {
            let selected = (value != self.settings.font_default_label).then_some(value);
            if selected != self.settings.font {
                self.settings.font.clone_from(&selected);
                self.notice = Some(t!("font_restart").into_owned());
                self.save(move |services| services.save_font(selected));
            }
        }
        if let Some(value) = self.settings.locale_picker.value.clone()
            && let Some(locale) = Locale::ALL
                .into_iter()
                .find(|locale| locale.label() == value)
            && locale != self.settings.locale
        {
            self.settings.locale = locale;
            strings::set_locale(locale);
            self.notice = Some(t!("locale_saved").into_owned());
            self.rebuild_nav();
            self.settings.rebuild_font_picker();
            self.save(move |services| services.save_locale(locale));
        }
        if !self.settings.token.focused
            && self.settings.token.input.text != self.settings.saved_token
        {
            let token = self.settings.token.input.text.clone();
            self.settings.saved_token.clone_from(&token);
            self.save(move |services| services.save_token(token));
        }
        if !self.settings.dns.focused && self.settings.dns.input.text != self.settings.saved_dns {
            let text = self.settings.dns.input.text.clone();
            self.settings.saved_dns.clone_from(&text);
            let parsed: Result<Vec<IpAddr>, _> = text
                .split([',', ' ', '\t'])
                .filter(|entry| !entry.is_empty())
                .map(str::parse)
                .collect();
            match parsed {
                Ok(servers) => {
                    self.notice = Some(t!("dns_restart").into_owned());
                    self.save(move |services| services.save_dns(servers));
                }
                Err(_) => self.notice = Some(t!("dns_invalid").into_owned()),
            }
        }
        if let Some(rgb) = screens::parse_hex_color(&self.settings.theme_color.input.text) {
            let hex = screens::format_hex_color(rgb);
            if hex != self.settings.saved_theme_hex {
                let stored = (!hex.eq_ignore_ascii_case(screens::DEFAULT_THEME_HEX)).then_some(hex);
                self.apply_theme_color_inner(stored, false);
            }
        }
    }

    fn event(&mut self, event: Event) {
        self.pending = self.pending.saturating_sub(1);
        match event {
            Event::Loaded(Ok(loaded)) => {
                self.instances = loaded.instances;
                self.instances_rev = self.instances_rev.wrapping_add(1);
                self.failures = loaded.failures;
                let ids: Vec<InstanceId> = self.instances.iter().map(|i| i.config.id).collect();
                self.saved_edits.retain(|id, _| ids.contains(id));
                if self.edit.id.is_some_and(|id| !ids.contains(&id)) {
                    self.edit = EditState::default();
                    if self.screen == Screen::Edit {
                        self.screen = Screen::Main;
                        self.nav.selected_index = Some(Screen::Main.nav_index());
                    }
                }
                if let Some(url) = self.pending_deeplink.take() {
                    self.handle_deeplink(&url);
                }
            }
            Event::Loaded(Err(error)) => self.notice = Some(error),
            Event::Saved(Err(error)) => self.notice = Some(error),
            Event::Saved(Ok(())) => {}
            Event::Fonts(Ok(fonts)) => {
                self.settings.fonts = fonts;
                self.settings.rebuild_font_picker();
            }
            Event::Fonts(Err(error)) => self.notice = Some(error),
            Event::UpdateChecked { manual, result } => {
                self.settings.update = match result {
                    Ok(Some(version)) => UpdateState::Available(version),
                    Ok(None) => UpdateState::UpToDate,
                    Err(error) => {
                        if manual {
                            self.notice = Some(error);
                        }
                        UpdateState::Idle
                    }
                };
            }
            Event::SelfUpdated(Ok(())) => self.settings.update = UpdateState::Applied,
            Event::SelfUpdated(Err(error)) => {
                self.notice = Some(error);
                if let UpdateState::Installing(version) = &self.settings.update {
                    self.settings.update = UpdateState::Available(version.clone());
                }
            }
            Event::PortableSwitched { enabled, result } => match result {
                Ok(()) => {
                    self.settings.portable = enabled;
                    self.notice = Some(t!("portable_restart").into_owned());
                }
                Err(error) => {
                    self.settings.portable_switch.is_selected = self.settings.portable;
                    self.notice = Some(error);
                }
            },
            Event::Finished => self.reload(),
            Event::VersionsLoaded { kind, result } => self.versions_loaded(kind, result),
            Event::SourcePicked(folder) => self.source_picked(folder),
            Event::Created { id, recommended } => self.created(id, recommended),
            Event::ConfigRestored(report) => self.config_restored(report),
            Event::CatalogLoaded { id, result } => self.catalog_loaded(id, result),
            Event::Planned { id, result } => self.planned(id, *result),
            Event::AppUpdatesLoaded { id, result } => {
                self.preview_updates(id, result.unwrap_or_default());
            }
            Event::UpdatedAll { id, browse } => self.updated_all(id, browse),
            Event::Browsed {
                id,
                package,
                result,
            } => self.browsed(id, *package, result),
            Event::Updated(Ok(())) => self.reload(),
            Event::Updated(Err(error)) => self.notice = Some(error),
            Event::ManualScanned(result) => self.manual_scanned(result),
            Event::ConfigExported(result) => self.config_exported(result),
            Event::ConfigImported { id, content } => self.config_imported(id, content),
            Event::ImageLoaded { id, url, result } => self.image_loaded(id, url, result),
        }
    }

    pub(super) fn button(&mut self, label: String, command: Command, primary: bool) -> View {
        self.button_styled(label, None, command, primary, false)
    }

    pub(super) fn button_disabled(
        &mut self,
        label: String,
        command: Command,
        primary: bool,
        disabled: bool,
    ) -> View {
        self.button_styled(label, None, command, primary, disabled)
    }

    /// アイコン付きボタン。主操作とメニュー項目に使う。
    pub(super) fn button_with_icon(
        &mut self,
        label: String,
        icon: IconName,
        command: Command,
        primary: bool,
    ) -> View {
        self.button_styled(label, Some(icon), command, primary, false)
    }

    /// アイコンだけのボタン。ラベルはツールチップと読み上げ用に保持する。
    pub(super) fn icon_button(&mut self, label: String, icon: IconName, command: Command) -> View {
        self.action_button(label, icon, command, false, false)
    }

    /// 主操作のアイコンだけのボタン。
    pub(super) fn icon_button_primary(
        &mut self,
        label: String,
        icon: IconName,
        command: Command,
    ) -> View {
        self.action_button(label, icon, command, true, false)
    }

    /// 無効化できるアイコンだけのボタン。
    pub(super) fn icon_button_disabled(
        &mut self,
        label: String,
        icon: IconName,
        command: Command,
        primary: bool,
        disabled: bool,
    ) -> View {
        self.action_button(label, icon, command, primary, disabled)
    }

    fn button_styled(
        &mut self,
        label: String,
        icon: Option<IconName>,
        command: Command,
        primary: bool,
        disabled: bool,
    ) -> View {
        let (theme, scale) = (self.theme, self.scale);
        let (index, button) = self
            .buttons
            .next_with(|| ButtonState::new("").with_size(ButtonSize::M));
        button.label = label;
        button.options.is_disabled = disabled;
        button.options.icon = icon;
        button.options.is_label_hidden = false;
        button.options.variant = if primary {
            ButtonVariant::Accent
        } else {
            ButtonVariant::Secondary
        };
        // Secondary + Fill は暗色でも白面になる。塗るのは主操作だけ。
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

    /// アイコンだけの操作。contixion のアイコン専用部品 `ActionButton`
    /// (L サイズ) で描く。主操作は emphasized + selected で accent 面にし、
    /// それ以外は quiet (枠・面なし、ホバーで面が出る) にする。
    /// ラベルはツールチップと読み上げ用に保持する。
    fn action_button(
        &mut self,
        label: String,
        icon: IconName,
        command: Command,
        primary: bool,
        disabled: bool,
    ) -> View {
        let (theme, scale) = (self.theme, self.scale);
        let (index, button) = self
            .action_buttons
            .next_with(|| ActionButtonState::new().with_size(ActionButtonSize::L));
        let hovered = button.hovered;
        button.options.label = Some(label.clone());
        button.options.icon = Some(icon);
        button.options.hide_label = true;
        button.options.is_disabled = disabled;
        button.options.is_quiet = !primary;
        button.options.is_emphasized = primary;
        // クリックで selected が反転するが、描画のたびにここで戻す。
        button.options.is_selected = primary;
        let side = button.height(scale);
        self.action_commands.push(command);
        let view = button
            .view(theme, scale)
            .width(side)
            .min_width(side)
            .target(WidgetId::new(Slot::ActionButtons, Some(index)).tag());
        if !hovered || disabled {
            return view;
        }
        // ホバーでラベルを出す。吹き出しはボタンの上に右端を揃えて
        // 重ねる (右端の操作でもウィンドウ外へはみ出さない)。
        let palette = theme.palette(scale);
        let tip_w = text_width_estimate(&label, 12.0) + 20.0;
        // 不透明な面 + 影で浮かせる。出す位置はボタンの上: 下に出すと
        // 後から描く行の文字が吹き出しの上に重なって読めなくなる
        // (描画順はツリー順で、吹き出しだけを最前面にできない)。
        let mut tip_bg = palette.card_bg;
        tip_bg[3] = 1.0;
        let tip = View::row()
            .width(tip_w)
            .height(26.0)
            .pad_x(10.0)
            .align_center()
            .justify_center()
            .fill(tip_bg)
            .border(1.0, palette.card_border)
            .radius(6.0)
            .shadow([0.0, 0.0, 0.0, 0.35], [0.0, 2.0], 8.0, 0.0)
            .with(View::text(label, 12.0, 600.0, palette.text))
            .at(side - tip_w, -30.0);
        View::boxed().size(side, side).with(view).with(tip)
    }

    /// 次のボタン枠を確保し、ホバー状態と対象タグを返す。
    /// カードのように自前の見た目で描く操作に使う。
    pub(super) fn next_button_target(&mut self, label: String, command: Command) -> (bool, u32) {
        let (index, button) = self
            .buttons
            .next_with(|| ButtonState::new("").with_size(ButtonSize::M));
        button.label = label;
        button.options.is_disabled = false;
        button.options.icon = None;
        button.options.is_label_hidden = false;
        let hovered = button.hovered;
        self.commands.push(command);
        (hovered, WidgetId::new(Slot::Buttons, Some(index)).tag())
    }

    /// accent 色。テーマ色の即時反映に追随する。
    pub(super) fn accent(&self) -> [f32; 4] {
        use contixion::tokens::{TokenName, TokenValue, resolve};
        match resolve(
            TokenName::AccentBackgroundColorDefault,
            self.theme,
            self.scale,
        ) {
            Some(TokenValue::Color(r, g, b, a)) => [
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                f32::from(a) / 255.0,
            ],
            _ => [0.18, 0.42, 1.0, 1.0],
        }
    }

    /// accent 色の薄い面。選択中カードとアバターの背景に使う。
    pub(super) fn accent_tint(&self) -> [f32; 4] {
        let [r, g, b, _] = self.accent();
        [r, g, b, 0.16]
    }

    pub(super) fn header_icon(
        &mut self,
        title: String,
        icon: IconName,
        actions: Vec<View>,
    ) -> View {
        self.header_inner(title, Some(icon), actions)
    }

    fn header_inner(&mut self, title: String, icon: Option<IconName>, actions: Vec<View>) -> View {
        let palette = self.theme.palette(self.scale);
        let mut row = View::row()
            .height(HEADER_H)
            .pad(24.0, 0.0, 24.0, 0.0)
            .gap(10.0)
            .align_center();
        if let Some(icon) = icon {
            row = row.with(View::icon(icon, 22.0, palette.sub));
        }
        row = row.with(
            View::text(title, 20.0, 700.0, palette.text)
                .height(28.0)
                .grow(1.0),
        );
        for action in actions {
            row = row.with(action);
        }
        row
    }

    pub(super) fn with_notice(&self, mut page: View) -> View {
        let palette = self.theme.palette(self.scale);
        if let Some(notice) = &self.notice {
            page = page.with(
                View::row()
                    .pad(24.0, 8.0, 24.0, 8.0)
                    .gap(8.0)
                    .align_center()
                    .with(View::icon(IconName::InfoCircle, 16.0, palette.sub))
                    .with(View::text(notice.clone(), 13.0, 400.0, palette.sub)),
            );
        }
        page
    }

    fn main_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let add = self.icon_button_primary(
            t!("add_instance").into_owned(),
            IconName::Add,
            Command::NewInstance,
        );
        let mut page = View::column().width(width).stretch().with(self.header_icon(
            t!("tab_instances").into_owned(),
            IconName::Apps,
            vec![add],
        ));
        page = self.with_notice(page);
        for failure in &self.failures {
            page = page.with(
                View::row()
                    .pad(24.0, 4.0, 24.0, 4.0)
                    .gap(8.0)
                    .align_center()
                    .with(View::icon(IconName::AlertTriangle, 16.0, palette.sub))
                    .with(View::text(failure.clone(), 13.0, 400.0, palette.sub)),
            );
        }
        if self.instances.is_empty() {
            let add = self.icon_button_primary(
                t!("add_instance").into_owned(),
                IconName::Add,
                Command::NewInstance,
            );
            return page.with(
                View::column()
                    .pad(24.0, 48.0, 24.0, 0.0)
                    .gap(12.0)
                    .align_center()
                    .with(View::icon(IconName::Apps, 40.0, palette.sub))
                    .with(View::text(
                        t!("no_instances").into_owned(),
                        15.0,
                        400.0,
                        palette.sub,
                    ))
                    .with(add),
            );
        }
        let rows: Vec<(InstanceId, Kind, String, String)> = self
            .instances
            .iter()
            .map(|instance| {
                let config = &instance.config;
                let mut meta = format!(
                    "{} {}",
                    strings::kind_label(config.kind),
                    config.version_label()
                );
                if !config.plugins.is_empty() {
                    meta.push_str(&format!(
                        " · {} {}",
                        t!("plugins"),
                        t!("items_count", count = config.plugins.len())
                    ));
                }
                if let Some(group) = &config.group {
                    meta = format!("{group} · {meta}");
                }
                (config.id, config.kind, config.name.clone(), meta)
            })
            .collect();
        let accent = self.accent();
        let tint = self.accent_tint();
        for (id, kind, name, meta) in rows {
            let launch = self.icon_button_primary(
                t!("launch").into_owned(),
                IconName::Play,
                Command::Launch(id),
            );
            let menu = self.icon_button(
                t!("more_actions").into_owned(),
                IconName::More,
                Command::ToggleRowMenu(id),
            );
            let row = View::row()
                .height(ROW_H)
                .pad(24.0, 0.0, 24.0, 0.0)
                .gap(14.0)
                .align_center()
                .with(
                    View::row()
                        .size(40.0, 40.0)
                        .radius(10.0)
                        .fill(tint)
                        .align_center()
                        .justify_center()
                        .with(View::icon(kind_icon(kind), 20.0, accent)),
                )
                .with(
                    View::column()
                        .grow(1.0)
                        .gap(2.0)
                        .with(View::text(name, 15.0, 600.0, palette.text))
                        .with(View::text(meta, 13.0, 400.0, palette.sub)),
                )
                .with(launch)
                .with(menu);
            page = page.with(row);
            if self.pending_delete == Some(id) {
                let cancel = self.icon_button(
                    t!("cancel").into_owned(),
                    IconName::Close,
                    Command::CancelDelete,
                );
                let confirm = self.icon_button_primary(
                    t!("delete_confirm").into_owned(),
                    IconName::Delete,
                    Command::ConfirmDelete(id),
                );
                page = page.with(
                    View::row()
                        .pad(78.0, 0.0, 24.0, 12.0)
                        .gap(8.0)
                        .align_center()
                        .with(View::icon(IconName::AlertTriangle, 16.0, palette.sub))
                        .with(
                            View::text(t!("delete").into_owned(), 13.0, 400.0, palette.sub)
                                .grow(1.0),
                        )
                        .with(cancel)
                        .with(confirm),
                );
            } else if self.row_menu == Some(id) {
                let edit =
                    self.icon_button(t!("edit").into_owned(), IconName::Edit, Command::Edit(id));
                let folder = self.icon_button(
                    t!("open_folder").into_owned(),
                    IconName::FolderOpen,
                    Command::OpenFolder(id),
                );
                let duplicate = self.icon_button(
                    t!("duplicate").into_owned(),
                    IconName::Copy,
                    Command::Duplicate(id),
                );
                let delete = self.icon_button(
                    t!("delete").into_owned(),
                    IconName::Delete,
                    Command::Delete(id),
                );
                page = page.with(
                    View::row()
                        .pad(78.0, 0.0, 24.0, 12.0)
                        .gap(8.0)
                        .align_center()
                        .with(edit)
                        .with(folder)
                        .with(duplicate)
                        .with(delete),
                );
            }
            page = page.with(
                View::row()
                    .margin(24.0, 0.0, 24.0, 0.0)
                    .height(1.0)
                    .fill(palette.card_border),
            );
        }
        page
    }
}

impl<'d> Shell<'d> for ShellApp<'d> {
    const LABEL: &'static str = "Madoka Launcher";

    fn configure_gfx(&mut self, gfx: &mut Gfx<'d>) {
        if let Some(texture) = &self.shot_texture
            && gfx.set_image(Some(texture)).is_err()
        {
            self.shot_url = None;
        }
    }

    fn parts(&mut self, [lw, lh]: [f32; 2]) -> Parts {
        self.buttons.begin();
        self.action_buttons.begin();
        self.edit.commons_checks.begin();
        self.commands.clear();
        self.action_commands.clear();
        self.poll_settings();
        self.rebuild_nav();
        let palette = self.theme.palette(self.scale);
        let content_w = (lw - NAV_W).max(0.0);
        let page = match self.screen {
            Screen::Main => self.main_view(content_w),
            Screen::NewInstance => self.new_instance_view(content_w),
            Screen::Tasks => self.tasks_view(content_w),
            Screen::Settings => self.settings_view(content_w),
            Screen::Edit => self.edit_view(content_w),
        };
        // SideNav は固定表示。本文 (page_body のスクロール対象) の左を空ける。
        let nav = self
            .target_widget(Slot::Nav, self.nav.view(self.theme, self.scale))
            .size(NAV_W, lh)
            .pad(8.0, 16.0, 8.0, 16.0)
            .fill(palette.bar_bg)
            .border(1.0, palette.card_border);
        Parts {
            theme: self.theme,
            bg: palette.bg,
            header: View::boxed().size(lw, lh).with(nav),
            header_h: 0.0,
            content: View::row().pad(NAV_W, 0.0, 0.0, 0.0).with(page),
            footer: View::empty(),
            footer_h: 0.0,
            drag_label: None,
        }
    }

    fn tick(&mut self, _lap: contixion::app::Lap, gfx: Option<&mut Gfx<'d>>) {
        while let Ok(event) = self.events.try_recv() {
            self.event(event);
        }
        while let Some(url) = deeplink::poll_incoming() {
            self.handle_deeplink(&url);
        }
        self.sync_screenshot(gfx);
    }

    fn animating(&self) -> bool {
        self.pending > 0 || self.services.board.has_active()
    }

    fn apply(&mut self, _window: &Window, event: PointerEvent<Slot>) {
        match event {
            PointerEvent::Item {
                slot: Slot::Nav,
                item: Some(index),
            } => {
                if let Some(screen) = Screen::from_nav(index) {
                    self.goto(screen);
                    if screen == Screen::Main {
                        self.reload();
                    }
                }
            }
            PointerEvent::Item {
                slot: Slot::EditTabs,
                item: Some(index),
            } => self.edit_command(Command::EditTab(index)),
            PointerEvent::Item {
                slot: Slot::ThemeSwatches,
                item: Some(index),
            } => {
                if let Some((_, hex)) = screens::THEME_PRESETS.get(index) {
                    let stored = (*hex != screens::DEFAULT_THEME_HEX).then(|| (*hex).to_owned());
                    self.apply_theme_color(stored);
                }
            }
            PointerEvent::Clicked(Slot::Buttons) => {
                if let Some(index) = self.buttons.take_clicked()
                    && let Some(command) = self.commands.get(index).cloned()
                {
                    self.command(command);
                }
            }
            PointerEvent::Clicked(Slot::ActionButtons) => {
                if let Some(index) = self.action_buttons.take_clicked()
                    && let Some(command) = self.action_commands.get(index).cloned()
                {
                    self.command(command);
                }
            }
            PointerEvent::Clicked(Slot::EditCommons) => {
                if let Some(index) = self.edit.commons_checks.take_clicked() {
                    self.commons_toggled(index);
                }
            }
            PointerEvent::Activated(Slot::EditHideDeprecated) => {
                self.edit.toggle_hide_deprecated();
            }
            PointerEvent::Activated(
                slot @ (Slot::DarkMode | Slot::Portable | Slot::NewAppImage),
            ) => {
                self.switch_changed(slot);
            }
            _ => {}
        }
    }
    fn accept_files(&mut self, paths: &[std::path::PathBuf]) {
        self.import_dropped(paths);
    }
}

/// contixion 殻で起動し、終了まで実行する。
///
/// # Errors
/// フォント初期化またはウィンドウ実行に失敗した場合。
pub fn run_shell(services: Services) -> Result<(), Box<dyn std::error::Error>> {
    // 保存済みフォントを起動時に適用する。見つからない・読めない場合は
    // システム既定へ戻す。
    let fonts =
        FontSystem::with_default_family(services.font_name()).or_else(|_| FontSystem::system())?;
    run(
        WindowConfig {
            title: strings::APP_TITLE.to_owned(),
            size: [1100, 720],
            position: None,
        },
        move |_gpu, launch| launch.run(move |waker| ShellApp::new(fonts, services, waker)),
    )?;
    Ok(())
}
