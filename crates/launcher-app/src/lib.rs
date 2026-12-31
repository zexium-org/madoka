//! GUI 非依存の共通部と contixion 殻。

pub mod deeplink;
pub mod i18n;
pub mod logging;
pub mod ops;
pub mod shell;
pub mod strings;

rust_i18n::i18n!("locales", fallback = "ja");
