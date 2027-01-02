//! 編集画面。
//!
//! 導線: 入口は一覧行の「編集」だけ。戻るは画面上部の1つだけ (詳細から
//! 一覧へ戻る操作は詳細内の1つ)。確認カード (導入・更新・非推奨) は
//! タブや詳細の状態によらず本文の先頭に1つだけ出す。commons のコピーは
//! Commons タブと詳細、ガイドは Commons タブだけに置く (一覧行には
//! commons ID の表示だけ)。カタログ再読込は検索欄の横の1つだけ
//! (読込失敗時はその代わりに同じ位置へ出す)。
//!
//! Markdown は `super::markdown` が装飾付きで描く (リンクは色付けに加え
//! ブロックの後ろのボタン列、画像は alt 文だけ)。
//! 一覧は「さらに表示」で表示上限を増やしつつ、行生成はスクロール位置から
//! 導いた可視窓 (前後1画面分の余白付き) だけに限る。画面外の行は高さだけの
//! スペーサで置き換え、カタログの分類・絞り込み結果は入力が変わるまで
//! キャッシュして毎フレームの全件処理を避ける。

use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use contixion::app::Gfx;
use contixion::icons::IconName;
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
use rust_i18n::t;

use super::{Command, Event, Screen, ShellApp, Slot, kind_icon};
use crate::deeplink::DeepLinkAction;
use crate::ops::{AppUpdates, Browsed, ConfigEntry};
use crate::strings;

const PAGE_SIZE: usize = 100;
/// 編集画面の見出し+タブ+本文余白の高さ概算。可視窓の位置決めにだけ使い、
/// 誤差は前後1画面分の余白で吸収する。
const EDIT_TOP_ESTIMATE: f32 = 128.0;
/// 行間。閲覧一覧の列 gap と一致させる。
const BROWSE_GAP: f32 = 12.0;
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

    const fn icon(self) -> IconName {
        match self {
            Self::Version => IconName::InfoCircle,
            Self::Plugins => IconName::Apps,
            Self::Browse => IconName::Search,
            Self::Commons => IconName::Copy,
            Self::JsonRegister => IconName::Code,
            Self::Settings => IconName::Settings,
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
    /// 描画のたびに借用と `&mut self` を両立させるため Rc で共有する。
    /// 数百件の deep clone を毎フレーム行わない。
    Ready(Rc<Vec<Package>>),
    Failed(String),
}

/// カタログから導くカテゴリ・タグ一覧。カタログ版が変わるまで再利用する。
struct Facets {
    rev: u64,
    categories: Vec<String>,
    tags: Vec<String>,
}

/// 絞り込み・並び替えの入力。どれか変われば再計算する。
#[derive(PartialEq, Eq)]
struct BrowseKey {
    rev: u64,
    needle: String,
    category: Option<String>,
    tags: BTreeSet<String>,
    sort: SortOrder,
    status: StatusFilter,
    hide_deprecated: bool,
    /// 導入済み (id, 版) の指紋。状態フィルタと並びに効く。
    installed: u64,
    /// 並び替えの基準日 (ユリウス日)。
    day: i32,
}

/// 絞り込み結果。`shown` はカタログ内の添字、`heights` は同じ順の行高概算。
struct BrowseCache {
    key: BrowseKey,
    shown: Vec<usize>,
    heights: Vec<f32>,
    width_bits: u32,
}

/// Commons 一覧。カタログ版か導入済みが変わるまで再利用する。
struct CommonsCache {
    rev: u64,
    installed: u64,
    items: Vec<(String, String, String)>,
}

/// 導入済みプラグインの指紋。件数はカタログより桁違いに小さい。
fn installed_fingerprint(instance: &Instance) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for record in &instance.config.plugins {
        record.id.hash(&mut hasher);
        record.version.hash(&mut hasher);
    }
    hasher.finish()
}

/// 生成する行範囲と上下スペーサ高さ。
struct RowWindow {
    range: Range<usize>,
    top: f32,
    bottom: f32,
}

/// スクロール位置から可視窓を導く。`heights` は各行の高さ、`gap` は行間、
/// `rows_top` はページ先頭から行列先頭までの概算。可視範囲の前後1画面分
/// まで生成し、`rows_top` の概算誤差と高速スクロールを吸収する。
fn row_window(heights: &[f32], gap: f32, rows_top: f32, offset: f32, viewport: f32) -> RowWindow {
    let total: f32 = heights.iter().map(|height| height + gap).sum();
    if !(viewport.is_finite() && viewport > 0.0) {
        // 初回レイアウト前は先頭ページ分だけ生成する。
        let end = heights.len().min(PAGE_SIZE);
        let shown: f32 = heights[..end].iter().map(|height| height + gap).sum();
        return RowWindow {
            range: 0..end,
            top: 0.0,
            bottom: (total - shown - gap).max(0.0),
        };
    }
    let lo = offset - rows_top - viewport;
    let hi = offset - rows_top + viewport * 2.0;
    let mut start = heights.len();
    let mut end = heights.len();
    let mut prefix = 0.0_f32;
    for (index, height) in heights.iter().enumerate() {
        let pitch = height + gap;
        if start == heights.len() && prefix + pitch > lo {
            start = index;
        }
        if prefix >= hi {
            end = index;
            break;
        }
        prefix += pitch;
    }
    if start == heights.len() {
        start = end;
    }
    let top: f32 = heights[..start].iter().map(|height| height + gap).sum();
    let shown: f32 = heights[start..end].iter().map(|height| height + gap).sum();
    RowWindow {
        range: start..end,
        top: (top - gap).max(0.0),
        bottom: (total - top - shown - gap).max(0.0),
    }
}

/// 概算文字幅から折り返し行数を数える。実測より広く取る概算なので、
/// 行高は実際以上になり、文字が次の行へ重ならない方向に倒れる。
fn text_lines(text: &str, size: f32, width: f32) -> f32 {
    (super::text_width_estimate(text, size) / width.max(1.0))
        .ceil()
        .max(1.0)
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
    /// カタログ差し替えのたびに増える版数。キャッシュ無効化の鍵。
    catalog_rev: u64,
    facets: Option<Rc<Facets>>,
    browse_cache: Option<Rc<BrowseCache>>,
    commons_cache: Option<Rc<CommonsCache>>,
    categories_expanded: bool,
    tags_expanded: bool,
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
            tabs: TabsState::new().with_orientation(TabsOrientation::Horizontal),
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
            catalog_rev: 0,
            facets: None,
            browse_cache: None,
            commons_cache: None,
            categories_expanded: false,
            tags_expanded: false,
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
            self.set_catalog(Catalog::Idle);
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

    /// カタログを差し替え、版数を進めて導出キャッシュを無効化する。
    fn set_catalog(&mut self, catalog: Catalog) {
        self.catalog = catalog;
        self.catalog_rev = self.catalog_rev.wrapping_add(1);
    }

    fn catalog_rc(&self) -> Option<Rc<Vec<Package>>> {
        match &self.catalog {
            Catalog::Ready(packages) => Some(Rc::clone(packages)),
            _ => None,
        }
    }

    /// カテゴリ・タグ一覧。カタログ版が同じ間は集計し直さない。
    fn facets(&mut self) -> Rc<Facets> {
        if let Some(facets) = &self.facets
            && facets.rev == self.catalog_rev
        {
            return Rc::clone(facets);
        }
        let (mut categories, mut tags) = (Vec::new(), Vec::new());
        if let Catalog::Ready(packages) = &self.catalog {
            for package in packages.iter() {
                categories.extend(package.categories.iter().cloned());
                tags.extend(package.tags.iter().cloned());
            }
            categories.sort_unstable();
            categories.dedup();
            tags.sort_unstable();
            tags.dedup();
        }
        let facets = Rc::new(Facets {
            rev: self.catalog_rev,
            categories,
            tags,
        });
        self.facets = Some(Rc::clone(&facets));
        facets
    }

    /// 絞り込み・並び替え結果。入力が同じ間は全件処理し直さない。
    /// 検索語の変化でだけ再計算するので、デバウンスは要らない。
    fn browse_cache(&mut self, instance: &Instance, needle: &str, width: f32) -> Rc<BrowseCache> {
        let key = BrowseKey {
            rev: self.catalog_rev,
            needle: needle.to_owned(),
            category: self.category.clone(),
            tags: self.tags.clone(),
            sort: self.sort_order,
            status: self.status_filter,
            hide_deprecated: self.hide_deprecated,
            installed: installed_fingerprint(instance),
            day: today().to_julian_day(),
        };
        if let Some(cache) = &self.browse_cache
            && cache.key == key
            && cache.width_bits == width.to_bits()
        {
            return Rc::clone(cache);
        }
        let mut shown = Vec::new();
        if let Catalog::Ready(packages) = &self.catalog {
            let mut refs: Vec<&Package> = packages
                .iter()
                .filter(|package| !self.hide_deprecated || !package.deprecated)
                .filter(|package| match self.status_filter {
                    StatusFilter::All => true,
                    StatusFilter::Installed => status_of(instance, package) != Status::NotInstalled,
                    StatusFilter::NotInstalled => {
                        status_of(instance, package) == Status::NotInstalled
                    }
                })
                .filter(|package| {
                    self.category
                        .as_ref()
                        .is_none_or(|category| package.categories.contains(category))
                })
                .filter(|package| self.tags.iter().all(|tag| package.tags.contains(tag)))
                .filter(|package| matches_query(package, needle))
                .collect();
            sort_packages(&mut refs, self.sort_order, packages, today());
            // 参照から添字へ戻す。再計算時だけの処理で、件数は数百程度。
            shown = refs
                .iter()
                .filter_map(|package| {
                    packages
                        .iter()
                        .position(|other| std::ptr::eq(other, *package))
                })
                .collect();
        }
        let heights = match &self.catalog {
            Catalog::Ready(packages) => shown
                .iter()
                .map(|&index| package_row_height(&packages[index], width))
                .collect(),
            _ => Vec::new(),
        };
        let cache = Rc::new(BrowseCache {
            key,
            shown,
            heights,
            width_bits: width.to_bits(),
        });
        self.browse_cache = Some(Rc::clone(&cache));
        cache
    }

    /// Commons 一覧。導入済み×カタログの全件照合は入力変化時だけ行う。
    fn commons_cache(&mut self, instance: &Instance) -> Rc<CommonsCache> {
        let installed = installed_fingerprint(instance);
        if let Some(cache) = &self.commons_cache
            && cache.rev == self.catalog_rev
            && cache.installed == installed
        {
            return Rc::clone(cache);
        }
        let mut items = Vec::new();
        for record in &instance.config.plugins {
            if let Some(pkg) = self.package(&record.id)
                && let Some(commons_id) = &pkg.niconi_commons_id
            {
                items.push((record.id.clone(), pkg.name.clone(), commons_id.clone()));
            }
        }
        let cache = Rc::new(CommonsCache {
            rev: self.catalog_rev,
            installed,
            items,
        });
        self.commons_cache = Some(Rc::clone(&cache));
        cache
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
                let packages = self.with_registered((**packages).clone());
                self.set_catalog(Catalog::Ready(Rc::new(packages)));
            }
            Catalog::Loading => {}
            Catalog::Idle | Catalog::Failed(_) => {
                self.set_catalog(Catalog::Ready(Rc::new(self.registered.clone())));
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

/// 一覧行の題名。行生成と行高概算で共用する。
fn package_title(package: &Package) -> String {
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
    title
}

/// 一覧行のタグ行 (先頭3件)。
fn package_tags_line(package: &Package) -> String {
    package
        .tags
        .iter()
        .take(3)
        .map(|tag| format!("#{tag}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 一覧行の高さ概算。行へ明示的に設定し、スペーサと一致させる。
/// 文字行高はフォントサイズの1.4倍 (contixion の行高定義)。
fn package_row_height(package: &Package, width: f32) -> f32 {
    let text_w = (width - 300.0).max(1.0);
    let mut blocks = vec![
        (package_title(package), 15.0),
        (truncated(&package.summary), 12.0),
    ];
    if !package.tags.is_empty() {
        blocks.push((package_tags_line(package), 11.0));
    }
    let platform = platform_line(package);
    if !platform.is_empty() {
        blocks.push((platform, 11.0));
    }
    let text: f32 = blocks
        .iter()
        .map(|(text, size)| text_lines(text, *size, text_w) * size * 1.4)
        .sum();
    // 上下余白16 + 枠線1 + ブロック間隔2。
    17.0 + text + 2.0 * (blocks.len() - 1) as f32
}

/// changelog の `installed` より新しい版の節だけ。版の節が無ければ全体。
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

impl<'d> ShellApp<'d> {
    /// 編集中インスタンスの共有コピー。一覧が差し替わるまで再利用し、
    /// 描画のたびの deep clone (プラグイン記録全体) を避ける。
    fn edit_instance_rc(&mut self) -> Option<Rc<Instance>> {
        let id = self.edit.id?;
        if let Some((rev, cached_id, instance)) = &self.edit_instance
            && *rev == self.instances_rev
            && *cached_id == id
        {
            return Some(Rc::clone(instance));
        }
        let instance = Rc::new(self.instance(id)?.clone());
        self.edit_instance = Some((self.instances_rev, id, Rc::clone(&instance)));
        Some(instance)
    }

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
            state.set_catalog(Catalog::Loading);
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
        let catalog = match result {
            Ok(packages) => Catalog::Ready(Rc::new(self.edit.with_registered(packages))),
            Err(reason) => Catalog::Failed(reason),
        };
        self.edit.set_catalog(catalog);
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

    /// 現在のスクリーンショットを GPU の画像へ反映する。`tick` で呼ぶ。
    pub(super) fn sync_screenshot(&mut self, mut gfx: Option<&mut Gfx<'d>>) {
        let desired = (self.screen == Screen::Edit)
            .then(|| self.edit.current_screenshot())
            .flatten();
        if desired == self.shot_url {
            return;
        }
        let Some(url) = desired else {
            if gfx
                .as_deref_mut()
                .is_none_or(|gfx| gfx.set_image(None).is_ok())
            {
                self.shot_texture = None;
                self.shot_url = None;
            }
            return;
        };
        let Some(ImageState::Ready(image)) = self.edit.images.get(&url) else {
            // 取得中・失敗。表示中の画像を消して、取得完了後に載せ直す。
            if self.shot_url.is_some()
                && gfx
                    .as_deref_mut()
                    .is_none_or(|gfx| gfx.set_image(None).is_ok())
            {
                self.shot_texture = None;
                self.shot_url = None;
            }
            return;
        };
        // RGBA 全体の clone はしない。借用は書き込みまでで終わる。
        let Some(gfx) = gfx else {
            return;
        };
        let (Some(width), Some(height)) =
            (NonZeroU32::new(image.width), NonZeroU32::new(image.height))
        else {
            self.shot_url = Some(url);
            return;
        };
        let (device, queue) = gfx.gpu();
        let texture = device.create_texture(
            ngpu::api::device::SlotPolicy::Wait,
            &ngpu::api::resource::TextureDesc {
                label: Some("screenshot"),
                extent: ngpu::api::resource::Extent2D::new(width, height),
                kind: ngpu::api::resource::InterpolatedKind {
                    format: ngpu::api::resource::SampledFormat::Rgba8Unorm,
                },
                flags: ngpu::api::resource::TextureFlags::COPY_DST,
                mip_levels: ngpu::api::resource::MipLevels::ONE,
            },
        );
        let Ok(texture) = texture else {
            self.shot_url = Some(url);
            return;
        };
        let texture = texture.erase_kind();
        let written = queue.write_texture_sync(
            &texture,
            &image.rgba,
            &ngpu::api::resource::TextureDataLayout {
                mip_level: 0,
                x: 0,
                y: 0,
                width: image.width,
                height: image.height,
            },
        );
        if written.is_err() || gfx.set_image(Some(&texture)).is_err() {
            self.shot_url = Some(url);
            return;
        }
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
                        self.edit.set_catalog(Catalog::Loading);
                        self.load_catalog(false);
                    }
                }
            }
            Command::EditReloadCatalog => {
                self.edit.set_catalog(Catalog::Loading);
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
                    Catalog::Ready(packages) => (**packages).clone(),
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
            Command::EditToggleCategories => {
                self.edit.categories_expanded = !self.edit.categories_expanded;
            }
            Command::EditToggleTags => {
                self.edit.tags_expanded = !self.edit.tags_expanded;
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
        // 全角ラベルは1文字で約15px。8px/文字では行が溢れて重なる。
        let estimate = super::text_width_estimate(&label, 14.0) + 48.0;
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

impl ShellApp<'_> {
    pub(super) fn edit_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        // 検索文字列の変化で表示件数を戻す。
        if self.edit.search.input.text != self.edit.last_search {
            self.edit
                .last_search
                .clone_from(&self.edit.search.input.text);
            self.edit.browse_limit = PAGE_SIZE;
        }
        let Some(instance) = self.edit_instance_rc() else {
            let back = self.icon_button(
                t!("back").into_owned(),
                IconName::ChevronLeft,
                Command::Back,
            );
            let page = View::column().width(width).stretch().with(
                View::row()
                    .pad(24.0, 16.0, 24.0, 8.0)
                    .gap(14.0)
                    .align_center()
                    .with(back)
                    .with(View::text(t!("edit").into_owned(), 20.0, 700.0, palette.text).grow(1.0)),
            );
            return self
                .with_notice(page)
                .with(View::column().pad(24.0, 16.0, 24.0, 0.0).with(View::text(
                    t!("no_instances").into_owned(),
                    14.0,
                    400.0,
                    palette.sub,
                )));
        };
        let back = self.icon_button(
            t!("back").into_owned(),
            IconName::ChevronLeft,
            Command::Back,
        );
        // 見出しは一覧行と同じ形 (種別アイコン + 名前 + 補助文)。
        // 名前と種別が同じときは種別を繰り返さない。
        let config = &instance.config;
        let kind = strings::kind_label(config.kind);
        let mut meta = if config.name == kind {
            config.app_version.clone()
        } else {
            format!("{kind} · {}", config.app_version)
        };
        if let Some(group) = &config.group {
            meta = format!("{group} · {meta}");
        }
        let accent = self.accent();
        let header = View::row()
            .pad(24.0, 16.0, 24.0, 8.0)
            .gap(14.0)
            .align_center()
            .with(back)
            .with(
                View::row()
                    .size(40.0, 40.0)
                    .radius(10.0)
                    .fill(self.accent_tint())
                    .align_center()
                    .justify_center()
                    .with(View::icon(kind_icon(config.kind), 20.0, accent)),
            )
            .with(
                View::column()
                    .grow(1.0)
                    .gap(2.0)
                    .with(View::text(config.name.clone(), 20.0, 700.0, palette.text))
                    .with(View::text(meta, 13.0, 400.0, palette.sub)),
            );
        let mut page = View::column().width(width).stretch().with(header);
        page = self.with_notice(page);
        let content_w = (width - 48.0).max(200.0);
        if let Some(dialog) = self.deprecated_view(width) {
            page = page.with(dialog);
        }
        if let Some(preview) = self.update_preview_view(width) {
            page = page.with(preview);
        }
        if let Some(pending) = self.pending_view(width) {
            page = page.with(pending);
        }
        // 詳細表示中はタブを出さない (選択中タブと中身が食い違うため)。
        // Package は clone せず、カタログ共有コピー内の添字で指す。
        let viewing = self.edit.viewing_package_id.as_deref().and_then(|id| {
            let catalog = self.edit.catalog_rc()?;
            let index = catalog.iter().position(|package| package.id == id)?;
            Some((catalog, index))
        });
        if viewing.is_none() {
            self.edit.tabs.items = Tab::ALL
                .iter()
                .map(|tab| TabItem::new(tab.label()))
                .collect();
            self.edit.tabs.selected_index = self.edit.tab.index();
            let tabs = self
                .target_widget(Slot::EditTabs, self.edit.tabs.view(self.theme, self.scale))
                .width(content_w);
            page = page.with(View::column().pad(24.0, 4.0, 24.0, 0.0).with(tabs));
        }
        let content = match viewing {
            Some((catalog, index)) => self.detail_view(&instance, &catalog[index], content_w),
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
            View::column()
                .pad(24.0, 16.0, 24.0, 16.0)
                .with(content.width(content_w).stretch()),
        )
    }

    /// タブ本文の見出し。アイコン + 題名、操作は右端に揃える
    /// (設定画面の行と同じ配置)。
    fn tab_heading(&self, tab: Tab, title: String, actions: Vec<View>) -> View {
        let palette = self.theme.palette(self.scale);
        let mut row = View::row()
            .gap(10.0)
            .align_center()
            .with(View::icon(tab.icon(), 18.0, palette.sub))
            .with(View::text(title, 16.0, 600.0, palette.text).grow(1.0));
        for action in actions {
            row = row.with(action);
        }
        row
    }

    /// 詳細内の節見出し。
    fn section_heading(&self, icon: IconName, title: String) -> View {
        let palette = self.theme.palette(self.scale);
        View::row()
            .pad(0.0, 12.0, 0.0, 0.0)
            .gap(10.0)
            .align_center()
            .with(View::icon(icon, 18.0, palette.sub))
            .with(View::text(title, 15.0, 600.0, palette.text))
    }

    /// 空状態。アイコン + 一文だけを置く。
    fn empty_state(&self, icon: IconName, text: String) -> View {
        let palette = self.theme.palette(self.scale);
        View::row()
            .pad(0.0, 24.0, 0.0, 24.0)
            .gap(10.0)
            .align_center()
            .with(View::icon(icon, 20.0, palette.sub))
            .with(View::text(text, 14.0, 400.0, palette.sub))
    }

    fn dialog_section(&self, title: String, rows: Vec<View>, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let mut section = View::column()
            .stretch()
            .pad(24.0, 12.0, 24.0, 12.0)
            .gap(8.0)
            .border_bottom(1.0, palette.card_border)
            .with(
                View::row()
                    .gap(10.0)
                    .align_center()
                    .with(View::icon(IconName::AlertTriangle, 18.0, palette.sub))
                    .with(body_text(title, 15.0, 600.0, palette.text, width - 28.0)),
            );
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
            let remove = self.icon_button(
                t!("delete").into_owned(),
                IconName::Delete,
                Command::EditRemoveDeprecated(plugin.id.clone()),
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
        let close = self.icon_button_primary(
            t!("close").into_owned(),
            IconName::Close,
            Command::EditCloseDeprecated,
        );
        let suppress = self.button(
            t!("deprecated_dialog_suppress").into_owned(),
            Command::EditSuppressDeprecated,
            false,
        );
        rows.push(
            View::row()
                .gap(8.0)
                .align_center()
                .justify_end()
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
        let confirm = self.icon_button_primary(
            t!("update_now").into_owned(),
            IconName::Download,
            Command::EditConfirmUpdateAll,
        );
        let cancel = self.icon_button(
            t!("cancel").into_owned(),
            IconName::Close,
            Command::EditCancelUpdateAll,
        );
        rows.push(
            View::row()
                .gap(8.0)
                .align_center()
                .justify_end()
                .with(cancel)
                .with(confirm),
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
        let confirm = self.icon_button_primary(
            t!("continue").into_owned(),
            IconName::ChevronRight,
            Command::EditConfirmPending,
        );
        let cancel = self.icon_button(
            t!("cancel").into_owned(),
            IconName::Close,
            Command::EditCancelPending,
        );
        rows.push(
            View::row()
                .gap(8.0)
                .align_center()
                .justify_end()
                .with(cancel)
                .with(confirm),
        );
        let _ = palette;
        Some(self.dialog_section(title, rows, width))
    }

    fn version_view(&mut self, instance: &Instance, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let config = &instance.config;
        // 設定画面と同じ 1行1項目 (アイコン + ラベル + 右端の値)。
        let mut rows: Vec<(IconName, String, String)> = vec![(
            kind_icon(config.kind),
            t!("kind").into_owned(),
            strings::kind_label(config.kind).to_owned(),
        )];
        if config.kind == Kind::Ymm4 {
            rows.push((
                IconName::Apps,
                t!("edition").into_owned(),
                strings::edition_label(config.edition).into_owned(),
            ));
        }
        rows.push((
            IconName::Tag,
            t!("version").into_owned(),
            config.app_version.clone(),
        ));
        if let Some(addon) = &config.addon_version {
            rows.push((
                IconName::Tag,
                t!("addon_version").into_owned(),
                addon.clone(),
            ));
        }
        rows.push((
            IconName::Folder,
            t!("group").into_owned(),
            config
                .group
                .clone()
                .unwrap_or_else(|| t!("ungrouped").into_owned()),
        ));
        rows.push((
            IconName::Apps,
            t!("plugins").into_owned(),
            t!("items_count", count = config.plugins.len()).into_owned(),
        ));
        let update = self.icon_button_primary(
            t!("update_all").into_owned(),
            IconName::Download,
            Command::EditRequestUpdateAll,
        );
        let mut page = View::column().stretch().with(self.tab_heading(
            Tab::Version,
            Tab::Version.label(),
            vec![update],
        ));
        for (icon, label, value) in rows {
            page = page.with(
                View::row()
                    .pad(0.0, 12.0, 0.0, 12.0)
                    .gap(12.0)
                    .align_center()
                    .border_bottom(1.0, palette.card_border)
                    .with(View::icon(icon, 18.0, palette.sub))
                    .with(View::text(label, 14.0, 600.0, palette.text).grow(1.0))
                    .with(body_text(value, 14.0, 400.0, palette.sub, width / 2.0)),
            );
        }
        page
    }

    fn plugins_view(&mut self, instance: &Instance, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let scan = self.icon_button(
            t!("scan_manual").into_owned(),
            IconName::Search,
            Command::EditScan,
        );
        let export = self.icon_button(
            t!("export_config").into_owned(),
            IconName::Export,
            Command::EditExportConfig,
        );
        let import = self.icon_button(
            t!("import_config").into_owned(),
            IconName::Import,
            Command::EditImportConfig,
        );
        let title = format!(
            "{} {}",
            Tab::Plugins.label(),
            t!("items_count", count = instance.config.plugins.len())
        );
        let mut page = View::column().stretch().with(self.tab_heading(
            Tab::Plugins,
            title,
            vec![scan, export, import],
        ));
        if instance.config.plugins.is_empty() {
            return page.with(self.empty_state(IconName::Apps, t!("no_plugins").into_owned()));
        }
        // 可視窓だけ行生成する。行高は題名・補助文の折り返し概算。
        let text_w = (width - 260.0).max(1.0);
        let heights: Vec<f32> = instance
            .config
            .plugins
            .iter()
            .map(|record| {
                let title_w = super::text_width_estimate(&record.id, 14.0)
                    + if record.paused { 120.0 } else { 0.0 };
                let meta_w = super::text_width_estimate(&record.version, 12.0) + 96.0;
                21.0 + (title_w / text_w).ceil().max(1.0) * 14.0 * 1.4
                    + (meta_w / text_w).ceil().max(1.0) * 12.0 * 1.4
            })
            .collect();
        let window = row_window(
            &heights,
            0.0,
            EDIT_TOP_ESTIMATE + 40.0,
            self.scroll.offset[1],
            self.scroll.viewport[1],
        );
        if window.top > 0.0 {
            page = page.with(View::boxed().height(window.top));
        }
        for (record, height) in instance.config.plugins[window.range.clone()]
            .iter()
            .zip(&heights[window.range.clone()])
        {
            let mut title = record.id.clone();
            if record.paused {
                title.push_str(&format!(" ({})", t!("paused")));
            }
            let meta = format!(
                "{} · {}: {}",
                record.version,
                t!("files"),
                record.files.len()
            );
            let pause = if record.paused {
                self.icon_button(
                    t!("resume_update").into_owned(),
                    IconName::Play,
                    Command::EditTogglePause(record.id.clone(), false),
                )
            } else {
                self.icon_button(
                    t!("pause_update").into_owned(),
                    IconName::Pause,
                    Command::EditTogglePause(record.id.clone(), true),
                )
            };
            let remove = self.icon_button(
                t!("delete").into_owned(),
                IconName::Delete,
                Command::EditRemove(record.id.clone()),
            );
            page = page.with(
                View::row()
                    .height(*height)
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
        if window.bottom > 0.0 {
            page = page.with(View::boxed().height(window.bottom));
        }
        page
    }

    fn browse_view(&mut self, instance: &Instance, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        if !has_catalog(self.edit.kind) {
            return self.empty_state(IconName::Search, t!("no_catalog").into_owned());
        }
        let packages = match &self.edit.catalog {
            Catalog::Idle | Catalog::Loading => {
                return self.empty_state(IconName::Clock, t!("loading").into_owned());
            }
            Catalog::Failed(reason) => {
                let reason = reason.clone();
                let reload = self.icon_button(
                    t!("reload").into_owned(),
                    IconName::Refresh,
                    Command::EditReloadCatalog,
                );
                return View::column().stretch().with(
                    View::row()
                        .gap(10.0)
                        .align_center()
                        .with(View::icon(IconName::AlertTriangle, 18.0, palette.sub))
                        .with(
                            body_text(
                                format!("{}: {reason}", t!("load_failed")),
                                13.0,
                                400.0,
                                palette.sub,
                                width - 96.0,
                            )
                            .grow(1.0),
                        )
                        .with(reload),
                );
            }
            Catalog::Ready(packages) => Rc::clone(packages),
        };
        let facets = self.edit.facets();
        let needle = self.edit.search.input.text.trim().to_lowercase();
        let cache = self.edit.browse_cache(instance, &needle, width);

        let search = self
            .target_widget(
                Slot::EditSearch,
                self.edit.search.view(self.theme, self.scale),
            )
            .width((width - 56.0).max(160.0))
            .height(36.0);
        let refresh = self.icon_button(
            t!("refresh").into_owned(),
            IconName::Refresh,
            Command::EditReloadCatalog,
        );
        let mut page = View::column().gap(BROWSE_GAP).with(
            View::row()
                .gap(8.0)
                .align_center()
                .with(search)
                .with(refresh),
        );
        let (filter, filter_h) = self.filter_bar(width);
        let selected_category: Vec<String> = self.edit.category.iter().cloned().collect();
        let (categories, categories_h) = self.facet_bar(
            &facets.categories,
            false,
            &selected_category,
            self.edit.categories_expanded,
            width,
        );
        let selected_tags: Vec<String> = self.edit.tags.iter().cloned().collect();
        let (tags, tags_h) = self.facet_bar(
            &facets.tags,
            true,
            &selected_tags,
            self.edit.tags_expanded,
            width,
        );
        page = page.with(filter).with(categories).with(tags);
        page = page.with(body_text(
            t!("items_count", count = cache.shown.len()).into_owned(),
            13.0,
            400.0,
            palette.sub,
            width,
        ));
        if cache.shown.is_empty() {
            return page.with(self.empty_state(IconName::Search, t!("no_match").into_owned()));
        }
        let total = cache.shown.len();
        let limit = self.edit.browse_limit.min(total);
        // 行列先頭までの概算: 検索行36 + 各バー + 件数行 + 列間隔。
        let rows_top = EDIT_TOP_ESTIMATE
            + 36.0
            + filter_h
            + categories_h
            + tags_h
            + 13.0 * 1.4
            + BROWSE_GAP * 5.0;
        let window = row_window(
            &cache.heights[..limit],
            BROWSE_GAP,
            rows_top,
            self.scroll.offset[1],
            self.scroll.viewport[1],
        );
        if window.top > 0.0 {
            page = page.with(View::boxed().height(window.top));
        }
        for &index in &cache.shown[window.range.clone()] {
            let package = &packages[index];
            page = page.with(self.package_row(instance, package, width));
        }
        if window.bottom > 0.0 {
            page = page.with(View::boxed().height(window.bottom));
        }
        if limit < total {
            let more = self.icon_button(
                t!("show_more").into_owned(),
                IconName::ChevronDown,
                Command::EditShowMore,
            );
            page = page.with(
                View::row()
                    .pad(0.0, 12.0, 0.0, 0.0)
                    .gap(8.0)
                    .align_center()
                    .justify_center()
                    .with(more)
                    .with(View::text(
                        format!("{limit} / {total}"),
                        13.0,
                        400.0,
                        palette.sub,
                    )),
            );
        }
        page
    }

    fn filter_bar(&mut self, width: f32) -> (View, f32) {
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
        let rows = wrapped_buttons(buttons, width);
        let height = rows.len() as f32 * 36.0 + rows.len() as f32 * 8.0 + 36.0;
        let mut page = View::column().gap(8.0);
        for row in rows {
            page = page.with(row);
        }
        (page.with(View::row().align_center().with(check)), height)
    }

    /// カテゴリ/タグのボタン列。既定は幅に収まる1行分だけ生成し、
    /// 選択中のものは折り畳み時も常に出す。全件は展開ボタンで開く。
    /// 上限は表示幅から導く (根拠の無い件数上限は置かない)。
    fn facet_bar(
        &mut self,
        items: &[String],
        tag: bool,
        selected: &[String],
        expanded: bool,
        width: f32,
    ) -> (View, f32) {
        if items.is_empty() {
            return (View::column().gap(8.0), 0.0);
        }
        let label_of = |item: &str| {
            if tag {
                format!("#{item}")
            } else {
                item.to_owned()
            }
        };
        let all_label = label_of(&t!("all_categories"));
        // 展開ボタンの幅を除いた1行分が既定の表示範囲。
        let fit_width = (width - 48.0).max(0.0);
        let mut used = super::text_width_estimate(&all_label, 14.0) + 48.0;
        let mut fits_all = true;
        let mut visible: Vec<bool> = Vec::with_capacity(items.len());
        for item in items {
            let estimate = super::text_width_estimate(&label_of(item), 14.0) + 48.0;
            // 1行分は先頭からの連続範囲。収まらなくなったら以降は畳む
            // (選択中だけは常に出す)。
            let fits = fits_all && used + 8.0 + estimate <= fit_width;
            if !fits {
                fits_all = false;
            }
            visible.push(expanded || fits || selected.iter().any(|s| s == item));
            if fits {
                used += 8.0 + estimate;
            }
        }
        let mut buttons: Vec<(String, View)> = Vec::new();
        let all_command = if tag {
            Command::EditTagsClear
        } else {
            Command::EditCategory(None)
        };
        let button = self.button(all_label.clone(), all_command, selected.is_empty());
        buttons.push((all_label, button));
        for (item, show) in items.iter().zip(visible) {
            if !show {
                continue;
            }
            let label = label_of(item);
            let command = if tag {
                Command::EditTag(item.clone())
            } else {
                Command::EditCategory(Some(item.clone()))
            };
            let button = self.button(label.clone(), command, selected.iter().any(|s| s == item));
            buttons.push((label, button));
        }
        if !fits_all {
            let (label, icon) = if expanded {
                (t!("show_less").into_owned(), IconName::ChevronUp)
            } else {
                (t!("show_more").into_owned(), IconName::ChevronDown)
            };
            let toggle = self.icon_button(
                label,
                icon,
                if tag {
                    Command::EditToggleTags
                } else {
                    Command::EditToggleCategories
                },
            );
            buttons.push((String::new(), toggle));
        }
        let rows = wrapped_buttons(buttons, width);
        let height = if rows.is_empty() {
            0.0
        } else {
            rows.len() as f32 * 36.0 + (rows.len() - 1) as f32 * 8.0
        };
        let mut page = View::column().gap(8.0);
        for row in rows {
            page = page.with(row);
        }
        (page, height)
    }

    fn package_action(&mut self, package: &Package, status: Status) -> View {
        match (&package.source, status) {
            (PackageSource::Web(_), _) => self.icon_button_primary(
                t!("open_in_browser").into_owned(),
                IconName::OpenIn,
                Command::EditOpen(package.id.clone()),
            ),
            (_, Status::NotInstalled) => self.icon_button_primary(
                t!("install").into_owned(),
                IconName::Download,
                Command::EditInstall(package.id.clone()),
            ),
            (_, Status::UpdateAvailable) => self.icon_button_primary(
                t!("update").into_owned(),
                IconName::Download,
                Command::EditInstall(package.id.clone()),
            ),
            (_, Status::Installed) => self.icon_button_disabled(
                t!("installed").into_owned(),
                IconName::Checkmark,
                Command::EditDetails(Some(package.id.clone())),
                false,
                true,
            ),
        }
    }

    fn package_row(&mut self, instance: &Instance, package: &Package, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let status = status_of(instance, package);
        let mut info = View::column()
            .grow(1.0)
            .gap(2.0)
            .with(body_text(
                package_title(package),
                15.0,
                600.0,
                palette.text,
                width - 300.0,
            ))
            .with(body_text(
                truncated(&package.summary),
                12.0,
                400.0,
                palette.sub,
                width - 300.0,
            ));
        if !package.tags.is_empty() {
            info = info.with(body_text(
                package_tags_line(package),
                11.0,
                400.0,
                palette.sub,
                width - 300.0,
            ));
        }
        let platform = platform_line(package);
        if !platform.is_empty() {
            info = info.with(body_text(platform, 11.0, 400.0, palette.sub, width - 300.0));
        }
        let details = self.icon_button(
            t!("details").into_owned(),
            IconName::InfoCircle,
            Command::EditDetails(Some(package.id.clone())),
        );
        let action = self.package_action(package, status);
        View::row()
            .height(package_row_height(package, width))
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
        let cache = self.edit.commons_cache(instance);
        let items = &cache.items;
        let guide = self.icon_button(
            t!("commons_guide").into_owned(),
            IconName::HelpCircle,
            Command::EditOpenCommonsGuide,
        );
        if items.is_empty() {
            return View::column()
                .stretch()
                .with(self.tab_heading(Tab::Commons, Tab::Commons.label(), vec![guide]))
                .with(self.empty_state(IconName::Copy, t!("commons_no_ids").into_owned()));
        }
        let copy_all = self.icon_button_primary(
            t!("commons_copy_all").into_owned(),
            IconName::Copy,
            Command::EditCopySelectedCommons,
        );
        let select_all = self.icon_button(
            t!("select_all").into_owned(),
            IconName::SelectAllItems,
            Command::EditCommonsSelectAll,
        );
        let deselect_all = self.icon_button(
            t!("deselect_all").into_owned(),
            IconName::SelectNone,
            Command::EditCommonsDeselectAll,
        );
        let mut page = View::column().stretch().with(self.tab_heading(
            Tab::Commons,
            Tab::Commons.label(),
            vec![select_all, deselect_all, guide, copy_all],
        ));
        // 可視窓だけ行生成する。チェック欄の番号は生成した行の順に対応させる。
        let text_w = (width - 380.0).max(1.0);
        let heights: Vec<f32> = items
            .iter()
            .map(|(plugin_id, name, _)| {
                21.0 + text_lines(name, 14.0, text_w) * 14.0 * 1.4
                    + text_lines(plugin_id, 12.0, text_w) * 12.0 * 1.4
            })
            .collect();
        let window = row_window(
            &heights,
            0.0,
            EDIT_TOP_ESTIMATE + 40.0,
            self.scroll.offset[1],
            self.scroll.viewport[1],
        );
        if window.top > 0.0 {
            page = page.with(View::boxed().height(window.top));
        }
        self.edit.commons_ids = items[window.range.clone()]
            .iter()
            .map(|(_, _, id)| id.clone())
            .collect();
        for ((plugin_id, name, commons_id), height) in items[window.range.clone()]
            .iter()
            .zip(&heights[window.range.clone()])
        {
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
            let copy = self.icon_button(
                t!("copy").into_owned(),
                IconName::Copy,
                Command::EditCopyCommons(commons_id.clone()),
            );
            let open = self.icon_button(
                t!("open").into_owned(),
                IconName::OpenIn,
                Command::EditOpenCommons(commons_id.clone()),
            );
            page = page.with(
                View::row()
                    .height(*height)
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
        if window.bottom > 0.0 {
            page = page.with(View::boxed().height(window.bottom));
        }
        page
    }

    fn json_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let sample = self.icon_button(
            t!("insert_sample_json").into_owned(),
            IconName::Code,
            Command::EditLoadSampleJson,
        );
        let submit = self.icon_button_primary(
            t!("register_manifest").into_owned(),
            IconName::Add,
            Command::EditRegisterJson,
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
            .stretch()
            .gap(12.0)
            .with(self.tab_heading(
                Tab::JsonRegister,
                Tab::JsonRegister.label(),
                vec![sample, submit],
            ))
            .with(body_text(
                t!("json_register_help").into_owned(),
                13.0,
                400.0,
                palette.sub,
                width,
            ))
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
        let save = self.icon_button_disabled(
            t!("save").into_owned(),
            IconName::SaveFloppy,
            Command::EditSaveSettings,
            true,
            !self.edit.can_save(),
        );
        // 設定画面と同じ 1行1項目。保存は見出しの右端。
        let row = |icon: IconName, label: String, control: View| {
            View::row()
                .pad(0.0, 12.0, 0.0, 12.0)
                .gap(12.0)
                .align_center()
                .border_bottom(1.0, palette.card_border)
                .with(View::icon(icon, 18.0, palette.sub))
                .with(View::text(label, 14.0, 600.0, palette.text).grow(1.0))
                .with(control)
        };
        View::column()
            .stretch()
            .with(self.tab_heading(Tab::Settings, Tab::Settings.label(), vec![save]))
            .with(row(IconName::Edit, t!("name").into_owned(), name))
            .with(row(IconName::Folder, t!("group").into_owned(), group))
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

impl ShellApp<'_> {
    fn detail_view(&mut self, instance: &Instance, package: &Package, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let status = status_of(instance, package);
        let back = self.icon_button(
            t!("back_to_list").into_owned(),
            IconName::ChevronLeft,
            Command::EditDetails(None),
        );
        let action = self.package_action(package, status);
        let mut header = View::row().gap(12.0).align_center().with(back).with(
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
        );
        if let Some(commons_id) = &package.niconi_commons_id {
            let copy = self.icon_button(
                format!("{} {commons_id}", t!("copy")),
                IconName::Copy,
                Command::EditCopyCommons(commons_id.clone()),
            );
            header = header.with(copy);
        }
        // 主操作は右端。
        header = header.with(action);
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
        page = page
            .with(self.section_heading(IconName::InfoCircle, t!("package_overview").into_owned()));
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
            page =
                page.with(self.section_heading(IconName::InfoCircle, t!("license").into_owned()));
            for row in wrapped_buttons(buttons, width) {
                page = page.with(row);
            }
        }
        if let Some(changelog) = &package.changelog {
            page = page.with(self.section_heading(IconName::Clock, t!("changelog").into_owned()));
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
        let close = self.icon_button(
            t!("close").into_owned(),
            IconName::Close,
            Command::EditLicense(None),
        );
        let mut section = View::column()
            .stretch()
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
        let prev = self.icon_button(
            t!("prev").into_owned(),
            IconName::ChevronLeft,
            Command::EditPrevShot,
        );
        let next = self.icon_button(
            t!("next").into_owned(),
            IconName::ChevronRight,
            Command::EditNextShot,
        );
        let preview = self.icon_button_disabled(
            t!("preview").into_owned(),
            IconName::Preview,
            Command::EditTogglePreview,
            self.edit.preview_open,
            false,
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

    /// Markdown の装飾描画。リンクは色付けに加えボタン列でも開ける。
    fn markdown_views(&mut self, markdown: &str, width: f32) -> Vec<View> {
        let palette = self.theme.palette(self.scale);
        let accent = contixion::widgets::LinkState::new("", "")
            .with_variant(contixion::widgets::LinkVariant::Primary)
            .text_color(self.theme, self.scale);
        super::markdown::views(
            markdown,
            super::markdown::Colors { palette, accent },
            width,
            &mut |links| {
                let mut buttons: Vec<(String, View)> = Vec::new();
                for (label, url) in links {
                    let shown = if label.trim().is_empty() {
                        url.clone()
                    } else {
                        label
                    };
                    let button = self.button(shown.clone(), Command::EditOpenLink(url), false);
                    buttons.push((shown, button));
                }
                wrapped_buttons(buttons, width)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_window_covers_visible_rows_with_spacers() {
        let heights = vec![100.0; 100];
        // 行列先頭400、表示高800、スクロール2400: 可視は行20..28。
        let window = row_window(&heights, 0.0, 400.0, 2400.0, 800.0);
        assert!(window.range.start <= 20 && window.range.end >= 28);
        // 前後1画面分を加えても全件生成にはならない。
        assert!(window.range.len() <= 28);
        assert_eq!(window.top, window.range.start as f32 * 100.0);
        assert_eq!(window.bottom, (100 - window.range.end) as f32 * 100.0);
        // 先頭では先頭から、末尾では末尾まで生成する。
        assert_eq!(row_window(&heights, 0.0, 400.0, 0.0, 800.0).range.start, 0);
        assert_eq!(
            row_window(&heights, 0.0, 400.0, 10_400.0, 800.0).range.end,
            100
        );
        // 表示高が不明な初回は先頭ページ分だけ。
        assert_eq!(row_window(&heights, 0.0, 400.0, 0.0, 0.0).range, 0..100);
        assert_eq!(
            row_window(&vec![100.0; 300], 0.0, 400.0, 0.0, 0.0).range,
            0..PAGE_SIZE
        );
    }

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
