//! 新規作成画面。
//!
//! 導線: 入口は SideNav「新規作成」と一覧の「追加」の2つだが、どちらも
//! この画面への遷移のみで、作成・取り込みの実行経路は画面下部の主操作
//! 1つだけ。種別はアイコン付きカード、入力は1列に並べる。

use std::path::PathBuf;

use contixion::icons::IconName;
use contixion::widget::Widgets;
use contixion::widgets::view::View;
use contixion::widgets::{CheckboxState, TextFieldState};
use launcher_core::{AppSelection, AppVersion, Arch, Bundle, Edition, Host, Kind};
use launcher_providers::{Versions, has_provider};
use rust_i18n::t;

use super::{Command, Event, Screen, ShellApp, Slot, kind_icon};
use crate::ops::{ConfigEntry, CreateRequest, ImportRequest, RestoreReport};
use crate::strings;

/// 種別の並び。
const KINDS: [Kind; 9] = [
    Kind::Ymm4,
    Kind::Aviutl,
    Kind::Aviutl2,
    Kind::Neoutl,
    Kind::Freya,
    Kind::Macutl,
    Kind::Zerium,
    Kind::Svvm,
    Kind::Beutl,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Availability {
    Available,
    UnsupportedHost,
    NoProvider,
}

fn availability(kind: Kind, host: Host) -> Availability {
    if !kind.supported_on(host) {
        Availability::UnsupportedHost
    } else if !has_provider(kind) {
        Availability::NoProvider
    } else {
        Availability::Available
    }
}

enum Load {
    /// まだ取得していない。画面を開いたときに取得を始める。
    Idle,
    Loading,
    Ready,
    Failed(String),
}

pub(super) struct NewInstanceState {
    pub(super) name: TextFieldState,
    pub(super) group: TextFieldState,
    pub(super) app_image: CheckboxState,
    pub(super) recommended: CheckboxState,
    kind: Kind,
    edition: Edition,
    /// 選択肢は導入可能な版だけ。添字が選択を指す。
    choices: Vec<AppVersion>,
    selected: Option<usize>,
    addon_choices: Vec<AppVersion>,
    addon_selected: Option<usize>,
    /// 取得した全版。取り込みの版判定と絞り込み直しに使う。
    versions: Vec<AppVersion>,
    addon_versions: Vec<AppVersion>,
    /// 既存フォルダ。`Some` のとき主操作は取り込みになる。
    source: Option<PathBuf>,
    load: Load,
}

impl NewInstanceState {
    pub(super) fn new(host: Host) -> Self {
        let kind = KINDS
            .into_iter()
            .find(|kind| availability(*kind, host) == Availability::Available)
            .unwrap_or(Kind::Neoutl);
        Self {
            name: TextFieldState::new("").with_label(t!("name").into_owned()),
            group: TextFieldState::new("")
                .with_label(t!("group").into_owned())
                .with_placeholder(t!("group_hint").into_owned()),
            // 既定: AppImage 有効・推奨プラグイン有効。
            app_image: CheckboxState::new("AppImage").with_selected(true),
            recommended: CheckboxState::new(t!("recommended_plugins").into_owned())
                .with_selected(true),
            kind,
            edition: Edition::Normal,
            choices: Vec::new(),
            selected: None,
            addon_choices: Vec::new(),
            addon_selected: None,
            versions: Vec::new(),
            addon_versions: Vec::new(),
            source: None,
            load: Load::Idle,
        }
    }

    const fn needs_load(&self) -> bool {
        matches!(self.load, Load::Idle)
    }

    /// この種別が複数形式で配布されるか (Freya / Linux のみ)。
    const fn offers_bundle(&self, host: Host) -> bool {
        matches!(self.kind, Kind::Freya) && matches!(host, Host::Linux)
    }

    fn bundle(&self, host: Host) -> Bundle {
        if self.offers_bundle(host) && self.app_image.is_selected {
            Bundle::AppImage
        } else {
            Bundle::Archive
        }
    }

    /// 既存フォルダの取り込みを受け付けるか (AviUtl2 のみ)。
    const fn offers_import(&self) -> bool {
        matches!(self.kind, Kind::Aviutl2)
    }

    const fn has_addon(&self) -> bool {
        !self.addon_versions.is_empty()
    }

    fn select_kind(&mut self, kind: Kind) {
        self.kind = kind;
        self.source = None;
        self.edition = Edition::Normal;
        self.begin_load();
    }

    fn begin_load(&mut self) {
        self.load = Load::Loading;
        self.versions.clear();
        self.addon_versions.clear();
        self.choices.clear();
        self.addon_choices.clear();
        self.selected = None;
        self.addon_selected = None;
    }

    fn finish_load(&mut self, result: Result<Versions, String>) {
        match result {
            Ok(versions) => {
                self.versions = versions.app;
                self.addon_versions = versions.addon;
                self.load = Load::Ready;
            }
            Err(reason) => {
                self.versions.clear();
                self.addon_versions.clear();
                self.load = Load::Failed(reason);
            }
        }
    }

    /// 導入可能な版へ絞り直し、各先頭を選択する。
    fn refilter(&mut self, services: &crate::ops::Services) {
        let selection = AppSelection {
            host: services.host,
            arch: Arch::current(),
            edition: self.edition,
            bundle: self.bundle(services.host),
        };
        self.choices = services.installable(self.kind, selection, &self.versions);
        self.selected = (!self.choices.is_empty()).then_some(0);
        self.addon_choices = services.installable(self.kind, selection, &self.addon_versions);
        self.addon_selected = (!self.addon_choices.is_empty()).then_some(0);
    }

    /// 取り込み先フォルダを選ぶ。名前が空ならフォルダ名を入れる。
    fn set_source(&mut self, source: PathBuf) {
        if self.name.input.text.trim().is_empty()
            && let Some(name) = source.file_name()
        {
            self.name.input.text = name.to_string_lossy().into_owned();
        }
        self.source = Some(source);
    }

    fn can_submit(&self) -> bool {
        !self.name.input.text.trim().is_empty()
            && (self.source.is_some()
                || (self.selected.is_some()
                    && (!self.has_addon() || self.addon_selected.is_some())))
    }

    fn group_value(&self) -> Option<String> {
        let group = self.group.input.text.trim();
        (!group.is_empty()).then(|| group.to_owned())
    }

    fn create_request(&self, host: Host) -> Option<CreateRequest> {
        if !self.can_submit() || self.source.is_some() {
            return None;
        }
        Some(CreateRequest {
            name: self.name.input.text.trim().to_owned(),
            kind: self.kind,
            edition: self.edition,
            bundle: self.bundle(host),
            group: self.group_value(),
            version: self.choices.get(self.selected?)?.clone(),
            addon: match self.addon_selected {
                Some(index) => Some(self.addon_choices.get(index)?.clone()),
                None => None,
            },
        })
    }

    fn import_request(&self) -> Option<ImportRequest> {
        let source = self.source.clone()?;
        let name = self.name.input.text.trim();
        if name.is_empty() {
            return None;
        }
        Some(ImportRequest {
            name: name.to_owned(),
            kind: self.kind,
            edition: self.edition,
            group: self.group_value(),
            source,
            versions: self.versions.clone(),
        })
    }
}

fn version_label(version: &AppVersion) -> String {
    if version.prerelease {
        format!("{} ({})", version.version, t!("prerelease"))
    } else {
        version.version.clone()
    }
}

impl ShellApp<'_> {
    /// 新規作成画面を開く。未取得なら版の取得を始める。
    pub(super) fn enter_new_instance(&mut self) {
        if self.new_instance.needs_load() {
            self.load_versions();
        }
    }

    fn load_versions(&mut self) {
        self.new_instance.begin_load();
        let kind = self.new_instance.kind;
        self.spawn(move |services| async move {
            Event::VersionsLoaded {
                kind,
                result: services
                    .app_versions(kind)
                    .await
                    .map_err(|error| error.to_string()),
            }
        });
    }

    pub(super) fn versions_loaded(&mut self, kind: Kind, result: Result<Versions, String>) {
        // 取得中に種別が変わっていたら古い結果を捨てる。
        if kind != self.new_instance.kind {
            return;
        }
        self.new_instance.finish_load(result);
        let services = self.services.clone();
        self.new_instance.refilter(&services);
    }

    pub(super) fn new_instance_command(&mut self, command: Command) {
        match command {
            Command::SelectKind(index) => {
                let Some(&kind) = KINDS.get(index) else {
                    return;
                };
                if availability(kind, self.services.host) != Availability::Available
                    || kind == self.new_instance.kind
                {
                    return;
                }
                self.new_instance.select_kind(kind);
                self.load_versions();
            }
            Command::SelectEdition(lite) => {
                self.new_instance.edition = if lite { Edition::Lite } else { Edition::Normal };
                let services = self.services.clone();
                self.new_instance.refilter(&services);
            }
            Command::SelectVersion(index) => {
                if index < self.new_instance.choices.len() {
                    self.new_instance.selected = Some(index);
                }
            }
            Command::SelectAddon(index) => {
                if index < self.new_instance.addon_choices.len() {
                    self.new_instance.addon_selected = Some(index);
                }
            }
            Command::ReloadVersions => self.load_versions(),
            Command::PickSource => {
                self.spawn(|_| async move {
                    let folder = rfd::AsyncFileDialog::new().pick_folder().await;
                    Event::SourcePicked(folder.map(|handle| handle.path().to_path_buf()))
                });
            }
            Command::ClearSource => self.new_instance.source = None,
            Command::SubmitNewInstance => self.submit_new_instance(),
            Command::CancelNewInstance => self.goto(Screen::Main),
            _ => {}
        }
    }

    /// AppImage 切替後は導入可能な版が変わるため絞り直す。
    pub(super) fn app_image_changed(&mut self) {
        let services = self.services.clone();
        self.new_instance.refilter(&services);
    }

    pub(super) fn source_picked(&mut self, folder: Option<PathBuf>) {
        if let Some(folder) = folder {
            self.new_instance.set_source(folder);
        }
    }

    fn submit_new_instance(&mut self) {
        let host = self.services.host;
        if let Some(request) = self.new_instance.import_request() {
            let title = format!("{}: {}", t!("task_import"), request.name);
            let handle = self.services.board.add(title);
            self.reset_new_instance();
            self.spawn(move |services| async move {
                Event::Created {
                    id: services.import(handle, request).await,
                    recommended: false,
                }
            });
            self.goto(Screen::Tasks);
            return;
        }
        let Some(request) = self.new_instance.create_request(host) else {
            return;
        };
        let recommended =
            self.new_instance.kind == Kind::Aviutl2 && self.new_instance.recommended.is_selected;
        let title = format!("{}: {}", t!("task_create"), request.name);
        let handle = self.services.board.add(title);
        self.reset_new_instance();
        self.spawn(move |services| async move {
            Event::Created {
                id: services.create(handle, request).await,
                recommended,
            }
        });
        self.goto(Screen::Tasks);
    }

    fn reset_new_instance(&mut self) {
        self.new_instance = NewInstanceState::new(self.services.host);
    }

    /// 作成完了。一覧を読み直し、推奨プラグインが有効なら続けて導入する。
    pub(super) fn created(&mut self, id: Option<launcher_core::InstanceId>, recommended: bool) {
        self.reload();
        if let Some(id) = id.filter(|_| recommended) {
            let entries = strings::RECOMMENDED_PLUGIN_IDS
                .iter()
                .map(|plugin_id| ConfigEntry {
                    id: (*plugin_id).to_owned(),
                    version: None,
                    paused: false,
                })
                .collect();
            self.spawn(move |services| async move {
                Event::ConfigRestored(
                    services
                        .restore_config(Kind::Aviutl2, id, t!("task_install").into_owned(), entries)
                        .await,
                )
            });
        }
    }

    pub(super) fn config_restored(&mut self, report: RestoreReport) {
        // ブラウザ取得が要る分は unavailable に入る (ブラウザ導線はまだ無い)。
        let mut lines = vec![
            t!(
                "config_restored",
                installed = report.installed,
                paused = report.paused
            )
            .into_owned(),
        ];
        if !report.version_differs.is_empty() {
            lines.push(
                t!(
                    "config_version_differs",
                    list = report.version_differs.join(", ")
                )
                .into_owned(),
            );
        }
        if !report.unavailable.is_empty() {
            lines.push(t!("config_unavailable", list = report.unavailable.join(", ")).into_owned());
        }
        self.notice = Some(lines.join("\n"));
        self.reload();
    }

    pub(super) fn new_instance_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let host = self.services.host;
        let mut page = View::column().width(width).stretch().with(self.header_icon(
            t!("tab_new").into_owned(),
            IconName::Add,
            Vec::new(),
        ));
        page = self.with_notice(page);
        let mut body = View::column()
            .width(width)
            .stretch()
            .pad(24.0, 8.0, 24.0, 16.0);

        // 種別カード。利用できない種別は理由を添えて無効表示する。
        body = body.with(field_label(
            palette.sub,
            IconName::Apps,
            t!("kind").into_owned(),
        ));
        let accent = self.accent();
        let tint = self.accent_tint();
        for chunk in KINDS.chunks(2) {
            let mut row = View::row().gap(8.0).pad(0.0, 0.0, 0.0, 8.0);
            for kind in chunk {
                let index = KINDS.iter().position(|entry| entry == kind).unwrap_or(0);
                let available = availability(*kind, host) == Availability::Available;
                let selected = available && *kind == self.new_instance.kind;
                let sub = kind_sub(*kind, host);
                let mut card = View::row()
                    .grow(1.0)
                    .height(60.0)
                    .pad(14.0, 0.0, 14.0, 0.0)
                    .gap(12.0)
                    .align_center()
                    .radius(10.0)
                    .border(
                        if selected { 2.0 } else { 1.0 },
                        if selected {
                            accent
                        } else {
                            palette.card_border
                        },
                    );
                if selected {
                    card = card.fill(tint);
                }
                if !available {
                    card = card.opacity(0.45);
                }
                card = card
                    .with(View::icon(
                        kind_icon(*kind),
                        22.0,
                        if selected { accent } else { palette.sub },
                    ))
                    .with(
                        View::column()
                            .grow(1.0)
                            .gap(2.0)
                            .with(View::text(
                                strings::kind_label(*kind).to_owned(),
                                14.0,
                                600.0,
                                palette.text,
                            ))
                            .with(View::text(sub, 12.0, 400.0, palette.sub)),
                    );
                if selected {
                    card = card.with(View::icon(IconName::CheckmarkCircle, 18.0, accent));
                }
                if available {
                    let (hovered, tag) = self.next_button_target(
                        strings::kind_label(*kind).to_owned(),
                        Command::SelectKind(index),
                    );
                    if hovered && !selected {
                        card = card.border(1.0, accent);
                    }
                    card = card.target(tag);
                }
                row = row.with(card);
            }
            if chunk.len() == 1 {
                row = row.with(View::empty().grow(1.0));
            }
            body = body.with(row);
        }

        let name = self
            .target_widget(
                Slot::NewName,
                self.new_instance.name.view(self.theme, self.scale),
            )
            .height(36.0);
        body = body
            .with(field_label(
                palette.sub,
                IconName::Edit,
                t!("name").into_owned(),
            ))
            .with(name);
        let group = self
            .target_widget(
                Slot::NewGroup,
                self.new_instance.group.view(self.theme, self.scale),
            )
            .height(36.0);
        body = body
            .with(field_label(
                palette.sub,
                IconName::Group,
                t!("group").into_owned(),
            ))
            .with(group);

        if self.new_instance.kind == Kind::Ymm4 {
            let normal = self.button(
                strings::edition_label(Edition::Normal).into_owned(),
                Command::SelectEdition(false),
                self.new_instance.edition == Edition::Normal,
            );
            let lite = self.button(
                strings::edition_label(Edition::Lite).into_owned(),
                Command::SelectEdition(true),
                self.new_instance.edition == Edition::Lite,
            );
            body = body
                .with(field_label(
                    palette.sub,
                    IconName::Tag,
                    t!("edition").into_owned(),
                ))
                .with(View::row().gap(8.0).align_center().with(normal).with(lite));
        }

        if self.new_instance.offers_import() {
            let pick = self.icon_button(
                t!("import_pick").into_owned(),
                IconName::FolderOpen,
                Command::PickSource,
            );
            let mut control = View::row().gap(12.0).align_center().with(pick);
            if let Some(source) = self.new_instance.source.clone() {
                let clear = self.icon_button(
                    t!("import_clear").into_owned(),
                    IconName::Close,
                    Command::ClearSource,
                );
                control = control
                    .with(
                        View::text(source.display().to_string(), 13.0, 400.0, palette.sub)
                            .grow(1.0),
                    )
                    .with(clear);
            }
            body = body
                .with(field_label(
                    palette.sub,
                    IconName::Import,
                    t!("import_source").into_owned(),
                ))
                .with(control);
        }

        if self.new_instance.source.is_none() {
            body = self.version_sections(body, width);
        }

        let importing = self.new_instance.source.is_some();
        let submit = self.icon_button_disabled(
            if importing {
                t!("import_submit").into_owned()
            } else {
                t!("create").into_owned()
            },
            if importing {
                IconName::Import
            } else {
                IconName::Add
            },
            Command::SubmitNewInstance,
            true,
            !self.new_instance.can_submit(),
        );
        let cancel = self.icon_button(
            t!("cancel").into_owned(),
            IconName::Close,
            Command::CancelNewInstance,
        );
        body = body.with(
            View::row()
                .pad(0.0, 20.0, 0.0, 0.0)
                .gap(8.0)
                .align_center()
                .justify_end()
                .with(cancel)
                .with(submit),
        );
        page.with(body)
    }

    fn version_sections(&mut self, mut body: View, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let host = self.services.host;
        // 再取得はここ1つだけ。取得中は出さない。
        let mut head = field_label(palette.sub, IconName::Tag, t!("version").into_owned());
        if !matches!(self.new_instance.load, Load::Idle | Load::Loading) {
            let reload = self.icon_button(
                t!("reload").into_owned(),
                IconName::Refresh,
                Command::ReloadVersions,
            );
            head = head.with(View::empty().grow(1.0)).with(reload);
        }
        body = body.with(head);
        for row in self.version_choices(false, width) {
            body = body.with(row);
        }
        if self.new_instance.has_addon() {
            body = body.with(field_label(
                palette.sub,
                IconName::Plugin,
                t!("addon_version").into_owned(),
            ));
            for row in self.version_choices(true, width) {
                body = body.with(row);
            }
        }
        if self.new_instance.offers_bundle(host) {
            let checkbox = self
                .target_widget(
                    Slot::NewAppImage,
                    self.new_instance.app_image.view(self.theme, self.scale),
                )
                .height(36.0);
            body = body.with(
                View::row()
                    .pad(0.0, 12.0, 0.0, 0.0)
                    .gap(8.0)
                    .align_center()
                    .with(View::icon(IconName::Archive, 18.0, palette.sub))
                    .with(checkbox),
            );
        }
        if self.new_instance.kind == Kind::Aviutl2 {
            let checkbox = self
                .target_widget(
                    Slot::NewRecommended,
                    self.new_instance.recommended.view(self.theme, self.scale),
                )
                .height(36.0);
            body = body.with(
                View::row()
                    .pad(0.0, 12.0, 0.0, 0.0)
                    .gap(8.0)
                    .align_center()
                    .with(View::icon(IconName::Plugin, 18.0, palette.sub))
                    .with(checkbox),
            );
        }
        body
    }

    fn version_choices(&mut self, addon: bool, width: f32) -> Vec<View> {
        let palette = self.theme.palette(self.scale);
        match &self.new_instance.load {
            Load::Idle | Load::Loading => vec![
                View::row()
                    .gap(8.0)
                    .align_center()
                    .with(View::icon(IconName::ClockPending, 16.0, palette.sub))
                    .with(View::text(
                        t!("loading").into_owned(),
                        14.0,
                        400.0,
                        palette.sub,
                    )),
            ],
            Load::Failed(reason) => vec![
                View::row()
                    .gap(8.0)
                    .align_center()
                    .with(View::icon(IconName::AlertTriangle, 16.0, palette.sub))
                    .with(View::text(
                        format!("{}: {reason}", t!("load_failed")),
                        13.0,
                        400.0,
                        palette.sub,
                    )),
            ],
            Load::Ready => {
                let (choices, selected) = if addon {
                    (
                        self.new_instance.addon_choices.clone(),
                        self.new_instance.addon_selected,
                    )
                } else {
                    (
                        self.new_instance.choices.clone(),
                        self.new_instance.selected,
                    )
                };
                if choices.is_empty() {
                    return vec![View::text(
                        t!("no_version").into_owned(),
                        14.0,
                        400.0,
                        palette.sub,
                    )];
                }
                // 固定幅に押し込むと長い版名が重なる。ラベル幅で折り返す。
                let avail = (width - 48.0).max(120.0);
                let mut rows = Vec::new();
                let mut row = View::row().gap(8.0).pad(0.0, 0.0, 0.0, 8.0).align_center();
                let mut used = 0.0_f32;
                for (index, version) in choices.iter().enumerate() {
                    let label = version_label(version);
                    let chip_w = super::text_width_estimate(&label, 14.0)
                        + if selected == Some(index) { 76.0 } else { 48.0 };
                    if used > 0.0 && used + chip_w > avail {
                        rows.push(row);
                        row = View::row().gap(8.0).pad(0.0, 0.0, 0.0, 8.0).align_center();
                        used = 0.0;
                    }
                    let command = if addon {
                        Command::SelectAddon(index)
                    } else {
                        Command::SelectVersion(index)
                    };
                    let button = if selected == Some(index) {
                        self.button_with_icon(label, IconName::Checkmark, command, true)
                    } else {
                        self.button(label, command, false)
                    };
                    used += chip_w + 8.0;
                    row = row.with(button);
                }
                if used > 0.0 {
                    rows.push(row);
                }
                rows
            }
        }
    }
}

/// 種別カードの補助文。対応ホスト、または利用できない理由。
fn kind_sub(kind: Kind, host: Host) -> String {
    match availability(kind, host) {
        Availability::Available => {
            t!("kind_supported", host = strings::host_label(host)).into_owned()
        }
        Availability::NoProvider => t!("planned").into_owned(),
        Availability::UnsupportedHost => {
            let supported: Vec<Host> = [Host::Windows, Host::Linux, Host::MacOs]
                .into_iter()
                .filter(|candidate| kind.supported_on(*candidate))
                .collect();
            match supported.as_slice() {
                [only] => t!("kind_only", host = strings::host_label(*only)).into_owned(),
                _ => strings::unsupported_host_badge(host),
            }
        }
    }
}

/// 入力欄の上のラベル。
fn field_label(color: [f32; 4], icon: IconName, label: String) -> View {
    View::row()
        .pad(0.0, 16.0, 0.0, 6.0)
        .gap(8.0)
        .align_center()
        .with(View::icon(icon, 16.0, color))
        .with(View::text(label, 13.0, 600.0, color))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(name: &str) -> AppVersion {
        AppVersion {
            version: name.to_owned(),
            prerelease: false,
            published_at: None,
            artifacts: Vec::new(),
            checks: Vec::new(),
        }
    }

    #[test]
    fn initial_kind_is_available_on_the_host() {
        assert_eq!(NewInstanceState::new(Host::MacOs).kind, Kind::Freya);
        assert_eq!(
            availability(Kind::Macutl, Host::Windows),
            Availability::UnsupportedHost
        );
    }

    #[test]
    fn source_turns_submit_into_import_named_after_folder() {
        let mut state = NewInstanceState::new(Host::Windows);
        state.select_kind(Kind::Aviutl2);
        state.set_source(PathBuf::from("tools/MyAviUtl2"));
        assert!(state.can_submit());
        assert!(state.create_request(Host::Windows).is_none());
        let request = state.import_request().expect("import request");
        assert_eq!(request.name, "MyAviUtl2");
        assert_eq!(request.kind, Kind::Aviutl2);
    }

    #[test]
    fn typed_name_survives_folder_selection_and_kind_change_drops_source() {
        let mut state = NewInstanceState::new(Host::Windows);
        state.select_kind(Kind::Aviutl2);
        state.name.input.text = "main".to_owned();
        state.set_source(PathBuf::from("tools/MyAviUtl2"));
        assert_eq!(state.import_request().expect("import").name, "main");
        state.select_kind(Kind::Ymm4);
        assert!(state.source.is_none());
        assert!(!state.offers_import());
    }

    #[test]
    fn create_requires_name_and_selected_version() {
        let mut state = NewInstanceState::new(Host::Windows);
        state.choices = vec![version("1.0")];
        state.selected = Some(0);
        assert!(!state.can_submit());
        state.name.input.text = "  main  ".to_owned();
        let request = state.create_request(Host::Windows).expect("create");
        assert_eq!(request.name, "main");
        assert_eq!(request.version.version, "1.0");
        assert!(request.group.is_none());
        assert_eq!(request.bundle, Bundle::Archive);
    }

    #[test]
    fn addon_blocks_submit_until_selected() {
        let mut state = NewInstanceState::new(Host::Windows);
        state.name.input.text = "main".to_owned();
        state.choices = vec![version("1.0")];
        state.selected = Some(0);
        state.addon_versions = vec![version("0.9")];
        assert!(!state.can_submit());
        state.addon_choices = vec![version("0.9")];
        state.addon_selected = Some(0);
        assert!(state.can_submit());
        let request = state.create_request(Host::Windows).expect("create");
        assert_eq!(request.addon.expect("addon").version, "0.9",);
    }

    #[test]
    fn app_image_only_applies_to_freya_on_linux() {
        let mut state = NewInstanceState::new(Host::Linux);
        state.select_kind(Kind::Freya);
        assert!(state.offers_bundle(Host::Linux));
        assert_eq!(state.bundle(Host::Linux), Bundle::AppImage);
        state.app_image.is_selected = false;
        assert_eq!(state.bundle(Host::Linux), Bundle::Archive);
        assert_eq!(state.bundle(Host::Windows), Bundle::Archive);
    }
}
