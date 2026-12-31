use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

use iced::alignment::Vertical;
use iced::widget::{checkbox, column, row, scrollable};
use iced::{Element, Length, Padding};
use iced_m3::theme::{Accent, ColorScheme, Theme};
use iced_m3::widget::button_group::connected;
use iced_m3::widget::text_input::TextInput;
use iced_m3::widget::{self as m3, Action, button, card};
use launcher_app::tr as t;
use launcher_core::{AppVersion, Bundle, Edition, Host, Kind};
use launcher_providers::{Versions, has_provider};

use crate::style::{self, Tone};
use launcher_app::ops::{CreateRequest, ImportRequest};
use launcher_app::strings;

const KIND_LIST_WIDTH: f32 = 300.0;
const VERSION_LIST_HEIGHT: f32 = 220.0;
const ENTRY_PADDING: [f32; 2] = [8.0, 16.0];
const INPUT_PADDING: f32 = 12.0;

pub const KINDS: [Kind; 8] = [
    Kind::Ymm4,
    Kind::Aviutl,
    Kind::Aviutl2,
    Kind::Neoutl,
    Kind::Freya,
    Kind::Macutl,
    Kind::Zerium,
    Kind::Svvm,
];

#[derive(Debug, Clone)]
pub enum Message {
    KindSelected(Kind),
    NameChanged(String),
    GroupChanged(String),
    EditionSelected(Edition),
    /// `true` selects the `AppImage`.
    AppImageToggled(bool),
    VersionSelected(VersionChoice),
    AddonSelected(VersionChoice),
    ToggleRecommended(bool),
    PickSource,
    /// `None` when the user cancelled the folder dialog.
    SourcePicked(Option<PathBuf>),
    ClearSource,
    Reload,
    Submit,
    Cancel,
}

/// What the submit button starts.
#[derive(Debug, Clone)]
pub enum Submission {
    Create(CreateRequest),
    Import(ImportRequest),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Available,
    UnsupportedHost,
    NoProvider,
}

pub const fn availability(kind: Kind, host: Host) -> Availability {
    if !kind.supported_on(host) {
        Availability::UnsupportedHost
    } else if !has_provider(kind) {
        Availability::NoProvider
    } else {
        Availability::Available
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionChoice {
    pub tag: String,
    label: String,
}

impl From<&AppVersion> for VersionChoice {
    fn from(version: &AppVersion) -> Self {
        let label = if version.prerelease {
            format!("{} ({})", version.version, t!("prerelease"))
        } else {
            version.version.clone()
        };
        Self {
            tag: version.version.clone(),
            label,
        }
    }
}

impl fmt::Display for VersionChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

pub enum Load {
    /// No request has been made for the selected kind.
    Idle,
    Loading,
    Ready,
    Failed(String),
}

pub struct Form {
    host: Host,
    pub kind: Kind,
    pub name: String,
    pub group: String,
    pub edition: Edition,
    /// Choice of the checkbox. `bundle()` tells what applies to the selected kind.
    pub app_image: bool,
    pub selected: Option<VersionChoice>,
    pub choices: Vec<VersionChoice>,
    pub addon_selected: Option<VersionChoice>,
    pub addon_choices: Vec<VersionChoice>,
    pub install_recommended: bool,
    /// Folder of an existing install. `Some` turns the submit into an import.
    pub source: Option<PathBuf>,
    pub load: Load,
    versions: Vec<AppVersion>,
    addon_versions: Vec<AppVersion>,
}

impl Form {
    pub fn new(host: Host) -> Self {
        let kind = KINDS
            .into_iter()
            .find(|kind| availability(*kind, host) == Availability::Available)
            .unwrap_or(Kind::Neoutl);
        Self {
            host,
            kind,
            name: String::new(),
            group: String::new(),
            edition: Edition::Normal,
            app_image: true,
            selected: None,
            choices: Vec::new(),
            addon_selected: None,
            addon_choices: Vec::new(),
            install_recommended: true,
            source: None,
            load: Load::Idle,
            versions: Vec::new(),
            addon_versions: Vec::new(),
        }
    }

    /// `true` when the selected kind ships in several formats on this host.
    pub fn offers_bundle(&self) -> bool {
        self.kind == Kind::Freya && self.host == Host::Linux
    }

    /// Format that the installation uses.
    pub fn bundle(&self) -> Bundle {
        if self.offers_bundle() && self.app_image {
            Bundle::AppImage
        } else {
            Bundle::Archive
        }
    }

    pub const fn needs_load(&self) -> bool {
        matches!(self.load, Load::Idle)
    }

    /// `true` when the selected kind can take over an existing install.
    pub fn offers_import(&self) -> bool {
        self.kind == Kind::Aviutl2
    }

    /// Selects the install folder. A blank name becomes the folder name.
    pub fn set_source(&mut self, source: PathBuf) {
        if self.name.trim().is_empty()
            && let Some(name) = source.file_name()
        {
            self.name = name.to_string_lossy().into_owned();
        }
        self.source = Some(source);
    }

    pub fn select_kind(&mut self, kind: Kind) {
        self.kind = kind;
        self.source = None;
        self.edition = Edition::Normal;
        self.begin_load();
    }

    pub fn begin_load(&mut self) {
        self.load = Load::Loading;
        self.versions.clear();
        self.addon_versions.clear();
        self.choices.clear();
        self.addon_choices.clear();
        self.selected = None;
        self.addon_selected = None;
    }

    pub fn finish_load(&mut self, result: Result<Versions, String>) {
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

    pub fn versions(&self) -> &[AppVersion] {
        &self.versions
    }

    pub fn addon_versions(&self) -> &[AppVersion] {
        &self.addon_versions
    }

    pub const fn has_addon(&self) -> bool {
        !self.addon_versions.is_empty()
    }

    /// Replaces the choices with the installable versions and selects the first entry of each.
    pub fn set_choices(&mut self, installable: &[AppVersion], addons: &[AppVersion]) {
        self.choices = installable.iter().map(VersionChoice::from).collect();
        self.selected = self.choices.first().cloned();
        self.addon_choices = addons.iter().map(VersionChoice::from).collect();
        self.addon_selected = self.addon_choices.first().cloned();
    }

    pub fn can_submit(&self) -> bool {
        !self.name.trim().is_empty()
            && (self.source.is_some()
                || (self.selected.is_some()
                    && (!self.has_addon() || self.addon_selected.is_some())))
    }

    pub fn submission(&self) -> Option<Submission> {
        self.source.as_ref().map_or_else(
            || self.request().map(Submission::Create),
            |source| self.import_request(source).map(Submission::Import),
        )
    }

    fn import_request(&self, source: &Path) -> Option<ImportRequest> {
        let name = self.name.trim();
        if name.is_empty() {
            return None;
        }
        let group = self.group.trim();
        Some(ImportRequest {
            name: name.to_owned(),
            kind: self.kind,
            edition: self.edition,
            group: (!group.is_empty()).then(|| group.to_owned()),
            source: source.to_owned(),
            versions: self.versions.clone(),
        })
    }

    pub fn request(&self) -> Option<CreateRequest> {
        if !self.can_submit() {
            return None;
        }
        let tag = &self.selected.as_ref()?.tag;
        let version = self
            .versions
            .iter()
            .find(|version| &version.version == tag)?
            .clone();
        let addon = match &self.addon_selected {
            Some(choice) => Some(
                self.addon_versions
                    .iter()
                    .find(|version| version.version == choice.tag)?
                    .clone(),
            ),
            None => None,
        };
        let group = self.group.trim();
        Some(CreateRequest {
            name: self.name.trim().to_owned(),
            kind: self.kind,
            edition: self.edition,
            bundle: self.bundle(),
            group: (!group.is_empty()).then(|| group.to_owned()),
            version,
            addon,
        })
    }
}

pub fn view<'a>(form: &'a Form, theme: &'a Theme, host: Host) -> Element<'a, Message> {
    let kinds: Vec<Element<'a, Message>> = KINDS
        .iter()
        .map(|kind| kind_entry(theme, *kind, form.kind, host))
        .collect();
    let kind_card = m3::card(
        card::Style::filled(theme),
        column![
            row![
                style::icon(style::icons::CATEGORY)
                    .size(20)
                    .color(theme.primary()),
                style::label(theme, t!("kind")).size(18),
            ]
            .spacing(8)
            .align_y(Vertical::Center),
            column(kinds).spacing(style::GAP)
        ]
        .spacing(style::GAP),
    )
    .width(Length::Fixed(KIND_LIST_WIDTH));

    let form_style = card::Style::filled(theme);
    let name_input = TextInput::new("", &form.name, theme)
        .with_label_text(strings::label("name"), form_style.container_color)
        .on_input(Message::NameChanged)
        .padding(INPUT_PADDING);
    let group_input = TextInput::new(&t!("group_hint"), &form.group, theme)
        .with_label_text(strings::label("group"), form_style.container_color)
        .on_input(Message::GroupChanged)
        .padding(INPUT_PADDING);

    let form_header = row![
        style::icon(style::kind_icon(form.kind))
            .size(26)
            .color(theme.primary()),
        style::label(theme, strings::kind_label(form.kind)).size(22),
        style::icon_chip::<Message>(
            theme,
            style::kind_icon(form.kind),
            strings::kind_label(form.kind),
            style::kind_tone(form.kind),
        ),
    ]
    .spacing(8)
    .align_y(Vertical::Center);

    let mut fields = column![
        form_header,
        labeled_with_icon(theme, style::icons::EDIT, t!("name"), name_input),
        labeled_with_icon(theme, style::icons::GROUP, t!("group"), group_input),
    ]
    .spacing(style::GAP);
    if form.kind == Kind::Ymm4 {
        fields = fields.push(edition_picker(theme, form.edition));
    }
    if form.offers_import() {
        fields = fields.push(labeled_with_icon(
            theme,
            style::icons::FOLDER_OPEN,
            t!("import_source"),
            source_picker(form, theme),
        ));
    }
    if form.source.is_none() {
        fields = fields.push(labeled_with_icon(
            theme,
            style::icons::HISTORY,
            t!("version"),
            version_picker(
                form,
                theme,
                &form.choices,
                form.selected.as_ref(),
                Message::VersionSelected,
            ),
        ));
        if form.has_addon() {
            fields = fields.push(labeled_with_icon(
                theme,
                style::icons::EXTENSION,
                t!("addon_version"),
                version_picker(
                    form,
                    theme,
                    &form.addon_choices,
                    form.addon_selected.as_ref(),
                    Message::AddonSelected,
                ),
            ));
        }
        if form.offers_bundle() {
            fields = fields.push(
                checkbox(form.app_image)
                    .label(t!("bundle_appimage"))
                    .on_toggle(Message::AppImageToggled),
            );
        }
        if form.kind == Kind::Aviutl2 {
            fields = fields.push(
                checkbox(form.install_recommended)
                    .label(t!("recommended_plugins"))
                    .on_toggle(Message::ToggleRecommended),
            );
        }
    }

    let submit_content = if form.source.is_some() {
        style::btn_content(style::icons::IMPORT, t!("import_submit"))
    } else {
        style::btn_content(style::icons::ADD, t!("create"))
    };
    let submit = m3::button(
        button::Style::filled(theme, Accent::Primary),
        submit_content,
    )
    .on_press_maybe(form.can_submit().then_some(Message::Submit));
    let cancel = m3::button(
        button::Style::tonal(theme, Accent::Primary),
        style::btn_content(style::icons::CLOSE, t!("cancel")),
    )
    .on_press(Message::Cancel);
    let actions = row![submit, cancel].spacing(8);

    let form_card =
        m3::card(form_style, column![fields, actions].spacing(style::PADDING)).width(Length::Fill);

    column![
        row![
            style::icon(style::icons::ADD)
                .size(26)
                .color(theme.primary()),
            style::label(theme, t!("tab_new").into_owned()).size(24),
        ]
        .spacing(8)
        .align_y(Vertical::Center),
        row![kind_card, form_card].spacing(style::GAP),
    ]
    .spacing(style::GAP)
    .into()
}

fn kind_entry<'a>(theme: &Theme, kind: Kind, current: Kind, host: Host) -> Element<'a, Message> {
    let label = strings::kind_label(kind);
    let (interaction, badge) = match availability(kind, host) {
        Availability::Available => (
            card::Interaction::Press(Some(Action::Direct(Message::KindSelected(kind)))),
            None,
        ),
        Availability::UnsupportedHost => (
            card::Interaction::Press(None),
            Some((strings::unsupported_host_badge(host), Tone::Error)),
        ),
        Availability::NoProvider => (
            card::Interaction::Press(None),
            Some((t!("planned").into_owned(), Tone::Tertiary)),
        ),
    };
    let selected = badge.is_none() && kind == current;
    let color = style::tile_content(theme, selected);
    let icon_color = if selected {
        theme.on_primary_container()
    } else {
        theme.primary()
    };
    let mut content = row![
        style::icon(style::kind_icon(kind))
            .size(20)
            .color(icon_color),
        iced::widget::text(label).color(color).width(Length::Fill)
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    if let Some((text, tone)) = badge {
        content = content.push(style::chip::<Message>(theme, text, tone));
    }
    m3::card(style::tile_card(theme, selected), content)
        .interaction(interaction)
        .padding(Padding::from(ENTRY_PADDING))
        .width(Length::Fill)
        .into()
}

fn labeled_with_icon<'a>(
    theme: &Theme,
    glyph: &'static str,
    label: Cow<'a, str>,
    input: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    column![
        row![
            style::icon(glyph).size(15).color(theme.primary()),
            style::label(theme, label).size(14),
        ]
        .spacing(6)
        .align_y(Vertical::Center),
        input.into()
    ]
    .spacing(4)
    .into()
}

fn source_picker<'a>(form: &'a Form, theme: &Theme) -> Element<'a, Message> {
    let pick = m3::button(
        button::Style::tonal(theme, Accent::Primary),
        style::btn_content(style::icons::FOLDER_OPEN, t!("import_pick")),
    )
    .on_press(Message::PickSource);
    let mut picker = row![pick].spacing(8).align_y(Vertical::Center);
    if let Some(source) = &form.source {
        picker = picker
            .push(style::label(theme, source.display().to_string()).size(12))
            .push(
                m3::button(
                    button::Style::tonal(theme, Accent::Primary),
                    style::btn_content(style::icons::CLOSE, t!("import_clear")),
                )
                .on_press(Message::ClearSource),
            );
    }
    picker.into()
}

fn edition_picker<'a>(theme: &Theme, current: Edition) -> Element<'a, Message> {
    let entry = |edition: Edition| connected::Button {
        content: style::btn_content(style::icons::LAYERS, strings::edition_label(edition)),
        on_press: Some(Message::EditionSelected(edition)),
        selected: current == edition,
    };
    let group = m3::connected_button_group(
        button::Style::tonal(theme, Accent::Primary),
        vec![entry(Edition::Normal), entry(Edition::Lite)],
    );
    labeled_with_icon(theme, style::icons::LAYERS, t!("edition"), group)
}

fn version_picker<'a>(
    form: &'a Form,
    theme: &Theme,
    choices: &'a [VersionChoice],
    current: Option<&VersionChoice>,
    select: impl Fn(VersionChoice) -> Message + 'a,
) -> Element<'a, Message> {
    match &form.load {
        Load::Idle | Load::Loading => row![
            style::icon(style::icons::SYNC)
                .size(16)
                .color(theme.primary()),
            style::label(theme, t!("loading")).size(14),
        ]
        .spacing(8)
        .align_y(Vertical::Center)
        .into(),
        Load::Failed(reason) => column![
            row![
                style::icon(style::icons::ERROR)
                    .size(16)
                    .color(theme.error()),
                style::label(theme, format!("{}: {reason}", t!("load_failed"))).size(12),
            ]
            .spacing(6)
            .align_y(Vertical::Center),
            m3::button(
                button::Style::tonal(theme, Accent::Primary),
                style::btn_content(style::icons::REFRESH, t!("reload")),
            )
            .on_press(Message::Reload),
        ]
        .spacing(6)
        .into(),
        Load::Ready if choices.is_empty() => row![
            style::icon(style::icons::INFO)
                .size(16)
                .color(theme.on_surface_variant()),
            style::label(theme, t!("no_version")).size(14),
        ]
        .spacing(8)
        .align_y(Vertical::Center)
        .into(),
        Load::Ready => {
            let entries = choices.iter().map(|choice| {
                let selected = current == Some(choice);
                let glyph = if selected {
                    style::icons::CHECK_CIRCLE
                } else {
                    style::icons::HISTORY
                };
                let content_color = style::tile_content(theme, selected);
                m3::card(
                    style::tile_card(theme, selected),
                    row![
                        style::icon(glyph).size(16).color(content_color),
                        style::label(theme, choice.to_string()).color(content_color),
                    ]
                    .spacing(8)
                    .align_y(Vertical::Center),
                )
                .interaction(card::Interaction::Press(Some(Action::Direct(select(
                    choice.clone(),
                )))))
                .padding(Padding::from(ENTRY_PADDING))
                .width(Length::Fill)
                .into()
            });
            scrollable(column(entries).spacing(4))
                .height(Length::Fixed(VERSION_LIST_HEIGHT))
                .style(style::scroll(theme))
                .into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aviutl2_form() -> Form {
        let mut form = Form::new(Host::Windows);
        form.select_kind(Kind::Aviutl2);
        form
    }

    #[test]
    fn macos_form_starts_with_a_kind_that_macos_offers() {
        assert_eq!(Form::new(Host::MacOs).kind, Kind::Freya);
    }

    #[test]
    fn availability_follows_the_host() {
        assert_eq!(
            availability(Kind::Macutl, Host::MacOs),
            Availability::Available
        );
        assert_eq!(
            availability(Kind::Macutl, Host::Windows),
            Availability::UnsupportedHost
        );
        assert_eq!(
            availability(Kind::Neoutl, Host::MacOs),
            Availability::UnsupportedHost
        );
    }

    #[test]
    fn source_turns_the_submission_into_an_import_named_after_the_folder() {
        let mut form = aviutl2_form();
        form.set_source(PathBuf::from("tools/MyAviUtl2"));
        assert!(form.can_submit());
        assert!(matches!(
            form.submission(),
            Some(Submission::Import(request)) if request.name == "MyAviUtl2"
        ));
    }

    #[test]
    fn typed_name_survives_the_folder_selection() {
        let mut form = aviutl2_form();
        form.name = "main".to_owned();
        form.set_source(PathBuf::from("tools/MyAviUtl2"));
        assert!(matches!(
            form.submission(),
            Some(Submission::Import(request)) if request.name == "main"
        ));
    }

    #[test]
    fn blank_name_blocks_the_import() {
        let mut form = aviutl2_form();
        form.set_source(PathBuf::from("/"));
        assert_eq!(form.name, "");
        assert!(!form.can_submit());
        assert!(form.submission().is_none());
    }

    #[test]
    fn kind_change_drops_the_source() {
        let mut form = aviutl2_form();
        form.set_source(PathBuf::from("tools/MyAviUtl2"));
        form.select_kind(Kind::Ymm4);
        assert!(form.source.is_none());
    }

    #[test]
    fn only_aviutl2_offers_the_import() {
        let mut form = aviutl2_form();
        assert!(form.offers_import());
        form.select_kind(Kind::Ymm4);
        assert!(!form.offers_import());
    }
}
