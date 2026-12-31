pub mod au2pkg;
mod aviutl;
mod aviutl2;
mod beutl;
mod beutl_store;
mod cache;
mod dns;
mod drive;
mod error;
mod fetch;
mod freya;
mod history;
mod http;
mod macutl;
mod neoutl;
mod provider;
mod recipe;
mod registry;
mod release;
mod svvm;
mod updater;
mod ymm4;
mod zerium;

pub use aviutl::{AviutlProvider, parse_apm_packages, parse_aviutl_addons, parse_aviutl_apps};
pub use aviutl2::{
    Aviutl2Provider, parse_aviutl2_app, parse_aviutl2_catalog, parse_aviutl2_history,
    parse_aviutl2_manifest,
};
pub use beutl::BeutlProvider;
pub use beutl_store::parse_beutl_catalog;
pub use cache::{CACHE_TTL, load_any, load_fresh, store as store_catalog};
pub use dns::{ADGUARD_DNS, Dns};
pub use error::ProviderError;
pub use fetch::ReqwestFetcher;
pub use freya::FreyaProvider;
pub use http::{Http, HttpError, ReqwestHttp};
pub use macutl::MacutlProvider;
pub use neoutl::NeoutlProvider;
pub use provider::{Provider, Versions};
pub use registry::{MadokaProvider, has_catalog, has_provider};
pub use svvm::{SvvmProvider, parse_svvm_catalog};
pub use updater::SelfUpdater;
pub use ymm4::{Ymm4Provider, parse_ymm4_catalog};
pub use zerium::ZeriumProvider;
