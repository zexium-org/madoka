//! GUI 非依存の共通部と contixion 殻。
//!
//! iced 版 (`Madoka-Launcher`) と contixion 版 (`Madoka-Launcher-Contixion`) は
//! この lib を共有する。移行完了 (段4) で iced 版を削除する。

pub mod deeplink;
pub mod i18n;
pub mod logging;
pub mod ops;
pub mod shell;
pub mod strings;

rust_i18n::i18n!("locales", fallback = "ja");

/// iced 版 bin からも同じ翻訳 backend を使うための包み。
/// `rust_i18n::t!` は呼び出し側 crate root の backend を参照するため、
/// bin 側で直接使うと別 backend になる。
#[macro_export]
macro_rules! tr {
    ($key:expr) => {
        $crate::translate($key)
    };
    ($key:expr, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::translate_args(
            $key,
            &[$((stringify!($name), format!("{}", $value))),+],
        )
    };
}

/// `key` の翻訳。引数なし。
#[must_use]
pub fn translate(key: &str) -> std::borrow::Cow<'_, str> {
    rust_i18n::t!(key)
}

/// `key` の翻訳。`%{name}` を `args` で置換する。
#[must_use]
pub fn translate_args(key: &str, args: &[(&str, String)]) -> std::borrow::Cow<'static, str> {
    let mut text = rust_i18n::t!(key).into_owned();
    for (name, value) in args {
        text = text.replace(&format!("%{{{name}}}"), value);
    }
    std::borrow::Cow::Owned(text)
}
