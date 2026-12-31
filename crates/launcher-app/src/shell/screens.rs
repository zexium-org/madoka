//! 一覧以外の画面 (段2スライスA: Settings / Tasks。NewInstance は別モジュール、Edit は別モジュール)。
//!
//! 設定項目は1行1項目・保存は項目ごとに1つ。主操作の重複は置かない。

use contixion::widget::Widgets;
use contixion::widgets::view::View;
use contixion::widgets::{
    MenuItemData, MenuState, PickerState, ProgressBarState, SwitchState, TextFieldState,
};
use launcher_core::{Progress, TaskState};
use rust_i18n::t;

use super::{Command, ShellApp, Slot};
use crate::i18n::Locale;
use crate::ops::Services;
use crate::strings;

/// 既定のテーマ色。iced 版 `theme_palette::DEFAULT_THEME_HEX` と同値
/// (あちらは bin 側モジュールで lib から参照できない)。
pub(super) const DEFAULT_THEME_HEX: &str = "#1558B0";

/// テーマ色プリセット `(ラベルキー, hex)`。iced 版 `theme_palette::PRESETS` と同値。
pub(super) const THEME_PRESETS: &[(&str, &str)] = &[
    ("theme_color_trust_blue", "#1558B0"),
    ("theme_color_indigo", "#3F51B5"),
    ("theme_color_teal", "#006A6A"),
    ("theme_color_emerald", "#146C2E"),
    ("theme_color_amber", "#8C5000"),
    ("theme_color_crimson", "#BA1A1A"),
];

const BYTES_PER_MIB: u128 = 1_048_576;
const LABEL_W: f32 = 200.0;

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
    pub(super) update: UpdateState,
}

impl SettingsState {
    pub(super) fn new(services: &Services, dark: bool) -> Self {
        let mut state = Self {
            token: TextFieldState::new(services.token().unwrap_or_default())
                .with_label(t!("github_token").into_owned())
                .with_placeholder(t!("github_token_hint").into_owned()),
            dns: TextFieldState::new(
                services
                    .dns_servers()
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            )
            .with_label(t!("dns").into_owned())
            .with_placeholder(t!("dns_hint").into_owned()),
            theme_color: TextFieldState::new(services.theme_color().unwrap_or(DEFAULT_THEME_HEX))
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
            locale: services.locale(),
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

/// `#RRGGBB` を読む。iced 版 `theme_palette::parse_hex_color` と同じ受理範囲。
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
        let title = format!("{} ({})", t!("tab_tasks"), tasks.len());
        let mut page = View::column()
            .width(width)
            .with(self.header(title, Vec::new()));
        page = self.with_notice(page);
        if tasks.is_empty() {
            return page.with(View::column().pad(24.0, 16.0, 24.0, 0.0).with(View::text(
                t!("no_tasks").into_owned(),
                14.0,
                400.0,
                palette.sub,
            )));
        }
        // 新しいものを上に (iced 版と同じ)。
        for task in tasks.iter().rev() {
            let mut block = View::column()
                .pad(24.0, 12.0, 24.0, 12.0)
                .gap(8.0)
                .border_bottom(1.0, palette.card_border)
                .with(
                    View::row()
                        .gap(16.0)
                        .align_center()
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
                                    ProgressBarState::indeterminate().view(self.theme, self.scale),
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
        let mut page = View::column()
            .width(width)
            .with(self.header(t!("tab_settings").into_owned(), Vec::new()));
        page = self.with_notice(page);

        // 外観: ダークモード / テーマ色 / フォント
        let dark = self
            .target_widget(
                Slot::DarkMode,
                self.settings.dark.view(self.theme, self.scale),
            )
            .height(36.0);
        page = page.with(setting_row(
            palette.text,
            t!("dark_mode").into_owned(),
            dark,
        ));

        let current = parse_hex_color(&self.settings.theme_color.input.text);
        let mut presets = View::row().gap(8.0).align_center();
        for (index, (key, hex)) in THEME_PRESETS.iter().enumerate() {
            let selected = current == parse_hex_color(hex);
            let button = self.button(
                t!(*key).into_owned(),
                Command::ThemeColorPreset(index),
                selected,
            );
            presets = presets.with(button);
        }
        page = page.with(setting_row(
            palette.text,
            t!("theme_color").into_owned(),
            presets,
        ));

        let theme_color = self
            .target_widget(
                Slot::ThemeColor,
                self.settings.theme_color.view(self.theme, self.scale),
            )
            .width(180.0)
            .height(36.0);
        let save_color = self.button(t!("save").into_owned(), Command::SaveThemeColor, false);
        let reset_color = self.button(
            t!("theme_color_reset").into_owned(),
            Command::ResetThemeColor,
            false,
        );
        page = page.with(setting_row(
            palette.text,
            t!("theme_color_hex").into_owned(),
            View::row()
                .gap(8.0)
                .align_center()
                .with(theme_color)
                .with(save_color)
                .with(reset_color),
        ));

        let font_picker = self
            .target_widget(
                Slot::FontPicker,
                self.settings.font_picker.view(self.theme, self.scale),
            )
            .width(320.0)
            .height(36.0);
        page = page.with(setting_row(
            palette.text,
            t!("font").into_owned(),
            font_picker,
        ));

        // 言語
        let mut locales = View::row().gap(8.0).align_center();
        for (index, locale) in Locale::ALL.iter().enumerate() {
            let button = self.button(
                locale.label().to_owned(),
                Command::Locale(index),
                *locale == self.settings.locale,
            );
            locales = locales.with(button);
        }
        page = page.with(setting_row(
            palette.text,
            t!("language").into_owned(),
            locales,
        ));

        // ネットワーク: token / DNS
        let token = self
            .target_widget(
                Slot::Token,
                self.settings.token.view(self.theme, self.scale),
            )
            .width(360.0)
            .height(36.0);
        let save_token = self.button(t!("save").into_owned(), Command::SaveToken, false);
        page = page.with(setting_row(
            palette.text,
            t!("github_token").into_owned(),
            View::row()
                .gap(8.0)
                .align_center()
                .with(token)
                .with(save_token),
        ));

        let dns = self
            .target_widget(Slot::Dns, self.settings.dns.view(self.theme, self.scale))
            .width(360.0)
            .height(36.0);
        let save_dns = self.button(t!("save").into_owned(), Command::SaveDns, false);
        page = page.with(setting_row(
            palette.text,
            t!("dns").into_owned(),
            View::row().gap(8.0).align_center().with(dns).with(save_dns),
        ));

        // システム: ポータブル (対応環境のみ) / データDir / 更新
        if launcher_core::portable_root().is_some() {
            let portable = self
                .target_widget(
                    Slot::Portable,
                    self.settings.portable_switch.view(self.theme, self.scale),
                )
                .height(36.0);
            page = page.with(setting_row(
                palette.text,
                t!("portable_mode").into_owned(),
                portable,
            ));
        }

        let open = self.button(
            t!("open_folder").into_owned(),
            Command::OpenDataDirectory,
            false,
        );
        page = page.with(setting_row(
            palette.text,
            t!("data_directory").into_owned(),
            View::row()
                .gap(12.0)
                .align_center()
                .with(View::text(
                    self.services.root().display().to_string(),
                    13.0,
                    400.0,
                    palette.sub,
                ))
                .with(open),
        ));

        page.with(self.update_row())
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
            UpdateState::Idle | UpdateState::UpToDate => {
                Some(self.button(t!("check_update").into_owned(), Command::CheckUpdate, false))
            }
            UpdateState::Available(_) => {
                Some(self.button(t!("update").into_owned(), Command::ApplyUpdate, true))
            }
            UpdateState::Checking | UpdateState::Installing(_) | UpdateState::Applied => None,
        };
        let mut control = View::row().gap(12.0).align_center().with(View::text(
            format!("v{}", strings::APP_VERSION),
            13.0,
            400.0,
            palette.sub,
        ));
        if let Some(status) = status {
            control = control.with(View::text(status, 13.0, 400.0, palette.sub));
        }
        if let Some(action) = action {
            control = control.with(action);
        }
        setting_row(palette.text, t!("launcher_version").into_owned(), control)
    }
}

/// ラベル列 + 操作列の1行。
fn setting_row(label_color: [f32; 4], label: String, control: View) -> View {
    View::row()
        .pad(24.0, 10.0, 24.0, 10.0)
        .gap(16.0)
        .align_center()
        .with(View::text(label, 14.0, 600.0, label_color).width(LABEL_W))
        .with(control)
}

fn progress_row(app: &ShellApp, label: String, ratio: f64) -> View {
    let palette = app.theme.palette(app.scale);
    View::row()
        .gap(16.0)
        .align_center()
        .with(
            ProgressBarState::new()
                .with_value(ratio.clamp(0.0, 1.0))
                .view(app.theme, app.scale),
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
