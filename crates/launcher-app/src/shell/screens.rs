//! 一覧以外の画面 (Settings / Tasks。NewInstance は別モジュール、Edit は別モジュール)。
//!
//! 設定は節ごとにまとめ、1行1項目・操作は右端に揃える。保存ボタンは
//! 置かず、変更を即時に反映する。各項目にアイコンを添える。

use contixion::icons::IconName;
use contixion::widget::Widgets;
use contixion::widgets::view::View;
use contixion::widgets::{
    MenuItemData, MenuState, PickerState, ProgressBarState, SwatchGroupItem, SwatchGroupState,
    SwitchState, TextFieldState,
};
use launcher_core::{Progress, TaskState};
use rust_i18n::t;

use super::{Command, ShellApp, Slot};
use crate::i18n::Locale;
use crate::ops::Services;
use crate::strings;

/// 既定のテーマ色。
pub(super) const DEFAULT_THEME_HEX: &str = "#1558B0";

/// テーマ色プリセット `(ラベルキー, hex)`。
pub(super) const THEME_PRESETS: &[(&str, &str)] = &[
    ("theme_color_trust_blue", "#1558B0"),
    ("theme_color_indigo", "#3F51B5"),
    ("theme_color_teal", "#006A6A"),
    ("theme_color_emerald", "#146C2E"),
    ("theme_color_amber", "#8C5000"),
    ("theme_color_crimson", "#BA1A1A"),
];

const BYTES_PER_MIB: u128 = 1_048_576;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Installing(String),
    Applied,
}

pub(super) struct SettingsState {
    pub(super) token: TextFieldState,
    pub(super) dns: TextFieldState,
    pub(super) theme_color: TextFieldState,
    pub(super) dark: SwitchState,
    pub(super) portable_switch: SwitchState,
    pub(super) portable: bool,
    pub(super) font_picker: PickerState,
    pub(super) font_menu: MenuState,
    pub(super) fonts: Vec<String>,
    pub(super) font: Option<String>,
    pub(super) font_default_label: String,
    pub(super) locale: Locale,
    pub(super) locale_picker: PickerState,
    pub(super) locale_menu: MenuState,
    pub(super) theme_swatches: SwatchGroupState,
    /// 即時反映済みの値。入力欄との差分で変更を検出する。
    pub(super) saved_token: String,
    pub(super) saved_dns: String,
    pub(super) saved_theme_hex: String,
    pub(super) update: UpdateState,
}

impl SettingsState {
    pub(super) fn new(services: &Services, dark: bool) -> Self {
        let token = services.token().unwrap_or_default().to_owned();
        let dns = services
            .dns_servers()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let theme_hex = services
            .theme_color()
            .and_then(parse_hex_color)
            .map_or_else(|| DEFAULT_THEME_HEX.to_owned(), format_hex_color);
        let mut theme_swatches = SwatchGroupState::new();
        for (_, hex) in THEME_PRESETS {
            let [r, g, b] = parse_hex_color(hex).unwrap_or([0, 0, 0]);
            theme_swatches.items.push(SwatchGroupItem::new(
                *hex,
                [
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                    1.0,
                ],
            ));
        }
        theme_swatches.selected = THEME_PRESETS
            .iter()
            .any(|(_, preset)| *preset == theme_hex)
            .then(|| theme_hex.clone());
        let locale = services.locale();
        let locale_items: Vec<MenuItemData> = Locale::ALL
            .iter()
            .map(|locale| MenuItemData::new(locale.label()))
            .collect();
        let mut locale_picker = PickerState::new();
        locale_picker.items.clone_from(&locale_items);
        locale_picker.value = Some(locale.label().to_owned());
        let mut locale_menu = MenuState::new();
        locale_menu.items = locale_items;
        let mut state = Self {
            token: TextFieldState::new(token.clone())
                .with_label(t!("github_token").into_owned())
                .with_placeholder(t!("github_token_hint").into_owned()),
            dns: TextFieldState::new(dns.clone())
                .with_label(t!("dns").into_owned())
                .with_placeholder(t!("dns_hint").into_owned()),
            theme_color: TextFieldState::new(theme_hex.clone())
                .with_label(t!("theme_color_hex").into_owned())
                .with_placeholder(DEFAULT_THEME_HEX),
            // ラベルは行側が表示する。Switch 内の表示は隠す (読み上げ用に保持)。
            dark: SwitchState::new(t!("dark_mode").into_owned())
                .with_selected(dark)
                .with_hidden_label(true),
            portable_switch: SwitchState::new(t!("portable_mode").into_owned())
                .with_selected(services.is_portable())
                .with_hidden_label(true),
            portable: services.is_portable(),
            font_picker: PickerState::new(),
            font_menu: MenuState::new(),
            fonts: Vec::new(),
            font: services.font_name().map(str::to_owned),
            font_default_label: t!("font_default").into_owned(),
            locale,
            locale_picker,
            locale_menu,
            theme_swatches,
            saved_token: token,
            saved_dns: dns,
            saved_theme_hex: theme_hex,
            update: UpdateState::Checking,
        };
        state.rebuild_font_picker();
        state
    }

    /// フォント候補 (既定 + インストール済み) を Picker とメニューへ入れ直す。
    pub(super) fn rebuild_font_picker(&mut self) {
        self.font_default_label = t!("font_default").into_owned();
        let labels: Vec<String> = std::iter::once(self.font_default_label.clone())
            .chain(self.fonts.iter().cloned())
            .collect();
        let items: Vec<MenuItemData> = labels.iter().map(MenuItemData::new).collect();
        self.font_picker.items.clone_from(&items);
        self.font_menu.items = items;
        self.font_picker.value = Some(
            self.font
                .clone()
                .unwrap_or_else(|| self.font_default_label.clone()),
        );
    }
}

/// `#RRGGBB` を読む。`#` は省略可。
pub(super) fn parse_hex_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().strip_prefix('#').unwrap_or_else(|| text.trim());
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    Some([
        u8::try_from(value >> 16).ok()?,
        u8::try_from((value >> 8) & 0xFF).ok()?,
        u8::try_from(value & 0xFF).ok()?,
    ])
}

pub(super) fn format_hex_color(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// 保存済みテーマ色を contixion の accent seed へ変換する。
/// 未設定・既定色・読めない値は `None` (contixion 既定の accent)。
pub(super) fn accent_seed(stored: Option<&str>) -> Option<[f32; 4]> {
    let [red, green, blue] = parse_hex_color(stored?)?;
    (format_hex_color([red, green, blue]) != DEFAULT_THEME_HEX).then(|| {
        [
            f32::from(red) / 255.0,
            f32::from(green) / 255.0,
            f32::from(blue) / 255.0,
            1.0,
        ]
    })
}

impl ShellApp {
    pub(super) fn tasks_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let tasks = self.services.board.snapshot();
        let mut page = View::column().width(width).stretch().with(self.header_icon(
            t!("tab_tasks").into_owned(),
            IconName::ListBulleted,
            Vec::new(),
        ));
        page = self.with_notice(page);
        if tasks.is_empty() {
            return page.with(
                View::column()
                    .pad(24.0, 48.0, 24.0, 0.0)
                    .gap(12.0)
                    .align_center()
                    .with(View::icon(IconName::ListBulleted, 40.0, palette.sub))
                    .with(View::text(
                        t!("no_tasks").into_owned(),
                        15.0,
                        400.0,
                        palette.sub,
                    )),
            );
        }
        // 新しいものを上に。
        for task in tasks.iter().rev() {
            let mut block = View::column()
                .pad(24.0, 12.0, 24.0, 12.0)
                .gap(8.0)
                .border_bottom(1.0, palette.card_border)
                .with(
                    View::row()
                        .gap(10.0)
                        .align_center()
                        .with(View::icon(state_icon(&task.state), 18.0, palette.sub))
                        .with(View::text(task.title.clone(), 14.0, 600.0, palette.text).grow(1.0))
                        .with(View::text(
                            state_label(&task.state),
                            13.0,
                            400.0,
                            palette.sub,
                        )),
                );
            match &task.state {
                TaskState::Running {
                    done,
                    total,
                    transfer,
                } => {
                    let overall = t!(
                        "overall_progress",
                        done = done,
                        total = total,
                        percent = *done * 100 / (*total).max(1)
                    )
                    .into_owned();
                    block = block.with(progress_row(
                        self,
                        overall,
                        f64::from(*done) / f64::from((*total).max(1)),
                    ));
                    if let Some(progress) = transfer {
                        let ratio = progress
                            .total
                            .filter(|total| *total > 0)
                            .map(|total| progress.done.min(total) as f64 / total as f64);
                        block = block.with(match ratio {
                            Some(ratio) => progress_row(self, transfer_label(*progress), ratio),
                            None => View::row()
                                .gap(16.0)
                                .align_center()
                                .with(
                                    ProgressBarState::indeterminate()
                                        .view(self.theme, self.scale)
                                        .grow(1.0),
                                )
                                .with(View::text(
                                    transfer_label(*progress),
                                    13.0,
                                    400.0,
                                    palette.sub,
                                )),
                        });
                    }
                }
                TaskState::Failed { reason } => {
                    block = block.with(View::text(
                        reason.trim_end().to_owned(),
                        13.0,
                        400.0,
                        palette.sub,
                    ));
                }
                TaskState::Queued | TaskState::Succeeded => {}
            }
            page = page.with(block);
        }
        page
    }

    pub(super) fn settings_view(&mut self, width: f32) -> View {
        let palette = self.theme.palette(self.scale);
        let mut page = View::column().width(width).stretch().with(self.header_icon(
            t!("tab_settings").into_owned(),
            IconName::Settings,
            Vec::new(),
        ));
        page = self.with_notice(page);
        let mut body = View::column().width(width).stretch();

        // 外観
        body = body.with(section(
            palette.sub,
            IconName::Color,
            t!("appearance").into_owned(),
        ));
        let dark = self
            .target_widget(
                Slot::DarkMode,
                self.settings.dark.view(self.theme, self.scale),
            )
            .height(36.0);
        body = body.with(setting_row(
            palette,
            IconName::BrightnessContrast,
            t!("dark_mode").into_owned(),
            None,
            dark,
        ));

        let swatches = self
            .target_widget(
                Slot::ThemeSwatches,
                self.settings.theme_swatches.view(self.theme, self.scale),
            )
            .height(36.0);
        body = body.with(setting_row(
            palette,
            IconName::Color,
            t!("theme_color").into_owned(),
            None,
            swatches,
        ));

        let theme_color = self
            .target_widget(
                Slot::ThemeColor,
                self.settings.theme_color.view(self.theme, self.scale),
            )
            .width(276.0)
            .height(36.0);
        let reset_color = self.icon_button(
            t!("theme_color_reset").into_owned(),
            IconName::Refresh,
            Command::ResetThemeColor,
        );
        body = body.with(setting_row(
            palette,
            IconName::ColorFill,
            t!("theme_color_hex").into_owned(),
            None,
            View::row()
                .gap(8.0)
                .align_center()
                .with(theme_color)
                .with(reset_color),
        ));

        let font_picker = self
            .target_widget(
                Slot::FontPicker,
                self.settings.font_picker.view(self.theme, self.scale),
            )
            .width(320.0)
            .height(36.0);
        body = body.with(setting_row(
            palette,
            IconName::FontPicker,
            t!("font").into_owned(),
            None,
            font_picker,
        ));

        let locale_picker = self
            .target_widget(
                Slot::LocalePicker,
                self.settings.locale_picker.view(self.theme, self.scale),
            )
            .width(320.0)
            .height(36.0);
        body = body.with(setting_row(
            palette,
            IconName::Translate,
            t!("language").into_owned(),
            None,
            locale_picker,
        ));

        // 接続
        body = body.with(section(
            palette.sub,
            IconName::GlobeGrid,
            t!("connection").into_owned(),
        ));
        let token = self
            .target_widget(
                Slot::Token,
                self.settings.token.view(self.theme, self.scale),
            )
            .width(320.0)
            .height(36.0);
        body = body.with(setting_row(
            palette,
            IconName::Key,
            t!("github_token").into_owned(),
            Some(t!("github_token_hint").into_owned()),
            token,
        ));

        let dns = self
            .target_widget(Slot::Dns, self.settings.dns.view(self.theme, self.scale))
            .width(320.0)
            .height(36.0);
        body = body.with(setting_row(
            palette,
            IconName::GlobeGrid,
            t!("dns").into_owned(),
            Some(t!("dns_hint").into_owned()),
            dns,
        ));

        // データ
        body = body.with(section(
            palette.sub,
            IconName::Data,
            t!("data").into_owned(),
        ));
        if launcher_core::portable_root().is_some() {
            let portable = self
                .target_widget(
                    Slot::Portable,
                    self.settings.portable_switch.view(self.theme, self.scale),
                )
                .height(36.0);
            body = body.with(setting_row(
                palette,
                IconName::Archive,
                t!("portable_mode").into_owned(),
                Some(t!("portable_mode_hint").into_owned()),
                portable,
            ));
        }

        let open = self.button_with_icon(
            t!("open").into_owned(),
            IconName::FolderOpen,
            Command::OpenDataDirectory,
            false,
        );
        body = body.with(setting_row(
            palette,
            IconName::Folder,
            t!("data_directory").into_owned(),
            Some(self.services.root().display().to_string()),
            open,
        ));

        // 情報
        body = body.with(section(
            palette.sub,
            IconName::InfoCircle,
            t!("info").into_owned(),
        ));
        body = body.with(self.update_row());
        page.with(body)
    }

    fn update_row(&mut self) -> View {
        let palette = self.theme.palette(self.scale);
        let status = match &self.settings.update {
            UpdateState::Idle => None,
            UpdateState::Checking => Some(t!("checking_update").into_owned()),
            UpdateState::UpToDate => Some(t!("launcher_up_to_date").into_owned()),
            UpdateState::Available(version) => {
                Some(format!("{}: v{version}", t!("update_available")))
            }
            UpdateState::Installing(_) => Some(t!("launcher_updating").into_owned()),
            UpdateState::Applied => Some(t!("launcher_updated").into_owned()),
        };
        let action = match &self.settings.update {
            UpdateState::Idle | UpdateState::UpToDate => Some(self.button_with_icon(
                t!("check_update").into_owned(),
                IconName::Refresh,
                Command::CheckUpdate,
                false,
            )),
            UpdateState::Available(_) => Some(self.button_with_icon(
                t!("update").into_owned(),
                IconName::Download,
                Command::ApplyUpdate,
                true,
            )),
            UpdateState::Checking | UpdateState::Installing(_) | UpdateState::Applied => None,
        };
        let sub = match status {
            Some(status) => format!("v{} · {status}", strings::APP_VERSION),
            None => format!("v{}", strings::APP_VERSION),
        };
        setting_row(
            palette,
            IconName::InfoCircle,
            t!("launcher_version").into_owned(),
            Some(sub),
            action.unwrap_or_else(View::empty),
        )
    }
}

/// 節の見出し。
fn section(color: [f32; 4], icon: IconName, label: String) -> View {
    View::row()
        .pad(24.0, 22.0, 24.0, 4.0)
        .gap(8.0)
        .align_center()
        .with(View::icon(icon, 16.0, color))
        .with(View::text(label, 12.0, 600.0, color))
}

/// アイコン + ラベル (と補助文) + 右端の操作、の1行。
fn setting_row(
    palette: contixion::widgets::Palette,
    icon: IconName,
    label: String,
    sub: Option<String>,
    control: View,
) -> View {
    let mut text =
        View::column()
            .grow(1.0)
            .gap(2.0)
            .with(View::text(label, 14.0, 600.0, palette.text));
    if let Some(sub) = sub {
        text = text.with(View::text(sub, 13.0, 400.0, palette.sub));
    }
    View::row()
        .pad(24.0, 10.0, 24.0, 10.0)
        .gap(12.0)
        .align_center()
        .border_bottom(1.0, palette.card_border)
        .with(View::icon(icon, 18.0, palette.sub))
        .with(text)
        .with(control)
}

fn state_icon(state: &TaskState) -> IconName {
    match state {
        TaskState::Queued => IconName::Clock,
        TaskState::Running { .. } => IconName::ClockPending,
        TaskState::Succeeded => IconName::CheckmarkCircle,
        TaskState::Failed { .. } => IconName::AlertTriangle,
    }
}

fn progress_row(app: &ShellApp, label: String, ratio: f64) -> View {
    let palette = app.theme.palette(app.scale);
    View::row()
        .gap(16.0)
        .align_center()
        .with(
            ProgressBarState::new()
                .with_value(ratio.clamp(0.0, 1.0))
                .view(app.theme, app.scale)
                .grow(1.0),
        )
        .with(View::text(label, 13.0, 400.0, palette.sub))
}

fn state_label(state: &TaskState) -> String {
    match state {
        TaskState::Queued => t!("queued").into_owned(),
        TaskState::Running {
            done,
            total,
            transfer,
        } => transfer.map_or_else(
            || format!("{} {done}/{total}", t!("running")),
            transfer_label,
        ),
        TaskState::Succeeded => t!("succeeded").into_owned(),
        TaskState::Failed { .. } => t!("failed").into_owned(),
    }
}

fn transfer_label(progress: Progress) -> String {
    match progress.total {
        Some(total) if total > 0 => format!(
            "{} / {} ({}%)",
            mib(progress.done),
            mib(total),
            progress.done.min(total) * 100 / total
        ),
        _ => mib(progress.done),
    }
}

fn mib(bytes: u64) -> String {
    let tenths = (u128::from(bytes) * 10 + BYTES_PER_MIB / 2) / BYTES_PER_MIB;
    format!("{}.{} MiB", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::{accent_seed, format_hex_color, parse_hex_color};

    #[test]
    fn hex_color_round_trips() {
        assert_eq!(parse_hex_color("#1558B0"), Some([0x15, 0x58, 0xB0]));
        assert_eq!(parse_hex_color("1558b0"), Some([0x15, 0x58, 0xB0]));
        assert_eq!(parse_hex_color(" #1558B0 "), Some([0x15, 0x58, 0xB0]));
        assert_eq!(parse_hex_color("#1558B"), None);
        assert_eq!(parse_hex_color("#1558B00"), None);
        assert_eq!(parse_hex_color("#GGGGGG"), None);
        assert_eq!(format_hex_color([0x15, 0x58, 0xB0]), "#1558B0");
    }

    #[test]
    fn accent_seed_only_for_custom_color() {
        assert_eq!(accent_seed(None), None);
        assert_eq!(accent_seed(Some("#1558B0")), None);
        assert_eq!(accent_seed(Some("#1558b0")), None);
        assert_eq!(accent_seed(Some("1558B0")), None);
        assert_eq!(accent_seed(Some("#GGGGGG")), None);
        assert_eq!(
            accent_seed(Some("#FF8000")),
            Some([1.0, 128.0 / 255.0, 0.0, 1.0])
        );
    }
}
