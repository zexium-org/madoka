//! 編集画面 (段2スライスC)。iced 版 `screen/edit.rs` + `app.rs` `update_edit`
//! ほかの同操作を contixion 殻へ移したもの。`ops` と iced 版は無変更。
//!
//! 導線: 入口は一覧行の「編集」だけ。戻るは画面上部の1つだけ (詳細から
//! 一覧へ戻る操作は詳細内の1つ)。確認カード (導入・更新・非推奨) は
//! タブや詳細の状態によらず本文の先頭に1つだけ出す。commons のコピーは
//! Commons タブと詳細、ガイドは Commons タブだけに置く (一覧行には
//! commons ID の表示だけ)。カタログ再読込は検索欄の横の1つだけ
//! (読込失敗時はその代わりに同じ位置へ出す)。
//!
//! 簡略化: Markdown は段落・見出し・リスト・表・引用/アラート・
//! コードブロックを平文で描き、強調・斜体・打ち消し・インラインコードの
//! 装飾は落とす。リンクは段落の後ろのボタン列にする。画像は alt 文だけ。
//! 一覧は仮想スクロールでなく先頭から一定件数ずつ「さらに表示」で増やす。

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use contixion::platform::{ClipboardBackend, SystemClipboard};
use contixion::widget::{Pool, WidgetId, Widgets};
use contixion::widgets::view::{View, hard_lines};
use contixion::widgets::{
    CheckboxState, TabItem, TabsOrientation, TabsState, TextAreaState, TextFieldState,
};
use launcher_core::{
    Host, InstallPlan, Instance, InstanceId, Kind, Package, PackageSource, SortOrder,
    sort_packages, today,
};
use launcher_providers::{has_catalog, parse_aviutl2_manifest};
use pulldown_cmark::{
    BlockQuoteKind, Event as MdEvent, HeadingLevel, Options, Parser, Tag, TagEnd,
};
use rust_i18n::t;

use super::{Command, Event, Screen, ShellApp, Slot};
use crate::deeplink::DeepLinkAction;
use crate::ops::{AppUpdates, Browsed, ConfigEntry};
use crate::strings;

const TAB_W: f32 = 180.0;
const PAGE_SIZE: usize = 100;
const SUMMARY_CHARS: usize = 90;
const THUMBNAIL_HEIGHT: f32 = 280.0;
const PREVIEW_HEIGHT: f32 = 640.0;
const CONFIG_FILE_NAME: &str = "madoka-packages.json";
/// 復号後に GPU へ載せる辺の上限。
const IMAGE_MAX_SIDE: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Version,
    Plugins,
    Browse,
    Commons,
    JsonRegister,
    Settings,
}

impl Tab {
    const ALL: [Self; 6] = [
        Self::Version,
        Self::Plugins,
        Self::Browse,
        Self::Commons,
        Self::JsonRegister,
        Self::Settings,
    ];

    fn label(self) -> String {
        match self {
            Self::Version => t!("edit_tab_version").into_owned(),
            Self::Plugins => t!("edit_tab_plugins").into_owned(),
            Self::Browse => t!("edit_tab_browse").into_owned(),
            Self::Commons => t!("edit_tab_commons").into_owned(),
            Self::JsonRegister => t!("json_direct_register").into_owned(),
            Self::Settings => t!("edit_tab_settings").into_owned(),
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Version => 0,
            Self::Plugins => 1,
            Self::Browse => 2,
            Self::Commons => 3,
            Self::JsonRegister => 4,
            Self::Settings => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StatusFilter {
    #[default]
    All,
    Installed,
    NotInstalled,
}

pub(super) enum Catalog {
    Idle,
    Loading,
    Ready(Vec<Package>),
    Failed(String),
}

/// 復号済みスクリーンショット (RGBA8)。
#[derive(Debug, Clone)]
pub(super) struct DecodedImage {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
enum ImageState {
    Loading,
    Ready(DecodedImage),
    Failed(String),
}

/// 確認待ちの導入。
pub(super) struct Pending {
    package: Package,
    plan: InstallPlan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeprecatedPlugin {
    id: String,
    name: String,
    message: Option<String>,
}

type UpdatePreviewItem = (String, String, String, Option<String>);

pub(super) struct EditState {
    pub(super) id: Option<InstanceId>,
    kind: Kind,
    tab: Tab,
    pub(super) tabs: TabsState,
    pub(super) search: TextFieldState,
    last_search: String,
    category: Option<String>,
    tags: BTreeSet<String>,
    sort_order: SortOrder,
    status_filter: StatusFilter,
    hide_deprecated: bool,
    pub(super) hide_deprecated_check: CheckboxState,
    catalog: Catalog,
    /// JSON 登録したマニフェスト。再読込後もカタログに残る。
    registered: Vec<Package>,
    pending_install: Option<String>,
    pending_updates: bool,
    pending: Option<Pending>,
    selected_commons: BTreeSet<String>,
    pub(super) commons_checks: Pool<CheckboxState>,
    /// 直近の描画で `commons_checks` の番号に対応する commons ID。
    commons_ids: Vec<String>,
    pub(super) json: TextAreaState,
    json_status: Option<Result<String, String>>,
    json_log: Vec<String>,
    viewing_package_id: Option<String>,
    active_screenshot_idx: usize,
    images: HashMap<String, ImageState>,
    preview_open: bool,
    license: Option<String>,
    update_preview: Option<Vec<UpdatePreviewItem>>,
    deprecated_dialog: Option<Vec<DeprecatedPlugin>>,
    deprecated_checked: bool,
    pub(super) name: TextFieldState,
    pub(super) group: TextFieldState,
    browse_limit: usize,
}

impl Default for EditState {
    fn default() -> Self {
        Self {
            id: None,
            kind: Kind::Neoutl,
            tab: Tab::Plugins,
            tabs: TabsState::new().with_orientation(TabsOrientation::Vertical),
            search: TextFieldState::new("")
                .with_label(t!("search").into_owned())
                .with_placeholder(t!("search_hint").into_owned()),
            last_search: String::new(),
            category: None,
            tags: BTreeSet::new(),
            sort_order: SortOrder::Popularity,
            status_filter: StatusFilter::All,
            hide_deprecated: false,
            hide_deprecated_check: CheckboxState::new(t!("hide_deprecated").into_owned()),
            catalog: Catalog::Idle,
            registered: Vec::new(),
            pending_install: None,
            pending_updates: false,
            pending: None,
            selected_commons: BTreeSet::new(),
            commons_checks: Pool::new(),
            commons_ids: Vec::new(),
            json: TextAreaState::new("").with_label(t!("json_direct_register").into_owned()),
            json_status: None,
            json_log: Vec::new(),
            viewing_package_id: None,
            active_screenshot_idx: 0,
            images: HashMap::new(),
            preview_open: false,
            license: None,
            update_preview: None,
            deprecated_dialog: None,
            deprecated_checked: false,
            name: TextFieldState::new("").with_label(t!("name").into_owned()),
            group: TextFieldState::new("")
                .with_label(t!("group").into_owned())
                .with_placeholder(t!("group_hint").into_owned()),
            browse_limit: PAGE_SIZE,
        }
    }
}

impl EditState {
    fn new(instance: &Instance) -> Self {
        let mut state = Self {
            id: Some(instance.config.id),
            kind: instance.config.kind,
            ..Self::default()
        };
        state.refresh_identity(instance);
        state
    }

    fn refresh_identity(&mut self, instance: &Instance) {
        self.name.input.text.clone_from(&instance.config.name);
        self.group.input.text = instance.config.group.clone().unwrap_or_default();
    }

    /// 画面を離れるときに残してはいけないものを落とし、名前・グループを読み直す。
    fn reset_transient(&mut self, instance: &Instance) {
        self.pending = None;
        self.pending_install = None;
        self.pending_updates = false;
        self.update_preview = None;
        self.deprecated_dialog = None;
        self.license = None;
        self.refresh_identity(instance);
        if matches!(self.catalog, Catalog::Loading) {
            self.catalog = Catalog::Idle;
        }
    }

    /// 導入済み非推奨プラグインのダイアログを、状態ごとに1回だけ開く。
    fn check_deprecated(&mut self, instance: &Instance) {
        let Catalog::Ready(packages) = &self.catalog else {
            return;
        };
        if self.deprecated_checked {
            return;
        }
        let found: Vec<DeprecatedPlugin> = instance
            .config
            .plugins
            .iter()
            .filter_map(|record| {
                let package = packages
                    .iter()
                    .find(|package| package.id == record.id && package.deprecated)?;
                Some(DeprecatedPlugin {
                    id: record.id.clone(),
                    name: package.name.clone(),
                    message: package.deprecation_message.clone(),
                })
            })
            .collect();
        self.deprecated_checked = true;
        self.deprecated_dialog = Some(found).filter(|found| !found.is_empty());
    }

    fn package(&self, id: &str) -> Option<&Package> {
        match &self.catalog {
            Catalog::Ready(packages) => packages.iter().find(|package| package.id == id),
            _ => None,
        }
    }

    /// `packages` に登録済みマニフェストを重ねる (同 id は置換)。
    fn with_registered(&self, mut packages: Vec<Package>) -> Vec<Package> {
        for pkg in &self.registered {
            match packages.iter_mut().find(|p| p.id == pkg.id) {
                Some(slot) => *slot = pkg.clone(),
                None => packages.insert(0, pkg.clone()),
            }
        }
        packages
    }

    pub(super) fn toggle_hide_deprecated(&mut self) {
        self.hide_deprecated = !self.hide_deprecated;
        self.browse_limit = PAGE_SIZE;
    }

    fn can_save(&self) -> bool {
        !self.name.input.text.trim().is_empty()
    }

    const fn needs_catalog(&self) -> bool {
        has_catalog(self.kind) && matches!(self.catalog, Catalog::Idle)
    }

    /// 現在のスクリーンショット URL。詳細表示中でなければ `None`。
    fn current_screenshot(&self) -> Option<String> {
        let package = self
            .viewing_package_id
            .as_deref()
            .and_then(|id| self.package(id))?;
        if package.screenshots.is_empty() {
            return None;
        }
        let idx = self
            .active_screenshot_idx
            .min(package.screenshots.len() - 1);
        package.screenshots.get(idx).cloned()
    }

    /// JSON 入力のマニフェストをカタログへ登録し、導入操作を `json_log` へ入れる。
    fn register_json_package(&mut self) -> Result<String, String> {
        let text = self.json.input.text.trim().to_owned();
        if text.is_empty() {
            return Err(t!("json_empty").into_owned());
        }
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| t!("json_invalid", error = e).into_owned())?;

        let pkg = if value.get("installer").is_some() {
            let package = parse_aviutl2_manifest(&text)
                .map_err(|e| t!("json_invalid", error = e).into_owned())?;
            self.json_log = match &package.source {
                PackageSource::Recipe(recipe) => recipe.outline(),
                _ => vec![t!("json_log_browser").into_owned()],
            };
            package
        } else {
            self.json_log = vec![t!("json_log_browser").into_owned()];
            let id = value
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| t!("json_id_required").into_owned())?;
            let name = value
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(id)
                .to_owned();
            let summary = value
                .get("overview")
                .or_else(|| value.get("summary"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned();
            let author = value
                .get("author")
                .and_then(|v| v.as_str())
                .or_else(|| {
                    value
                        .get("developer")
                        .and_then(|d| d.get("name"))
                        .and_then(|v| v.as_str())
                })
                .map_or_else(|| t!("unknown_author").into_owned(), str::to_owned);
            let niconi_commons_id = value
                .get("niconiCommonsId")
                .or_else(|| value.get("niconi_commons_id"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let page_url =
                url::Url::parse("https://github.com").map_err(|error| error.to_string())?;
            let mut pkg = Package::simple(id, name, page_url.clone(), PackageSource::Web(page_url));
            pkg.summary = summary;
            pkg.author = author;
            pkg.niconi_commons_id = niconi_commons_id;
            pkg
        };

        let id = pkg.id.clone();
        match self.registered.iter_mut().find(|p| p.id == id) {
            Some(slot) => *slot = pkg,
            None => self.registered.insert(0, pkg),
        }
        match &self.catalog {
            Catalog::Ready(packages) => {
                self.catalog = Catalog::Ready(self.with_registered(packages.clone()));
            }
            Catalog::Loading => {}
            Catalog::Idle | Catalog::Failed(_) => {
                self.catalog = Catalog::Ready(self.registered.clone());
            }
        }
        Ok(t!("json_registered", id = id).into_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    NotInstalled,
    Installed,
    UpdateAvailable,
}

fn status_of(instance: &Instance, package: &Package) -> Status {
    let Some(record) = instance
        .config
        .plugins
        .iter()
        .find(|record| record.id == package.id)
    else {
        return Status::NotInstalled;
    };
    match package.latest_version() {
        Some(latest) if latest != record.version => Status::UpdateAvailable,
        _ => Status::Installed,
    }
}

fn status_label(status: Status) -> String {
    match status {
        Status::NotInstalled => t!("not_installed").into_owned(),
        Status::Installed => t!("installed").into_owned(),
        Status::UpdateAvailable => t!("update_available").into_owned(),
    }
}

fn matches_query(package: &Package, needle: &str) -> bool {
    needle.is_empty()
        || [&package.name, &package.summary, &package.author]
            .iter()
            .any(|field| field.to_lowercase().contains(needle))
}

fn truncated(summary: &str) -> String {
    let line = summary.lines().next().unwrap_or_default();
    if line.chars().count() > SUMMARY_CHARS {
        let head: String = line.chars().take(SUMMARY_CHARS).collect();
        format!("{head}...")
    } else {
        line.to_owned()
    }
}

/// changelog の `installed` より新しい版の節だけ。版の節が無ければ全体。
/// iced 版 `screen/changelog.rs` `range_text` と同じ判定。
fn changelog_range(changelog: &str, installed: &str) -> String {
    let mut starts: Vec<(usize, String)> = Vec::new();
    let mut offset = 0;
    let mut fenced = false;
    for line in changelog.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced && let Some(version) = heading_version(line) {
            starts.push((offset, version));
        }
        offset += line.len();
    }
    if starts.is_empty() {
        return changelog.to_owned();
    }
    let mut text = String::new();
    for (index, (start, version)) in starts.iter().enumerate() {
        if compare_versions(version, installed) != std::cmp::Ordering::Greater {
            continue;
        }
        let end = starts.get(index + 1).map_or(changelog.len(), |next| next.0);
        if let Some(section) = changelog.get(*start..end) {
            text.push_str(section);
        }
    }
    text
}

fn heading_version(line: &str) -> Option<String> {
    let rest = line.trim_start();
    let hashes = rest.chars().take_while(|c| *c == '#').count();
    if !(1..=4).contains(&hashes) {
        return None;
    }
    let title = rest.trim_start_matches('#').trim();
    if title.is_empty() {
        return None;
    }
    title
        .split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | '(' | ')' | ':' | ','))
        .map(|word| word.trim_start_matches(['v', 'V']))
        .find(|word| {
            word.chars().next().is_some_and(|c| c.is_ascii_digit())
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                && !(word.len() == 4 && word.chars().all(|c| c.is_ascii_digit()))
        })
        .map(str::to_owned)
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    parts(a).cmp(&parts(b))
}

/// スクリーンショットのバイト列を RGBA8 へ復号する。
fn decode_image(bytes: &[u8]) -> Result<DecodedImage, String> {
    let image = image::load_from_memory(bytes).map_err(|error| error.to_string())?;
    let image = if image.width() > IMAGE_MAX_SIDE || image.height() > IMAGE_MAX_SIDE {
        image.thumbnail(IMAGE_MAX_SIDE, IMAGE_MAX_SIDE)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    Ok(DecodedImage {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

const SAMPLE_JSON: &str = r#"{
  "id": "example.myplugin",
  "name": "My Custom Plugin",
  "type": "plugin",
  "summary": "自作のAviUtl2用プラグインです。",
  "author": "Author",
  "latest-version": "1.0.0",
  "niconiCommonsId": "nc123456",
  "tags": ["フィルター", "自作"],
  "installer": {
    "source": { "direct": "https://example.com/myplugin.zip" },
    "install": [
      { "action": "download" },
      { "action": "extract" },
      { "action": "copy", "from": "{tmp}/myplugin.auf2", "to": "{pluginsDir}" }
    ]
  },
  "version": [
    {
      "version": "1.0.0",
      "release_date": "2026-01-01",
      "file": [{ "path": "{pluginsDir}/myplugin.auf2", "XXH3_128": "00112233445566778899aabbccddeeff" }]
    }
  ]
}"#;

impl ShellApp {
    /// 編集画面の状態を退避する。別の画面へ移るときに呼ぶ。
    pub(super) fn stash_edit(&mut self) {
        if self.edit.id.is_some() {
            let state = std::mem::take(&mut self.edit);
            if let Some(id) = state.id {
                self.saved_edits.insert(id, state);
            }
        }
    }

    /// 一覧行の「編集」だけが入口。離れたときの状態を復元し、要ればカタログを読む。
    pub(super) fn open_edit(&mut self, id: InstanceId, configure: impl FnOnce(&mut EditState)) {
        let Some(instance) = self.instance(id).cloned() else {
            return;
        };
        if self.edit.id == Some(id) {
            configure(&mut self.edit);
            self.screen = Screen::Edit;
            self.nav.selected_index = Some(Screen::Edit.nav_index());
            self.scroll_page_to_top();
            self.edit_follow_up();
            return;
        }
        self.stash_edit();
        let mut state = self.saved_edits.remove(&id).map_or_else(
            || EditState::new(&instance),
            |mut saved| {
                saved.reset_transient(&instance);
                saved
            },
        );
        configure(&mut state);
        let load = state.needs_catalog();
        if load {
            state.catalog = Catalog::Loading;
        }
        self.edit = state;
        self.screen = Screen::Edit;
        self.nav.selected_index = Some(Screen::Edit.nav_index());
        self.scroll_page_to_top();
        if load {
            self.load_catalog(false);
        } else {
            self.edit_follow_up();
        }
    }

    fn load_catalog(&mut self, refresh: bool) {
        let Some(id) = self.edit.id else {
            return;
        };
        let kind = self.edit.kind;
        self.spawn(move |services| async move {
            Event::CatalogLoaded {
                id,
                result: services
                    .catalog(kind, refresh)
                    .await
                    .map_err(|error| error.to_string()),
            }
        });
    }

    /// カタログ読込後・再表示時の後続処理: スクリーンショット取得と保留操作。
    fn edit_follow_up(&mut self) {
        self.load_screenshots();
        let updates = std::mem::take(&mut self.edit.pending_updates);
        if updates && !matches!(self.edit.catalog, Catalog::Loading) {
            self.request_update_all();
        }
        if matches!(self.edit.catalog, Catalog::Ready(_))
            && let Some(package_id) = self.edit.pending_install.take()
        {
            self.install_package(&package_id);
        } else if matches!(self.edit.catalog, Catalog::Failed(_)) {
            self.edit.pending_install = None;
        }
    }

    pub(super) fn catalog_loaded(&mut self, id: InstanceId, result: Result<Vec<Package>, String>) {
        if self.edit.id != Some(id) {
            return;
        }
        self.edit.catalog = match result {
            Ok(packages) => Catalog::Ready(self.edit.with_registered(packages)),
            Err(reason) => Catalog::Failed(reason),
        };
        if !self.hide_deprecated_notice
            && let Some(instance) = self.instance(id).cloned()
        {
            self.edit.check_deprecated(&instance);
        }
        self.edit_follow_up();
    }

    fn load_screenshots(&mut self) {
        let Some(id) = self.edit.id else {
            return;
        };
        let urls: Vec<String> = self
            .edit
            .viewing_package_id
            .as_deref()
            .and_then(|package_id| self.edit.package(package_id))
            .map_or_default(|package| {
                package
                    .screenshots
                    .iter()
                    .filter(|url| !self.edit.images.contains_key(*url))
                    .cloned()
                    .collect()
            });
        for url in urls {
            self.edit.images.insert(url.clone(), ImageState::Loading);
            self.spawn(move |services| async move {
                let result = services
                    .fetch_image(url.clone())
                    .await
                    .and_then(|bytes| decode_image(&bytes));
                Event::ImageLoaded { id, url, result }
            });
        }
    }

    pub(super) fn image_loaded(
        &mut self,
        id: InstanceId,
        url: String,
        result: Result<DecodedImage, String>,
    ) {
        if self.edit.id != Some(id) {
            return;
        }
        self.edit.images.insert(
            url,
            match result {
                Ok(image) => ImageState::Ready(image),
                Err(reason) => ImageState::Failed(reason),
            },
        );
    }

    /// 現在のスクリーンショットを GPU の画像へ反映する。`parts` の先頭で呼ぶ。
    pub(super) fn sync_screenshot(&mut self) {
        let desired = (self.screen == Screen::Edit)
            .then(|| self.edit.current_screenshot())
            .flatten();
        if desired == self.shot_url {
            return;
        }
        let Some(url) = desired else {
            self.chrome.set_image(None);
            self.shot_texture = None;
            self.shot_url = None;
            return;
        };
        let Some(ImageState::Ready(image)) = self.edit.images.get(&url) else {
            // 取得中・失敗。表示中の画像を消して、取得完了後に載せ直す。
            if self.shot_url.is_some() {
                self.chrome.set_image(None);
                self.shot_texture = None;
                self.shot_url = None;
            }
            return;
        };
        let image = image.clone();
        let Some((device, queue)) = self.chrome.gpu() else {
            return;
        };
        let texture = device.create_texture(&ngpu::api::TextureDesc {
            label: Some("screenshot"),
            width: image.width,
            height: image.height,
            format: ngpu::api::TextureFormat::Rgba8Unorm,
            kind: ngpu::api::TextureKind::Interpolated,
            flags: ngpu::api::TextureFlags::COPY_DST,
            mip_levels: 1,
        });
        let Ok(texture) = texture else {
            self.shot_url = Some(url);
            return;
        };
        let written = queue.write_texture(
            &texture,
            &image.rgba,
            &ngpu::api::TextureDataLayout {
                mip_level: 0,
                x: 0,
                y: 0,
                width: image.width,
                height: image.height,
            },
        );
        if written.is_err() {
            self.shot_url = Some(url);
            return;
        }
        self.chrome.set_image(Some(&texture));
        self.shot_texture = Some(texture);
        self.shot_url = Some(url);
    }

    fn edit_running(&self) -> bool {
        self.edit
            .id
            .and_then(|id| self.instance(id))
            .is_some_and(Instance::is_running)
    }

    /// 実行中インスタンスでは受け付けない操作か。
    fn edit_guarded(command: &Command) -> bool {
        matches!(
            command,
            Command::EditInstall(_)
                | Command::EditConfirmPending
                | Command::EditRemove(_)
                | Command::EditRemoveDeprecated(_)
                | Command::EditRequestUpdateAll
                | Command::EditConfirmUpdateAll
                | Command::EditSaveSettings
        )
    }

    pub(super) fn edit_command(&mut self, command: Command) {
        if Self::edit_guarded(&command) && self.edit_running() {
            self.notice = Some(t!("instance_running_error").into_owned());
            return;
        }
        let Some(id) = self.edit.id else {
            return;
        };
        match command {
            Command::EditTab(index) => {
                if let Some(&tab) = Tab::ALL.get(index) {
                    self.edit.tab = tab;
                    self.edit.tabs.selected_index = index;
                    if self.edit.needs_catalog() {
                        self.edit.catalog = Catalog::Loading;
                        self.load_catalog(false);
                    }
                }
            }
            Command::EditReloadCatalog => {
                self.edit.catalog = Catalog::Loading;
                self.load_catalog(true);
            }
            Command::EditInstall(package_id) => self.install_package(&package_id),
            Command::EditOpen(package_id) => {
                if let Some(package) = self.edit.package(&package_id).cloned() {
                    let plan = InstallPlan::OpenInBrowser(package.page_url.clone());
                    self.edit.pending = Some(Pending { package, plan });
                }
            }
            Command::EditConfirmPending => {
                if let Some(Pending { package, plan }) = self.edit.pending.take() {
                    match plan {
                        InstallPlan::OpenInBrowser(url) => self.enqueue_browse(id, package, url),
                        plan => self.start_install(id, package, plan),
                    }
                }
            }
            Command::EditCancelPending => self.edit.pending = None,
            Command::EditRemove(plugin_id) => self.remove_plugin(id, plugin_id),
            Command::EditRemoveDeprecated(plugin_id) => {
                if let Some(plugins) = &mut self.edit.deprecated_dialog {
                    plugins.retain(|plugin| plugin.id != plugin_id);
                    if plugins.is_empty() {
                        self.edit.deprecated_dialog = None;
                    }
                }
                self.remove_plugin(id, plugin_id);
            }
            Command::EditCloseDeprecated => self.edit.deprecated_dialog = None,
            Command::EditSuppressDeprecated => {
                self.edit.deprecated_dialog = None;
                self.hide_deprecated_notice = true;
                self.save(|services| services.save_hide_deprecated_notice());
            }
            Command::EditRequestUpdateAll => self.request_update_all(),
            Command::EditConfirmUpdateAll => {
                self.edit.update_preview = None;
                self.start_update_all(id);
            }
            Command::EditCancelUpdateAll => self.edit.update_preview = None,
            Command::EditTogglePause(plugin_id, paused) => {
                self.spawn(move |services| async move {
                    Event::Updated(
                        services
                            .set_plugin_paused(id, plugin_id, paused)
                            .await
                            .map_err(|error| error.to_string()),
                    )
                });
            }
            Command::EditScan => {
                let packages = match &self.edit.catalog {
                    Catalog::Ready(packages) => packages.clone(),
                    _ => Vec::new(),
                };
                self.spawn(move |services| async move {
                    Event::ManualScanned(
                        services
                            .scan_and_register_manual_plugins(id, packages)
                            .await
                            .map_err(|error| error.to_string()),
                    )
                });
            }
            Command::EditCategory(category) => {
                self.edit.category = category;
                self.edit.browse_limit = PAGE_SIZE;
            }
            Command::EditTag(tag) => {
                if !self.edit.tags.remove(&tag) {
                    self.edit.tags.insert(tag);
                }
                self.edit.browse_limit = PAGE_SIZE;
            }
            Command::EditTagsClear => {
                self.edit.tags.clear();
                self.edit.browse_limit = PAGE_SIZE;
            }
            Command::EditSort(order) => self.edit.sort_order = order,
            Command::EditStatus(index) => {
                self.edit.status_filter = match index {
                    1 => StatusFilter::Installed,
                    2 => StatusFilter::NotInstalled,
                    _ => StatusFilter::All,
                };
                self.edit.browse_limit = PAGE_SIZE;
            }
            Command::EditAuthor(author) => {
                self.edit.search.input.text = author;
                self.edit
                    .last_search
                    .clone_from(&self.edit.search.input.text);
                self.edit.viewing_package_id = None;
                self.edit.active_screenshot_idx = 0;
                self.edit.preview_open = false;
                self.edit.browse_limit = PAGE_SIZE;
            }
            Command::EditDetails(package_id) => {
                self.edit.viewing_package_id = package_id;
                self.edit.active_screenshot_idx = 0;
                self.edit.preview_open = false;
                self.edit.license = None;
                self.load_screenshots();
                self.scroll_page_to_top();
            }
            Command::EditPrevShot => {
                if let Some(len) = self.screenshot_count() {
                    self.edit.active_screenshot_idx =
                        (self.edit.active_screenshot_idx + len - 1) % len;
                }
            }
            Command::EditNextShot => {
                if let Some(len) = self.screenshot_count() {
                    self.edit.active_screenshot_idx = (self.edit.active_screenshot_idx + 1) % len;
                }
            }
            Command::EditTogglePreview => self.edit.preview_open = !self.edit.preview_open,
            Command::EditLicense(body) => self.edit.license = body,
            Command::EditOpenLink(link) => open_web_link(&link),
            Command::EditCommonsSelectAll => {
                if let Some(instance) = self.instance(id).cloned() {
                    for record in &instance.config.plugins {
                        if let Some(commons_id) = self
                            .edit
                            .package(&record.id)
                            .and_then(|pkg| pkg.niconi_commons_id.clone())
                        {
                            self.edit.selected_commons.insert(commons_id);
                        }
                    }
                }
            }
            Command::EditCommonsDeselectAll => self.edit.selected_commons.clear(),
            Command::EditCopySelectedCommons => {
                let text = self
                    .edit
                    .selected_commons
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                let notice = format!(
                    "{} {}",
                    t!("commons_copied"),
                    t!("items_count", count = self.edit.selected_commons.len())
                );
                self.copy_text(text, notice);
            }
            Command::EditCopyCommons(commons_id) => {
                let notice = format!("{}: {commons_id}", t!("commons_copied"));
                self.copy_text(commons_id, notice);
            }
            Command::EditOpenCommons(commons_id) => {
                if let Some(url) = launcher_core::commons_url(&commons_id) {
                    let _ = launcher_core::open_url(&url, Host::current());
                }
            }
            Command::EditOpenCommonsGuide => open_web_link(strings::COMMONS_GUIDE_URL),
            Command::EditLoadSampleJson => {
                self.edit.json.input.text = SAMPLE_JSON.to_owned();
            }
            Command::EditRegisterJson => {
                self.edit.json_status = Some(self.edit.register_json_package());
            }
            Command::EditExportConfig => self.export_config(id),
            Command::EditImportConfig => {
                self.spawn(move |_| async move {
                    Event::ConfigImported {
                        id,
                        content: pick_text().await,
                    }
                });
            }
            Command::EditSaveSettings => {
                if self.edit.can_save() {
                    let name = self.edit.name.input.text.trim().to_owned();
                    let group = Some(self.edit.group.input.text.trim().to_owned())
                        .filter(|group| !group.is_empty());
                    self.spawn(move |services| async move {
                        Event::Updated(
                            services
                                .update_instance(id, name, group)
                                .await
                                .map_err(|error| error.to_string()),
                        )
                    });
                }
            }
            Command::EditShowMore => self.edit.browse_limit += PAGE_SIZE,
            _ => {}
        }
    }

    fn screenshot_count(&self) -> Option<usize> {
        let package = self
            .edit
            .viewing_package_id
            .as_deref()
            .and_then(|id| self.edit.package(id))?;
        (!package.screenshots.is_empty()).then_some(package.screenshots.len())
    }

    fn copy_text(&mut self, text: String, notice: String) {
        self.notice = Some(match SystemClipboard::new() {
            Ok(mut clipboard) => match clipboard.set(&text) {
                Ok(()) => notice,
                Err(error) => error.0,
            },
            Err(error) => error.0,
        });
    }

    fn install_package(&mut self, package_id: &str) {
        let Some(id) = self.edit.id else {
            return;
        };
        let kind = self.edit.kind;
        let Some(package) = self.edit.package(package_id).cloned() else {
            return;
        };
        self.spawn(move |services| async move {
            Event::Planned {
                id,
                result: Box::new(
                    services
                        .plan(kind, package)
                        .await
                        .map_err(|error| error.to_string()),
                ),
            }
        });
    }

    pub(super) fn planned(
        &mut self,
        id: InstanceId,
        result: Result<(Package, InstallPlan), String>,
    ) {
        let (package, plan) = match result {
            Ok(planned) => planned,
            Err(reason) => {
                self.notice = Some(reason);
                return;
            }
        };
        match plan {
            plan @ InstallPlan::OpenInBrowser(_) => {
                if self.edit.id == Some(id) {
                    self.edit.pending = Some(Pending { package, plan });
                } else if let InstallPlan::OpenInBrowser(url) = plan {
                    self.enqueue_browse(id, package, url);
                }
            }
            plan if plan.is_verified() && !package.deprecated && package.notice.is_none() => {
                self.start_install(id, package, plan);
            }
            plan => {
                if self.edit.id == Some(id) {
                    self.edit.pending = Some(Pending { package, plan });
                }
            }
        }
    }

    fn start_install(&mut self, id: InstanceId, package: Package, plan: InstallPlan) {
        let title = format!("{}: {}", t!("task_install"), package.name);
        let handle = self.services.board.add(title);
        self.spawn(move |services| async move {
            services.install_plugin(handle, id, package, plan).await;
            Event::Finished
        });
    }

    fn remove_plugin(&mut self, id: InstanceId, plugin_id: String) {
        let title = format!("{}: {plugin_id}", t!("task_remove"));
        let handle = self.services.board.add(title);
        self.spawn(move |services| async move {
            services.remove_plugin(handle, id, plugin_id).await;
            Event::Finished
        });
    }

    fn request_update_all(&mut self) {
        let Some(id) = self.edit.id else {
            return;
        };
        if matches!(self.edit.catalog, Catalog::Loading) {
            self.edit.pending_updates = true;
            return;
        }
        self.spawn(move |services| async move {
            Event::AppUpdatesLoaded {
                id,
                result: services
                    .app_updates(id)
                    .await
                    .map_err(|error| error.to_string()),
            }
        });
    }

    /// 更新プレビューを出す。古いものが無ければそのまま更新する。
    pub(super) fn preview_updates(&mut self, id: InstanceId, app: AppUpdates) {
        if self.edit.id != Some(id) {
            return;
        }
        let Some(instance) = self.instance(id).cloned() else {
            return;
        };
        let mut items: Vec<UpdatePreviewItem> = [
            (t!("version").into_owned(), app.app),
            (t!("addon_version").into_owned(), app.addon),
        ]
        .into_iter()
        .filter_map(|(name, versions)| {
            let (current, latest) = versions?;
            Some((name, current, latest, None))
        })
        .collect();
        for record in instance
            .config
            .plugins
            .iter()
            .filter(|record| !record.paused)
        {
            let Some(pkg) = self.edit.package(&record.id) else {
                continue;
            };
            let Some(latest) = pkg.latest_version().filter(|v| *v != record.version) else {
                continue;
            };
            items.push((
                pkg.name.clone(),
                record.version.clone(),
                latest.to_owned(),
                pkg.changelog
                    .as_deref()
                    .map(|log| changelog_range(log, &record.version)),
            ));
        }
        if items.is_empty() {
            self.edit.update_preview = None;
            self.start_update_all(id);
        } else {
            self.edit.update_preview = Some(items);
        }
    }

    fn start_update_all(&mut self, id: InstanceId) {
        let name = self
            .instance(id)
            .map_or_else(String::new, |instance| instance.config.name.clone());
        let handle = self
            .services
            .board
            .add(format!("{}: {name}", t!("task_update_all")));
        self.spawn(move |services| async move {
            Event::UpdatedAll {
                id,
                browse: services.update_all(handle, id).await,
            }
        });
    }

    pub(super) fn updated_all(&mut self, id: InstanceId, packages: Vec<Package>) {
        self.browse_queue.extend(
            packages
                .into_iter()
                .map(|package| (id, package.clone(), package.page_url.clone())),
        );
        self.reload();
        self.next_browse();
    }

    fn enqueue_browse(&mut self, id: InstanceId, package: Package, url: url::Url) {
        self.browse_queue.push_back((id, package, url));
        self.next_browse();
    }

    fn next_browse(&mut self) {
        if self.browsing {
            return;
        }
        let Some((id, package, url)) = self.browse_queue.pop_front() else {
            return;
        };
        self.browsing = true;
        self.spawn(move |services| async move {
            Event::Browsed {
                id,
                package: Box::new(package),
                result: services
                    .browse(url)
                    .await
                    .map_err(|error| error.to_string()),
            }
        });
    }

    pub(super) fn browsed(
        &mut self,
        id: InstanceId,
        package: Package,
        result: Result<Option<Browsed>, String>,
    ) {
        self.browsing = false;
        match result {
            Ok(Some(_)) if self.instance(id).is_some_and(Instance::is_running) => {
                self.notice = Some(t!("instance_running_error").into_owned());
            }
            Ok(Some(browsed)) => {
                let title = format!("{}: {}", t!("task_download"), browsed.label());
                let handle = self.services.board.add(title);
                self.spawn(move |services| async move {
                    services
                        .download_browsed(handle, id, package, browsed)
                        .await;
                    Event::Finished
                });
            }
            Ok(None) => {}
            Err(reason) => self.notice = Some(reason),
        }
        self.next_browse();
    }

    pub(super) fn manual_scanned(&mut self, result: Result<Vec<String>, String>) {
        match result {
            Ok(names) if names.is_empty() => {
                self.notice = Some(t!("manual_scan_none").into_owned());
            }
            Ok(names) => {
                self.notice = Some(
                    t!(
                        "manual_scan_registered",
                        count = names.len(),
                        names = names.join(", ")
                    )
                    .into_owned(),
                );
                self.reload();
            }
            Err(error) => {
                self.notice = Some(t!("manual_scan_error", error = error).into_owned());
            }
        }
    }

    fn export_config(&mut self, id: InstanceId) {
        let Some(instance) = self.instance(id) else {
            return;
        };
        let export_data = serde_json::json!({
            "name": instance.config.name,
            "kind": instance.config.kind,
            "app_version": instance.config.app_version,
            "plugins": instance.config.plugins.iter().map(|p| serde_json::json!({
                "id": p.id,
                "version": p.version,
                "paused": p.paused,
            })).collect::<Vec<_>>()
        });
        let text = serde_json::to_string_pretty(&export_data).unwrap_or_default();
        self.spawn(move |_| async move {
            Event::ConfigExported(save_text(CONFIG_FILE_NAME, text).await)
        });
    }

    pub(super) fn config_exported(&mut self, result: Result<Option<String>, String>) {
        self.notice = match result {
            Ok(Some(path)) => Some(t!("config_exported", path = path).into_owned()),
            Ok(None) => None,
            Err(error) => Some(t!("config_export_error", error = error).into_owned()),
        };
    }

    pub(super) fn config_imported(&mut self, id: InstanceId, content: Option<String>) {
        if self.instance(id).is_some_and(Instance::is_running) {
            self.notice = Some(t!("instance_running_error").into_owned());
            return;
        }
        let Some(content) = content.filter(|s| !s.trim().is_empty()) else {
            self.notice = Some(t!("config_empty").into_owned());
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) else {
            self.notice = Some(t!("config_invalid").into_owned());
            return;
        };
        let entries: Vec<ConfigEntry> = value
            .get("plugins")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|plugin| {
                Some(ConfigEntry {
                    id: plugin.get("id")?.as_str()?.to_owned(),
                    version: plugin
                        .get("version")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    paused: plugin
                        .get("paused")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                })
            })
            .collect();
        if entries.is_empty() {
            self.notice = Some(t!("config_no_plugins").into_owned());
            return;
        }
        let Some(instance) = self.instance(id) else {
            return;
        };
        let kind = instance.config.kind;
        self.notice = Some(t!("config_import_start", count = entries.len()).into_owned());
        self.spawn(move |services| async move {
            Event::ConfigRestored(
                services
                    .restore_config(kind, id, t!("task_install").into_owned(), entries)
                    .await,
            )
        });
    }

    /// deep link を開く。対象が無ければ編集中・先頭のインスタンスを使う。
    pub(super) fn handle_deeplink(&mut self, url: &str) {
        let Some((instance, action)) = crate::deeplink::parse_targeted(url) else {
            self.notice = Some(t!("deeplink_unknown", url = url).into_owned());
            return;
        };
        if action == DeepLinkAction::Focus {
            return;
        }
        let id = instance
            .filter(|id| self.instance(*id).is_some())
            .or(self.edit.id)
            .or_else(|| self.instances.first().map(|i| i.config.id));
        let Some(id) = id else {
            self.notice = Some(t!("no_instance_exists").into_owned());
            return;
        };
        match action {
            DeepLinkAction::Focus => {}
            DeepLinkAction::ShowUpdates => self.open_edit(id, |state| {
                state.tab = Tab::Plugins;
                state.viewing_package_id = None;
                state.pending_updates = true;
            }),
            DeepLinkAction::ViewPackage(pkg_id) => self.open_edit(id, |state| {
                state.tab = Tab::Browse;
                state.viewing_package_id = Some(pkg_id);
            }),
            DeepLinkAction::InstallPackage(pkg_id) => self.open_edit(id, |state| {
                state.tab = Tab::Browse;
                state.viewing_package_id = Some(pkg_id.clone());
                state.pending_install = Some(pkg_id);
            }),
        }
    }

    /// 落とされた `.au2pkg.zip` を編集中のインスタンスへ取り込む。
    pub(super) fn import_dropped(&mut self, paths: &[PathBuf]) {
        for path in paths {
            self.import_dropped_one(path.clone());
        }
    }

    fn import_dropped_one(&mut self, path: PathBuf) {
        let is_zip = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
        if !(is_zip || launcher_providers::au2pkg::is_au2pkg_filename(&path.to_string_lossy())) {
            self.notice = Some(t!("au2pkg_unsupported_file").into_owned());
            return;
        }
        let Some(id) = self.edit.id.filter(|_| self.screen == Screen::Edit) else {
            self.notice = Some(t!("au2pkg_open_instance").into_owned());
            return;
        };
        if self.edit.kind != Kind::Aviutl2 {
            self.notice = Some(t!("au2pkg_unsupported_kind").into_owned());
            return;
        }
        if self.edit_running() {
            self.notice = Some(t!("instance_running_error").into_owned());
            return;
        }
        let name = path
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned());
        let handle = self
            .services
            .board
            .add(format!("{}: {name}", t!("task_au2pkg")));
        self.spawn(move |services| async move {
            services.import_au2pkg(handle, id, path).await;
            Event::Finished
        });
    }

    /// commons チェックボックスの切替。番号は直近の描画の並び。
    pub(super) fn commons_toggled(&mut self, index: usize) {
        if let Some(commons_id) = self.edit.commons_ids.get(index).cloned()
            && !self.edit.selected_commons.remove(&commons_id)
        {
            self.edit.selected_commons.insert(commons_id);
        }
    }
}

fn open_web_link(link: &str) {
    // web リンクだけ開く。カタログ本文の他スキームは無視する。
    if let Ok(url) = url::Url::parse(link)
        && matches!(url.scheme(), "http" | "https")
    {
        let _ = launcher_core::open_url(&url, Host::current());
    }
}

/// ユーザーが選んだファイルへ書く。`Ok(None)` は取消。
async fn save_text(file_name: &'static str, text: String) -> Result<Option<String>, String> {
    let Some(handle) = rfd::AsyncFileDialog::new()
        .set_file_name(file_name)
        .add_filter("JSON", &["json"])
        .save_file()
        .await
    else {
        return Ok(None);
    };
    handle
        .write(text.as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    Ok(Some(handle.path().display().to_string()))
}

/// ユーザーが選んだ UTF-8 テキスト。`None` は取消・読取不能。
async fn pick_text() -> Option<String> {
    let handle = rfd::AsyncFileDialog::new()
        .add_filter("JSON", &["json"])
        .pick_file()
        .await?;
    String::from_utf8(handle.read().await).ok()
}

/// 折り返し幅を指定した本文テキスト。
fn body_text(text: String, size: f32, weight: f32, color: [f32; 4], width: f32) -> View {
    View::text(text, size, weight, color).width(width.max(0.0))
}

/// ボタン列を幅に合わせて行へ分ける。幅は文字数からの概算。
fn wrapped_buttons(buttons: Vec<(String, View)>, width: f32) -> Vec<View> {
    let mut rows = Vec::new();
    let mut row = View::row().gap(8.0).align_center();
    let mut used = 0.0_f32;
    for (label, button) in buttons {
        #[expect(
            clippy::cast_precision_loss,
            reason = "button label lengths are far below f32 exact integers"
        )]
        let estimate = label.chars().count() as f32 * 8.0 + 40.0;
        if used > 0.0 && used + estimate > width {
            rows.push(row);
            row = View::row().gap(8.0).align_center();
            used = 0.0;
        }
        used += estimate + 8.0;
        row = row.with(button);
    }
    if used > 0.0 {
        rows.push(row);
    }
    rows
}

impl ShellApp {
    pub(super) fn edit_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        // 検索文字列の変化で表示件数を戻す。
        if self.edit.search.input.text != self.edit.last_search {
            self.edit
                .last_search
                .clone_from(&self.edit.search.input.text);
            self.edit.browse_limit = PAGE_SIZE;
        }
        let Some(instance) = self.edit.id.and_then(|id| self.instance(id).cloned()) else {
            let back = self.button(t!("back").into_owned(), Command::Back, false);
            let page = View::column()
                .width(width)
                .with(self.header(t!("edit").into_owned(), vec![back]));
            return self
                .with_notice(page)
                .with(View::column().pad(24.0, 16.0, 24.0, 0.0).with(View::text(
                    t!("no_instances").into_owned(),
                    14.0,
                    400.0,
                    palette.sub,
                )));
        };
        let back = self.button(t!("back").into_owned(), Command::Back, false);
        let title = format!(
            "{} ({})",
            instance.config.name,
            strings::kind_label(instance.config.kind)
        );
        let mut page = View::column()
            .width(width)
            .with(self.header(title, vec![back]));
        page = self.with_notice(page);
        let content_w = (width - TAB_W - 48.0).max(200.0);
        if let Some(dialog) = self.deprecated_view(content_w) {
            page = page.with(dialog);
        }
        if let Some(preview) = self.update_preview_view(content_w) {
            page = page.with(preview);
        }
        if let Some(pending) = self.pending_view(content_w) {
            page = page.with(pending);
        }
        self.edit.tabs.items = Tab::ALL
            .iter()
            .map(|tab| TabItem::new(tab.label()))
            .collect();
        self.edit.tabs.selected_index = self.edit.tab.index();
        let tabs = self
            .target_widget(Slot::EditTabs, self.edit.tabs.view(self.theme, self.scale))
            .width(TAB_W);
        let content = match self
            .edit
            .viewing_package_id
            .as_deref()
            .and_then(|id| self.edit.package(id).cloned())
        {
            Some(package) => self.detail_view(&instance, &package, content_w),
            None => match self.edit.tab {
                Tab::Version => self.version_view(&instance, content_w),
                Tab::Plugins => self.plugins_view(&instance, content_w),
                Tab::Browse => self.browse_view(&instance, content_w),
                Tab::Commons => self.commons_view(&instance, content_w),
                Tab::JsonRegister => self.json_view(content_w),
                Tab::Settings => self.edit_settings_view(content_w),
            },
        };
        page.with(
            View::row()
                .pad(24.0, 8.0, 24.0, 16.0)
                .gap(24.0)
                .with(tabs)
                .with(content.width(content_w)),
        )
    }

    fn dialog_section(&self, title: String, rows: Vec<View>, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let mut section = View::column()
            .pad(24.0, 12.0, 24.0, 12.0)
            .gap(8.0)
            .border_bottom(1.0, palette.card_border)
            .with(body_text(title, 15.0, 600.0, palette.text, width));
        for row in rows {
            section = section.with(row);
        }
        section
    }

    fn deprecated_view(&mut self, width: f32) -> Option<View> {
        let items = self.edit.deprecated_dialog.clone()?;
        let palette = self.theme.palette(self.scale);
        let mut rows = Vec::new();
        for plugin in &items {
            let message = plugin
                .message
                .clone()
                .unwrap_or_else(|| t!("deprecated_warning").into_owned());
            let remove = self.button(
                t!("delete").into_owned(),
                Command::EditRemoveDeprecated(plugin.id.clone()),
                false,
            );
            rows.push(
                View::row()
                    .gap(12.0)
                    .align_center()
                    .with(
                        View::column()
                            .grow(1.0)
                            .gap(2.0)
                            .with(body_text(
                                plugin.name.clone(),
                                14.0,
                                600.0,
                                palette.text,
                                width - 120.0,
                            ))
                            .with(body_text(message, 13.0, 400.0, palette.sub, width - 120.0)),
                    )
                    .with(remove),
            );
        }
        let close = self.button(t!("close").into_owned(), Command::EditCloseDeprecated, true);
        let suppress = self.button(
            t!("deprecated_dialog_suppress").into_owned(),
            Command::EditSuppressDeprecated,
            false,
        );
        rows.push(
            View::row()
                .gap(8.0)
                .align_center()
                .with(close)
                .with(suppress),
        );
        let title = format!(
            "{} {}",
            t!("deprecated_dialog_title"),
            t!("items_count", count = items.len())
        );
        Some(self.dialog_section(title, rows, width))
    }

    fn update_preview_view(&mut self, width: f32) -> Option<View> {
        let items = self.edit.update_preview.clone()?;
        let palette = self.theme.palette(self.scale);
        let mut rows = Vec::new();
        for (name, current, next, changelog) in &items {
            let mut block = View::column().gap(4.0).with(body_text(
                format!("{name} {current} → {next}"),
                14.0,
                600.0,
                palette.text,
                width,
            ));
            if let Some(log) = changelog {
                for view in self.markdown_views(log, width) {
                    block = block.with(view);
                }
            }
            rows.push(block);
        }
        let confirm = self.button(
            t!("update_now").into_owned(),
            Command::EditConfirmUpdateAll,
            true,
        );
        let cancel = self.button(
            t!("cancel").into_owned(),
            Command::EditCancelUpdateAll,
            false,
        );
        rows.push(
            View::row()
                .gap(8.0)
                .align_center()
                .with(confirm)
                .with(cancel),
        );
        let title = format!(
            "{} {}",
            t!("update_summary"),
            t!("items_count", count = items.len())
        );
        Some(self.dialog_section(title, rows, width))
    }

    fn pending_view(&mut self, width: f32) -> Option<View> {
        let pending = self.edit.pending.as_ref()?;
        let palette = self.theme.palette(self.scale);
        let warning = pending_warning(pending);
        let notice = pending.package.notice.clone();
        let title = format!("{}: {warning}", pending.package.name);
        let mut rows = Vec::new();
        if let Some(notice) = &notice {
            rows.extend(self.markdown_views(notice, width));
        }
        let confirm = self.button(
            t!("continue").into_owned(),
            Command::EditConfirmPending,
            true,
        );
        let cancel = self.button(t!("cancel").into_owned(), Command::EditCancelPending, false);
        rows.push(
            View::row()
                .gap(8.0)
                .align_center()
                .with(confirm)
                .with(cancel),
        );
        let _ = palette;
        Some(self.dialog_section(title, rows, width))
    }

    fn version_view(&mut self, instance: &Instance, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let config = &instance.config;
        let mut lines = vec![format!(
            "{}: {}",
            t!("kind"),
            strings::kind_label(config.kind)
        )];
        if config.kind == Kind::Ymm4 {
            lines.push(format!(
                "{}: {}",
                t!("edition"),
                strings::edition_label(config.edition)
            ));
        }
        lines.push(format!("{}: {}", t!("version"), config.app_version));
        if let Some(addon) = &config.addon_version {
            lines.push(format!("{}: {addon}", t!("addon_version")));
        }
        lines.push(format!(
            "{}: {}",
            t!("group"),
            config.group.as_deref().unwrap_or(&t!("ungrouped"))
        ));
        lines.push(format!("{}: {}", t!("plugins"), config.plugins.len()));
        let update = self.button(
            t!("update_all").into_owned(),
            Command::EditRequestUpdateAll,
            true,
        );
        let mut page = View::column().gap(10.0);
        for line in lines {
            page = page.with(body_text(line, 14.0, 400.0, palette.text, width));
        }
        page.with(View::row().with(update))
    }

    fn plugins_view(&mut self, instance: &Instance, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let scan = self.button(t!("scan_manual").into_owned(), Command::EditScan, false);
        let export = self.button(
            t!("export_config").into_owned(),
            Command::EditExportConfig,
            false,
        );
        let import = self.button(
            t!("import_config").into_owned(),
            Command::EditImportConfig,
            false,
        );
        let mut page = View::column().gap(12.0).with(
            View::row()
                .gap(8.0)
                .align_center()
                .with(scan)
                .with(export)
                .with(import),
        );
        if instance.config.plugins.is_empty() {
            return page.with(body_text(
                t!("no_plugins").into_owned(),
                14.0,
                400.0,
                palette.sub,
                width,
            ));
        }
        for record in &instance.config.plugins {
            let mut title = record.id.clone();
            if record.paused {
                title.push_str(&format!(" ({})", t!("paused")));
            }
            let meta = format!(
                "{} | {}: {}",
                record.version,
                t!("files"),
                record.files.len()
            );
            let pause = if record.paused {
                self.button(
                    t!("resume_update").into_owned(),
                    Command::EditTogglePause(record.id.clone(), false),
                    false,
                )
            } else {
                self.button(
                    t!("pause_update").into_owned(),
                    Command::EditTogglePause(record.id.clone(), true),
                    false,
                )
            };
            let remove = self.button(
                t!("delete").into_owned(),
                Command::EditRemove(record.id.clone()),
                false,
            );
            page = page.with(
                View::row()
                    .pad(0.0, 8.0, 0.0, 8.0)
                    .gap(8.0)
                    .align_center()
                    .border_bottom(1.0, palette.card_border)
                    .with(
                        View::column()
                            .grow(1.0)
                            .gap(2.0)
                            .with(body_text(title, 14.0, 600.0, palette.text, width - 260.0))
                            .with(body_text(meta, 12.0, 400.0, palette.sub, width - 260.0)),
                    )
                    .with(pause)
                    .with(remove),
            );
        }
        page
    }

    fn browse_view(&mut self, instance: &Instance, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        if !has_catalog(self.edit.kind) {
            return body_text(
                t!("no_catalog").into_owned(),
                14.0,
                400.0,
                palette.sub,
                width,
            );
        }
        let packages = match &self.edit.catalog {
            Catalog::Idle | Catalog::Loading => {
                return body_text(t!("loading").into_owned(), 14.0, 400.0, palette.sub, width);
            }
            Catalog::Failed(reason) => {
                let reason = reason.clone();
                let reload =
                    self.button(t!("reload").into_owned(), Command::EditReloadCatalog, false);
                return View::column()
                    .gap(8.0)
                    .with(body_text(
                        format!("{}: {reason}", t!("load_failed")),
                        13.0,
                        400.0,
                        palette.sub,
                        width,
                    ))
                    .with(View::row().with(reload));
            }
            Catalog::Ready(packages) => packages.clone(),
        };

        let search = self
            .target_widget(
                Slot::EditSearch,
                self.edit.search.view(self.theme, self.scale),
            )
            .width((width - 140.0).max(160.0))
            .height(36.0);
        let refresh = self.button(
            t!("refresh").into_owned(),
            Command::EditReloadCatalog,
            false,
        );
        let mut page = View::column().gap(12.0).with(
            View::row()
                .gap(8.0)
                .align_center()
                .with(search)
                .with(refresh),
        );
        page = page.with(self.filter_bar(width));
        page = page.with(self.category_bar(&packages, width));
        page = page.with(self.tag_bar(&packages, width));

        let needle = self.edit.search.input.text.trim().to_lowercase();
        let mut shown: Vec<&Package> = packages
            .iter()
            .filter(|package| !self.edit.hide_deprecated || !package.deprecated)
            .filter(|package| match self.edit.status_filter {
                StatusFilter::All => true,
                StatusFilter::Installed => status_of(instance, package) != Status::NotInstalled,
                StatusFilter::NotInstalled => status_of(instance, package) == Status::NotInstalled,
            })
            .filter(|package| {
                self.edit
                    .category
                    .as_ref()
                    .is_none_or(|category| package.categories.contains(category))
            })
            .filter(|package| self.edit.tags.iter().all(|tag| package.tags.contains(tag)))
            .filter(|package| matches_query(package, &needle))
            .collect();
        sort_packages(&mut shown, self.edit.sort_order, &packages, today());
        page = page.with(body_text(
            t!("items_count", count = shown.len()).into_owned(),
            13.0,
            400.0,
            palette.sub,
            width,
        ));
        if shown.is_empty() {
            return page.with(body_text(
                t!("no_match").into_owned(),
                14.0,
                400.0,
                palette.sub,
                width,
            ));
        }
        let total = shown.len();
        let limit = self.edit.browse_limit.min(total);
        let rows: Vec<Package> = shown[..limit].iter().map(|p| (*p).clone()).collect();
        for package in &rows {
            page = page.with(self.package_row(instance, package, width));
        }
        if limit < total {
            let more = self.button(
                format!("{} ({limit} / {total})", t!("show_more")),
                Command::EditShowMore,
                false,
            );
            page = page.with(View::row().pad(0.0, 12.0, 0.0, 0.0).with(more));
        }
        page
    }

    fn filter_bar(&mut self, width: f32) -> View {
        let status = [
            (StatusFilter::All, t!("status_all").into_owned()),
            (StatusFilter::Installed, t!("status_installed").into_owned()),
            (
                StatusFilter::NotInstalled,
                t!("status_not_installed").into_owned(),
            ),
        ];
        let mut buttons: Vec<(String, View)> = Vec::new();
        for (index, (filter, label)) in status.into_iter().enumerate() {
            let button = self.button(
                label.clone(),
                Command::EditStatus(index),
                self.edit.status_filter == filter,
            );
            buttons.push((label, button));
        }
        let sorts = [
            (SortOrder::Popularity, t!("sort_popularity").into_owned()),
            (SortOrder::Trend, t!("sort_trend").into_owned()),
            (SortOrder::Newest, t!("sort_newest").into_owned()),
            (SortOrder::Updated, t!("sort_updated").into_owned()),
        ];
        for (order, label) in sorts {
            let button = self.button(
                label.clone(),
                Command::EditSort(order),
                self.edit.sort_order == order,
            );
            buttons.push((label, button));
        }
        self.edit.hide_deprecated_check.is_selected = self.edit.hide_deprecated;
        self.edit.hide_deprecated_check.options.label = Some(t!("hide_deprecated").into_owned());
        let check = self
            .target_widget(
                Slot::EditHideDeprecated,
                self.edit.hide_deprecated_check.view(self.theme, self.scale),
            )
            .height(36.0);
        let mut page = View::column().gap(8.0);
        for row in wrapped_buttons(buttons, width) {
            page = page.with(row);
        }
        page.with(View::row().align_center().with(check))
    }

    fn category_bar(&mut self, packages: &[Package], width: f32) -> View {
        let mut categories: Vec<&str> = packages
            .iter()
            .flat_map(|package| package.categories.iter().map(String::as_str))
            .collect();
        categories.sort_unstable();
        categories.dedup();
        let mut buttons: Vec<(String, View)> = Vec::new();
        if !categories.is_empty() {
            let label = t!("all_categories").into_owned();
            let button = self.button(
                label.clone(),
                Command::EditCategory(None),
                self.edit.category.is_none(),
            );
            buttons.push((label, button));
            for category in categories {
                let selected = self.edit.category.as_deref() == Some(category);
                let button = self.button(
                    category.to_owned(),
                    Command::EditCategory(Some(category.to_owned())),
                    selected,
                );
                buttons.push((category.to_owned(), button));
            }
        }
        let mut page = View::column().gap(8.0);
        for row in wrapped_buttons(buttons, width) {
            page = page.with(row);
        }
        page
    }

    fn tag_bar(&mut self, packages: &[Package], width: f32) -> View {
        let mut tags: Vec<&str> = packages
            .iter()
            .flat_map(|package| package.tags.iter().map(String::as_str))
            .collect();
        tags.sort_unstable();
        tags.dedup();
        let mut buttons: Vec<(String, View)> = Vec::new();
        if !tags.is_empty() {
            let label = format!("#{}", t!("all_categories"));
            let button = self.button(
                label.clone(),
                Command::EditTagsClear,
                self.edit.tags.is_empty(),
            );
            buttons.push((label, button));
            for tag in tags {
                let label = format!("#{tag}");
                let button = self.button(
                    label.clone(),
                    Command::EditTag(tag.to_owned()),
                    self.edit.tags.contains(tag),
                );
                buttons.push((label, button));
            }
        }
        let mut page = View::column().gap(8.0);
        for row in wrapped_buttons(buttons, width) {
            page = page.with(row);
        }
        page
    }

    fn package_action(&mut self, package: &Package, status: Status) -> View {
        match (&package.source, status) {
            (PackageSource::Web(_), _) => self.button(
                t!("open_in_browser").into_owned(),
                Command::EditOpen(package.id.clone()),
                true,
            ),
            (_, Status::NotInstalled) => self.button(
                t!("install").into_owned(),
                Command::EditInstall(package.id.clone()),
                true,
            ),
            (_, Status::UpdateAvailable) => self.button(
                t!("update").into_owned(),
                Command::EditInstall(package.id.clone()),
                true,
            ),
            (_, Status::Installed) => self.button_disabled(
                t!("installed").into_owned(),
                Command::EditDetails(Some(package.id.clone())),
                false,
                true,
            ),
        }
    }

    fn package_row(&mut self, instance: &Instance, package: &Package, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let status = status_of(instance, package);
        let mut title = format!(
            "{}  {}",
            package.name,
            t!("by_author", author = package.author)
        );
        if package.deprecated {
            title.push_str(&format!("  ({})", t!("deprecated")));
        }
        if let Some(commons_id) = &package.niconi_commons_id {
            title.push_str(&format!("  {commons_id}"));
        }
        let mut info = View::column()
            .grow(1.0)
            .gap(2.0)
            .with(body_text(title, 15.0, 600.0, palette.text, width - 300.0))
            .with(body_text(
                truncated(&package.summary),
                12.0,
                400.0,
                palette.sub,
                width - 300.0,
            ));
        if !package.tags.is_empty() {
            let tags = package
                .tags
                .iter()
                .take(3)
                .map(|tag| format!("#{tag}"))
                .collect::<Vec<_>>()
                .join(" ");
            info = info.with(body_text(tags, 11.0, 400.0, palette.sub, width - 300.0));
        }
        let platform = platform_line(package);
        if !platform.is_empty() {
            info = info.with(body_text(platform, 11.0, 400.0, palette.sub, width - 300.0));
        }
        let details = self.button(
            t!("details").into_owned(),
            Command::EditDetails(Some(package.id.clone())),
            false,
        );
        let action = self.package_action(package, status);
        View::row()
            .pad(0.0, 8.0, 0.0, 8.0)
            .gap(8.0)
            .align_center()
            .border_bottom(1.0, palette.card_border)
            .with(info)
            .with(body_text(
                status_label(status),
                12.0,
                400.0,
                palette.sub,
                110.0,
            ))
            .with(details)
            .with(action)
    }

    fn commons_view(&mut self, instance: &Instance, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let mut items: Vec<(String, String, String)> = Vec::new();
        for record in &instance.config.plugins {
            if let Some(pkg) = self.edit.package(&record.id)
                && let Some(commons_id) = &pkg.niconi_commons_id
            {
                items.push((record.id.clone(), pkg.name.clone(), commons_id.clone()));
            }
        }
        let guide = self.button(
            t!("commons_guide").into_owned(),
            Command::EditOpenCommonsGuide,
            false,
        );
        if items.is_empty() {
            return View::column()
                .gap(12.0)
                .with(View::row().with(guide))
                .with(body_text(
                    t!("commons_no_ids").into_owned(),
                    14.0,
                    400.0,
                    palette.sub,
                    width,
                ));
        }
        let copy_all = self.button(
            t!("commons_copy_all").into_owned(),
            Command::EditCopySelectedCommons,
            true,
        );
        let select_all = self.button(
            t!("select_all").into_owned(),
            Command::EditCommonsSelectAll,
            false,
        );
        let deselect_all = self.button(
            t!("deselect_all").into_owned(),
            Command::EditCommonsDeselectAll,
            false,
        );
        let mut page = View::column().gap(12.0).with(
            View::row()
                .gap(8.0)
                .align_center()
                .with(copy_all)
                .with(select_all)
                .with(deselect_all)
                .with(guide),
        );
        self.edit.commons_ids = items.iter().map(|(_, _, id)| id.clone()).collect();
        for (plugin_id, name, commons_id) in &items {
            let selected = self.edit.selected_commons.contains(commons_id);
            let (index, check) = self
                .edit
                .commons_checks
                .next_with(|| CheckboxState::new(""));
            check.is_selected = selected;
            check.options.label = Some(commons_id.clone());
            let check_view = check
                .view(self.theme, self.scale)
                .height(36.0)
                .target(WidgetId::new(Slot::EditCommons, Some(index)).tag());
            let copy = self.button(
                t!("copy").into_owned(),
                Command::EditCopyCommons(commons_id.clone()),
                false,
            );
            let open = self.button(
                t!("open").into_owned(),
                Command::EditOpenCommons(commons_id.clone()),
                false,
            );
            page = page.with(
                View::row()
                    .pad(0.0, 8.0, 0.0, 8.0)
                    .gap(8.0)
                    .align_center()
                    .border_bottom(1.0, palette.card_border)
                    .with(check_view)
                    .with(
                        View::column()
                            .grow(1.0)
                            .gap(2.0)
                            .with(body_text(
                                name.clone(),
                                14.0,
                                600.0,
                                palette.text,
                                width - 380.0,
                            ))
                            .with(body_text(
                                plugin_id.clone(),
                                12.0,
                                400.0,
                                palette.sub,
                                width - 380.0,
                            )),
                    )
                    .with(copy)
                    .with(open),
            );
        }
        page
    }

    fn json_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let sample = self.button(
            t!("insert_sample_json").into_owned(),
            Command::EditLoadSampleJson,
            false,
        );
        let submit = self.button(
            t!("register_manifest").into_owned(),
            Command::EditRegisterJson,
            true,
        );
        let lines = if self.editing.lines().is_empty() {
            hard_lines(&self.edit.json.input.text)
        } else {
            self.editing.lines().to_vec()
        };
        let input = self
            .target_widget(
                Slot::EditJson,
                self.edit.json.field_view(self.theme, self.scale, &lines),
            )
            .width(width)
            .height(220.0);
        let mut page = View::column()
            .gap(12.0)
            .with(body_text(
                t!("json_direct_register").into_owned(),
                16.0,
                600.0,
                palette.text,
                width,
            ))
            .with(body_text(
                t!("json_register_help").into_owned(),
                13.0,
                400.0,
                palette.sub,
                width,
            ))
            .with(
                View::row()
                    .gap(8.0)
                    .align_center()
                    .with(sample)
                    .with(submit),
            )
            .with(input);
        if let Some(status) = &self.edit.json_status {
            let text = match status {
                Ok(message) | Err(message) => message.clone(),
            };
            page = page.with(body_text(text, 13.0, 400.0, palette.text, width));
        }
        if !self.edit.json_log.is_empty() {
            page = page.with(body_text(
                t!("json_log_title").into_owned(),
                13.0,
                600.0,
                palette.text,
                width,
            ));
            for line in &self.edit.json_log {
                page = page.with(body_text(line.clone(), 12.0, 400.0, palette.sub, width));
            }
        }
        page
    }

    fn edit_settings_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let name = self
            .target_widget(Slot::EditName, self.edit.name.view(self.theme, self.scale))
            .width(360.0_f32.min(width))
            .height(36.0);
        let group = self
            .target_widget(
                Slot::EditGroup,
                self.edit.group.view(self.theme, self.scale),
            )
            .width(360.0_f32.min(width))
            .height(36.0);
        let save = self.button_disabled(
            t!("save").into_owned(),
            Command::EditSaveSettings,
            true,
            !self.edit.can_save(),
        );
        View::column()
            .gap(12.0)
            .with(body_text(
                t!("name").into_owned(),
                14.0,
                600.0,
                palette.text,
                width,
            ))
            .with(name)
            .with(body_text(
                t!("group").into_owned(),
                14.0,
                600.0,
                palette.text,
                width,
            ))
            .with(group)
            .with(View::row().with(save))
    }
}

/// 導入が確認待ちになる理由。
fn pending_warning(pending: &Pending) -> String {
    let browser = matches!(pending.plan, InstallPlan::OpenInBrowser(_));
    if !pending.package.deprecated {
        return if browser {
            t!("open_browser_warning").into_owned()
        } else if pending.plan.is_verified() {
            t!("notice_confirm").into_owned()
        } else {
            t!("unverified_warning").into_owned()
        };
    }
    let warning = pending.package.deprecation_message.as_ref().map_or_else(
        || t!("deprecated_install_warning").into_owned(),
        |message| t!("deprecated_install_warning_message", message = message).into_owned(),
    );
    let hint = t!("deprecated_alternate_hint");
    if browser {
        format!("{warning} {hint} {}", t!("open_browser_warning"))
    } else {
        format!("{warning} {hint}")
    }
}

fn platform_line(package: &Package) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !package.platforms.is_empty() {
        parts.push(package.platforms.join(", "));
    }
    if !package.runtimes.is_empty() {
        parts.push(package.runtimes.join(", "));
    }
    if let Some(api) = package.api_version {
        parts.push(format!("API {api}"));
    }
    parts.join(" · ")
}

impl ShellApp {
    fn detail_view(&mut self, instance: &Instance, package: &Package, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let status = status_of(instance, package);
        let back = self.button(
            t!("back_to_list").into_owned(),
            Command::EditDetails(None),
            false,
        );
        let action = self.package_action(package, status);
        let mut header = View::row()
            .gap(12.0)
            .align_center()
            .with(back)
            .with(
                View::column()
                    .grow(1.0)
                    .gap(2.0)
                    .with(body_text(
                        package.name.clone(),
                        20.0,
                        700.0,
                        palette.text,
                        width - 320.0,
                    ))
                    .with(body_text(
                        status_label(status),
                        12.0,
                        400.0,
                        palette.sub,
                        width - 320.0,
                    )),
            )
            .with(action);
        if let Some(commons_id) = &package.niconi_commons_id {
            let copy = self.button(
                format!("{} {commons_id}", t!("copy")),
                Command::EditCopyCommons(commons_id.clone()),
                false,
            );
            header = header.with(copy);
        }
        let author = self.button(
            package.author.clone(),
            Command::EditAuthor(package.author.clone()),
            false,
        );
        let mut page = View::column().gap(12.0).with(header).with(
            View::row()
                .gap(8.0)
                .align_center()
                .with(body_text(
                    format!("{}:", t!("author")),
                    13.0,
                    400.0,
                    palette.sub,
                    64.0,
                ))
                .with(author)
                .with(body_text(
                    t!("id_label", id = package.id).into_owned(),
                    13.0,
                    400.0,
                    palette.sub,
                    width - 320.0,
                )),
        );
        if package.deprecated {
            let message = package
                .deprecation_message
                .clone()
                .unwrap_or_else(|| t!("deprecated_warning").into_owned());
            page = page.with(body_text(message, 13.0, 600.0, palette.text, width));
        }
        if !package.platforms.is_empty() {
            page = page.with(body_text(
                format!("{}: {}", t!("platforms"), package.platforms.join(", ")),
                13.0,
                400.0,
                palette.sub,
                width,
            ));
        }
        if !package.runtimes.is_empty() {
            page = page.with(body_text(
                format!("{}: {}", t!("runtimes"), package.runtimes.join(", ")),
                13.0,
                400.0,
                palette.sub,
                width,
            ));
        }
        if let Some(api) = package.api_version {
            page = page.with(body_text(
                format!("{}: {api}", t!("api_version")),
                13.0,
                400.0,
                palette.sub,
                width,
            ));
        }
        if let Some(license) = self.license_view(width) {
            page = page.with(license);
        }
        if !package.screenshots.is_empty() {
            page = page.with(self.screenshot_view(package, width));
        }
        page = page.with(body_text(
            t!("package_overview").into_owned(),
            15.0,
            600.0,
            palette.text,
            width,
        ));
        for view in self.markdown_views(&package.summary, width) {
            page = page.with(view);
        }
        if !package.dependencies.is_empty() {
            page = page.with(self.dependencies_view(instance, package, width));
        }
        for view in self.relation_views(instance, package, width) {
            page = page.with(view);
        }
        if !package.licenses.is_empty() {
            let mut buttons: Vec<(String, View)> = Vec::new();
            for license in &package.licenses {
                let button = self.button(
                    license.name.clone(),
                    Command::EditLicense(Some(license.body.clone())),
                    false,
                );
                buttons.push((license.name.clone(), button));
            }
            page = page.with(body_text(
                t!("license").into_owned(),
                15.0,
                600.0,
                palette.text,
                width,
            ));
            for row in wrapped_buttons(buttons, width) {
                page = page.with(row);
            }
        }
        if let Some(changelog) = &package.changelog {
            page = page.with(body_text(
                t!("changelog").into_owned(),
                15.0,
                600.0,
                palette.text,
                width,
            ));
            let installed = instance
                .config
                .plugins
                .iter()
                .find(|record| record.id == package.id)
                .map(|record| record.version.clone());
            if let (Some(version), Status::UpdateAvailable) = (installed, status) {
                page = page.with(body_text(
                    t!("changelog_range", version = version).into_owned(),
                    13.0,
                    600.0,
                    palette.text,
                    width,
                ));
                for view in self.markdown_views(&changelog_range(changelog, &version), width) {
                    page = page.with(view);
                }
                page = page.with(body_text(
                    t!("changelog_all").into_owned(),
                    13.0,
                    600.0,
                    palette.text,
                    width,
                ));
            }
            for view in self.markdown_views(changelog, width) {
                page = page.with(view);
            }
        }
        page
    }

    fn license_view(&mut self, width: f32) -> Option<View> {
        let body = self.edit.license.clone()?;
        let palette = self.theme.palette(self.scale);
        let close = self.button(t!("close").into_owned(), Command::EditLicense(None), false);
        let mut section = View::column()
            .gap(8.0)
            .pad(0.0, 8.0, 0.0, 8.0)
            .border_bottom(1.0, palette.card_border)
            .with(
                View::row()
                    .gap(12.0)
                    .align_center()
                    .with(
                        body_text(
                            t!("license_terms").into_owned(),
                            15.0,
                            600.0,
                            palette.text,
                            width - 120.0,
                        )
                        .grow(1.0),
                    )
                    .with(close),
            );
        for line in body.lines() {
            section = section.with(body_text(line.to_owned(), 12.0, 400.0, palette.sub, width));
        }
        Some(section)
    }

    fn screenshot_view(&mut self, package: &Package, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let len = package.screenshots.len();
        let idx = self.edit.active_screenshot_idx.min(len - 1);
        let url = package.screenshots.get(idx).cloned().unwrap_or_default();
        let prev = self.button(t!("prev").into_owned(), Command::EditPrevShot, false);
        let next = self.button(t!("next").into_owned(), Command::EditNextShot, false);
        let preview = self.button(
            t!("preview").into_owned(),
            Command::EditTogglePreview,
            self.edit.preview_open,
        );
        let mut page = View::column().gap(8.0).with(
            View::row()
                .gap(12.0)
                .align_center()
                .with(body_text(
                    t!("screenshot_position", index = idx + 1, total = len).into_owned(),
                    14.0,
                    400.0,
                    palette.text,
                    160.0,
                ))
                .with(prev)
                .with(next)
                .with(preview),
        );
        let cap = if self.edit.preview_open {
            PREVIEW_HEIGHT
        } else {
            THUMBNAIL_HEIGHT
        };
        page = page.with(match self.edit.images.get(&url) {
            Some(ImageState::Ready(image)) => {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "image sides are capped at IMAGE_MAX_SIDE"
                )]
                let (iw, ih) = (image.width as f32, image.height as f32);
                let scale = (width / iw).min(cap / ih).min(1.0);
                View::row()
                    .justify_center()
                    .with(View::image(iw * scale, ih * scale))
            }
            Some(ImageState::Failed(reason)) => {
                body_text(format!("{url}\n{reason}"), 13.0, 400.0, palette.sub, width)
            }
            _ => body_text(
                t!("image_loading").into_owned(),
                13.0,
                400.0,
                palette.sub,
                width,
            ),
        });
        page
    }

    fn dependencies_view(&mut self, instance: &Instance, package: &Package, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let mut missing: Vec<&str> = Vec::new();
        let mut buttons: Vec<(String, View)> = Vec::new();
        for dep in &package.dependencies {
            let installed = instance
                .config
                .plugins
                .iter()
                .any(|record| record.id == *dep);
            let known = self.edit.package(dep).is_some();
            if !installed {
                missing.push(dep.as_str());
            }
            let state = if installed {
                t!("dep_installed")
            } else if known {
                t!("dep_missing")
            } else {
                t!("dep_not_in_catalog")
            };
            let label = format!("{dep} ({state})");
            let button = self.button_disabled(
                label.clone(),
                Command::EditDetails(Some(dep.clone())),
                installed,
                !known,
            );
            buttons.push((label, button));
        }
        let mut page = View::column().gap(8.0).with(body_text(
            t!("dependencies").into_owned(),
            15.0,
            600.0,
            palette.text,
            width,
        ));
        for row in wrapped_buttons(buttons, width) {
            page = page.with(row);
        }
        if !missing.is_empty() {
            page = page.with(body_text(
                t!("dep_missing_warning", ids = missing.join(", ")).into_owned(),
                13.0,
                400.0,
                palette.sub,
                width,
            ));
        }
        page
    }

    fn relation_views(&mut self, instance: &Instance, package: &Package, width: f32) -> Vec<View> {
        let palette = self.theme.palette(self.scale);
        let relations = &package.relations;
        let sets: [(&str, Vec<&str>); 5] = [
            (
                "relation_recommends",
                relations.recommends.iter().map(String::as_str).collect(),
            ),
            (
                "relation_conflicts",
                relations.conflicts.iter().map(String::as_str).collect(),
            ),
            (
                "relation_similar",
                relations.similar.iter().map(String::as_str).collect(),
            ),
            (
                "relation_replaces",
                relations.replaces.iter().map(String::as_str).collect(),
            ),
            (
                "relation_fork_of",
                relations.fork_of.iter().map(String::as_str).collect(),
            ),
        ];
        let mut views = Vec::new();
        for (key, ids) in sets {
            if ids.is_empty() {
                continue;
            }
            let conflicting = key == "relation_conflicts";
            let mut buttons: Vec<(String, View)> = Vec::new();
            for id in ids {
                let installed = instance.config.plugins.iter().any(|record| record.id == id);
                let known = self.edit.package(id).cloned();
                let name = known.as_ref().map_or(id, |found| found.name.as_str());
                let label = match (installed, known.is_some()) {
                    (true, _) => format!("{name} ({})", t!("dep_installed")),
                    (false, true) => name.to_owned(),
                    (false, false) => format!("{name} ({})", t!("dep_not_in_catalog")),
                };
                let button = self.button_disabled(
                    label.clone(),
                    Command::EditDetails(Some(id.to_owned())),
                    installed && !conflicting,
                    known.is_none(),
                );
                buttons.push((label, button));
            }
            let mut page = View::column().gap(8.0).with(body_text(
                t!(key).into_owned(),
                15.0,
                600.0,
                palette.text,
                width,
            ));
            for row in wrapped_buttons(buttons, width) {
                page = page.with(row);
            }
            views.push(page);
        }
        views
    }

    /// Markdown の簡略描画。装飾は落とし、リンクは段落の後ろのボタンにする。
    fn markdown_views(&mut self, markdown: &str, width: f32) -> Vec<View> {
        let palette = self.theme.palette(self.scale);
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM;
        let mut views: Vec<View> = Vec::new();
        let mut text = String::new();
        let mut links: Vec<(String, String)> = Vec::new();
        let mut link: Option<(String, String)> = None;
        let mut heading: Option<HeadingLevel> = None;
        let mut lists: Vec<Option<u64>> = Vec::new();
        let mut in_code = false;
        let mut code = String::new();
        let mut quote_kind: Option<BlockQuoteKind> = None;
        let mut in_quote = false;
        let mut quote = String::new();
        let mut table_rows: Vec<Vec<String>> = Vec::new();
        let mut table_row: Vec<String> = Vec::new();
        let mut in_table = false;

        // 段落・リスト項目などの溜まった本文を1ブロックとして出す。
        macro_rules! flush {
            () => {{
                if !text.trim().is_empty() || !links.is_empty() {
                    let body = text.trim().to_owned();
                    if !body.is_empty() {
                        views.push(body_text(body, 14.0, 400.0, palette.text, width));
                    }
                    if !links.is_empty() {
                        let mut buttons: Vec<(String, View)> = Vec::new();
                        for (label, url) in std::mem::take(&mut links) {
                            let shown = if label.trim().is_empty() {
                                url.clone()
                            } else {
                                label
                            };
                            let button =
                                self.button(shown.clone(), Command::EditOpenLink(url), false);
                            buttons.push((shown, button));
                        }
                        views.extend(wrapped_buttons(buttons, width));
                    }
                }
                text.clear();
            }};
        }

        for event in Parser::new_ext(markdown, options) {
            match event {
                MdEvent::Start(Tag::Heading { level, .. }) => {
                    flush!();
                    heading = Some(level);
                }
                MdEvent::End(TagEnd::Heading(_)) => {
                    let size = match heading.take() {
                        Some(HeadingLevel::H1) => 22.0,
                        Some(HeadingLevel::H2) => 18.0,
                        Some(HeadingLevel::H3) => 16.0,
                        _ => 14.0,
                    };
                    let body = text.trim().to_owned();
                    text.clear();
                    links.clear();
                    if !body.is_empty() {
                        views.push(body_text(body, size, 700.0, palette.text, width));
                    }
                }
                MdEvent::End(TagEnd::Paragraph) => {
                    if in_quote {
                        quote.push('\n');
                    } else if lists.is_empty() && !in_table {
                        flush!();
                    } else {
                        text.push('\n');
                    }
                }
                MdEvent::Start(Tag::CodeBlock(_)) => {
                    flush!();
                    in_code = true;
                    code.clear();
                }
                MdEvent::End(TagEnd::CodeBlock) => {
                    in_code = false;
                    for line in std::mem::take(&mut code).lines() {
                        views.push(body_text(line.to_owned(), 12.0, 400.0, palette.sub, width));
                    }
                }
                MdEvent::Start(Tag::BlockQuote(kind)) => {
                    flush!();
                    in_quote = true;
                    quote_kind = kind;
                    quote.clear();
                }
                MdEvent::End(TagEnd::BlockQuote(_)) => {
                    in_quote = false;
                    let body = std::mem::take(&mut quote);
                    let (label, rest) = alert_of(quote_kind.take(), &body);
                    if let Some(label) = label {
                        views.push(body_text(label, 13.0, 700.0, palette.text, width));
                    }
                    let rest = rest.trim().to_owned();
                    if !rest.is_empty() {
                        views.push(body_text(rest, 13.0, 400.0, palette.sub, width));
                    }
                }
                MdEvent::Start(Tag::List(start)) => {
                    flush!();
                    lists.push(start);
                }
                MdEvent::End(TagEnd::List(_)) => {
                    flush!();
                    lists.pop();
                }
                MdEvent::Start(Tag::Item) => flush!(),
                MdEvent::End(TagEnd::Item) => {
                    let body = text.trim().to_owned();
                    text.clear();
                    if !body.is_empty() || !links.is_empty() {
                        let indent = "  ".repeat(lists.len().saturating_sub(1));
                        let marker = match lists.last_mut() {
                            Some(Some(number)) => {
                                let marker = format!("{number}.");
                                *number += 1;
                                marker
                            }
                            _ => "•".to_owned(),
                        };
                        text = format!("{indent}{marker} {body}");
                        flush!();
                    }
                }
                MdEvent::TaskListMarker(checked) => {
                    text.push_str(if checked { "☑ " } else { "☐ " });
                }
                MdEvent::Start(Tag::Table(_)) => {
                    flush!();
                    in_table = true;
                    table_rows.clear();
                    table_row.clear();
                }
                MdEvent::End(TagEnd::TableHead | TagEnd::TableRow) => {
                    table_rows.push(std::mem::take(&mut table_row));
                }
                MdEvent::Start(Tag::TableRow) => table_row.clear(),
                MdEvent::Start(Tag::TableCell) => text.clear(),
                MdEvent::End(TagEnd::TableCell) => {
                    table_row.push(text.trim().to_owned());
                    text.clear();
                    links.clear();
                }
                MdEvent::End(TagEnd::Table) => {
                    in_table = false;
                    for (index, cells) in std::mem::take(&mut table_rows).into_iter().enumerate() {
                        let weight = if index == 0 { 700.0 } else { 400.0 };
                        views.push(body_text(
                            cells.join(" | "),
                            13.0,
                            weight,
                            palette.text,
                            width,
                        ));
                    }
                }
                MdEvent::Start(Tag::Link { dest_url, .. }) => {
                    link = Some((String::new(), dest_url.to_string()));
                }
                MdEvent::End(TagEnd::Link) => {
                    if let Some((label, url)) = link.take() {
                        if in_quote {
                            quote.push_str(&format!(" ({url})"));
                        } else {
                            links.push((label, url));
                        }
                    }
                }
                MdEvent::Start(Tag::Image { .. }) => {}
                MdEvent::Text(content) | MdEvent::Code(content) => {
                    if in_code {
                        code.push_str(&content);
                    } else if in_quote {
                        quote.push_str(&content);
                    } else {
                        if let Some((label, _)) = &mut link {
                            label.push_str(&content);
                        }
                        text.push_str(&content);
                    }
                }
                MdEvent::SoftBreak | MdEvent::HardBreak => {
                    if in_code {
                        code.push('\n');
                    } else if in_quote {
                        quote.push('\n');
                    } else {
                        text.push('\n');
                    }
                }
                MdEvent::Rule => {
                    flush!();
                    views.push(
                        View::row()
                            .height(1.0)
                            .width(width)
                            .fill(palette.card_border),
                    );
                }
                _ => {}
            }
        }
        flush!();
        if views.is_empty() {
            views.push(body_text(
                t!("no_description").into_owned(),
                13.0,
                400.0,
                palette.sub,
                width,
            ));
        }
        views
    }
}

/// GitHub アラートの名前と、マーカーを除いた本文。
fn alert_of(kind: Option<BlockQuoteKind>, quote: &str) -> (Option<String>, &str) {
    let trimmed = quote.trim();
    let name = |key: &str| t!(key).into_owned();
    match kind {
        Some(BlockQuoteKind::Note) => return (Some(name("alert_note")), trimmed),
        Some(BlockQuoteKind::Tip) => return (Some(name("alert_tip")), trimmed),
        Some(BlockQuoteKind::Important) => return (Some(name("alert_important")), trimmed),
        Some(BlockQuoteKind::Warning) => return (Some(name("alert_warning")), trimmed),
        Some(BlockQuoteKind::Caution) => return (Some(name("alert_caution")), trimmed),
        None => {}
    }
    for (marker, key) in [
        ("[!NOTE]", "alert_note"),
        ("[!TIP]", "alert_tip"),
        ("[!IMPORTANT]", "alert_important"),
        ("[!WARNING]", "alert_warning"),
        ("[!CAUTION]", "alert_caution"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            return (Some(name(key)), rest);
        }
    }
    (None, trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changelog_range_keeps_newer_sections() {
        let log = "# Changelog\n\n## [1.3.0] - 2024-03-01\n- c\n\n## v1.2.0\n- b\n\n## 1.0.0 (2023)\n- a\n";
        let text = changelog_range(log, "1.2.0");
        assert!(text.contains("- c"));
        assert!(!text.contains("- b"));
        assert!(changelog_range(log, "v1.0.0").contains("- b"));
        assert_eq!(changelog_range("fixed bugs", "1.0"), "fixed bugs");
    }

    #[test]
    fn alert_comes_from_kind_or_marker() {
        let (label, text) = alert_of(Some(BlockQuoteKind::Warning), " body \n");
        assert!(label.is_some());
        assert_eq!(text, "body");
        let (label, text) = alert_of(None, "[!NOTE]\nbody");
        assert!(label.is_some());
        assert_eq!(text.trim(), "body");
        assert!(alert_of(None, "just a quote").0.is_none());
    }

    #[test]
    fn json_register_without_installer_opens_in_browser() {
        let mut state = EditState::default();
        state.json.input.text =
            r#"{"id":"example.x","name":"X","summary":"s","author":"A"}"#.to_owned();
        assert!(state.register_json_package().is_ok());
        let package = state.package("example.x").expect("registered");
        assert_eq!(package.name, "X");
        assert!(matches!(package.source, PackageSource::Web(_)));
        assert_eq!(state.json_log.len(), 1);
    }

    #[test]
    fn json_register_rejects_empty_and_invalid() {
        let mut state = EditState::default();
        assert!(state.register_json_package().is_err());
        state.json.input.text = "{".to_owned();
        assert!(state.register_json_package().is_err());
        state.json.input.text = r#"{"name":"no id"}"#.to_owned();
        assert!(state.register_json_package().is_err());
    }

    #[test]
    fn status_and_query_follow_catalog() {
        let url = url::Url::parse("https://example.com").unwrap();
        let mut package = Package::simple("a.b", "Alpha", url.clone(), PackageSource::Web(url));
        package.summary = "Beta tool".to_owned();
        package.author = "Carol".to_owned();
        assert!(matches_query(&package, "beta"));
        assert!(matches_query(&package, "carol"));
        assert!(!matches_query(&package, "delta"));
        assert_eq!(
            truncated(&"x".repeat(200)).chars().count(),
            SUMMARY_CHARS + 3
        );
    }

    #[test]
    fn decode_image_reads_png() {
        // 1x1 PNG (transparent) の最小バイト列を image クレートで作って往復する。
        let mut bytes = Vec::new();
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let decoded = decode_image(&bytes).expect("decode");
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(&decoded.rgba[..4], &[255, 0, 0, 255]);
        assert!(decode_image(b"not an image").is_err());
    }
}
