use launcher_core::{AppSelection, AppVersion, Artifact, InstallPlan, Kind, Package};

use crate::{
    Aviutl2Provider, AviutlProvider, BeutlProvider, FreyaProvider, Http, MacutlProvider,
    NeoutlProvider, Provider, ProviderError, SvvmProvider, Versions, Ymm4Provider, ZeriumProvider,
};

/// Kinds for which `MadokaProvider::for_kind` returns a provider.
#[must_use]
pub const fn has_provider(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Aviutl
            | Kind::Aviutl2
            | Kind::Ymm4
            | Kind::Neoutl
            | Kind::Freya
            | Kind::Macutl
            | Kind::Zerium
            | Kind::Svvm
            | Kind::Beutl
    )
}

/// Kinds whose `Provider::catalog` returns packages.
#[must_use]
pub const fn has_catalog(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Aviutl | Kind::Aviutl2 | Kind::Ymm4 | Kind::Svvm | Kind::Beutl
    )
}

/// Dispatches `Provider` calls by `Kind`. `Provider` is not object-safe.
pub enum MadokaProvider<H> {
    Aviutl(AviutlProvider<H>),
    Aviutl2(Aviutl2Provider<H>),
    Ymm4(Ymm4Provider<H>),
    Neoutl(NeoutlProvider<H>),
    Freya(FreyaProvider<H>),
    Macutl(MacutlProvider<H>),
    Zerium(ZeriumProvider<H>),
    Svvm(SvvmProvider<H>),
    Beutl(BeutlProvider<H>),
}

impl<H: Http> MadokaProvider<H> {
    /// # Errors
    ///
    /// Returns `ProviderError::NoProvider` when `kind` has no provider.
    /// Every current `Kind` has one.
    pub const fn for_kind(kind: Kind, http: H) -> Result<Self, ProviderError> {
        match kind {
            Kind::Aviutl => Ok(Self::Aviutl(AviutlProvider::new(http))),
            Kind::Aviutl2 => Ok(Self::Aviutl2(Aviutl2Provider::new(http))),
            Kind::Ymm4 => Ok(Self::Ymm4(Ymm4Provider::new(http))),
            Kind::Neoutl => Ok(Self::Neoutl(NeoutlProvider::new(http))),
            Kind::Freya => Ok(Self::Freya(FreyaProvider::new(http))),
            Kind::Macutl => Ok(Self::Macutl(MacutlProvider::new(http))),
            Kind::Zerium => Ok(Self::Zerium(ZeriumProvider::new(http))),
            Kind::Svvm => Ok(Self::Svvm(SvvmProvider::new(http))),
            Kind::Beutl => Ok(Self::Beutl(BeutlProvider::new(http))),
        }
    }
}

macro_rules! dispatch {
    ($self:expr, $provider:ident => $call:expr) => {
        match $self {
            Self::Aviutl($provider) => $call,
            Self::Aviutl2($provider) => $call,
            Self::Ymm4($provider) => $call,
            Self::Neoutl($provider) => $call,
            Self::Freya($provider) => $call,
            Self::Macutl($provider) => $call,
            Self::Zerium($provider) => $call,
            Self::Svvm($provider) => $call,
            Self::Beutl($provider) => $call,
        }
    };
}

impl<H: Http> Provider for MadokaProvider<H> {
    fn kind(&self) -> Kind {
        dispatch!(self, provider => provider.kind())
    }

    async fn app_versions(&self) -> Result<Vec<AppVersion>, ProviderError> {
        dispatch!(self, provider => provider.app_versions().await)
    }

    async fn versions(&self) -> Result<Versions, ProviderError> {
        dispatch!(self, provider => provider.versions().await)
    }

    async fn catalog(&self) -> Result<Vec<Package>, ProviderError> {
        dispatch!(self, provider => provider.catalog().await)
    }

    fn plan_install_app(
        &self,
        version: &AppVersion,
        selection: AppSelection,
    ) -> Result<Vec<Artifact>, ProviderError> {
        dispatch!(self, provider => provider.plan_install_app(version, selection))
    }

    async fn plan_install_package(&self, package: &Package) -> Result<InstallPlan, ProviderError> {
        dispatch!(self, provider => provider.plan_install_package(package).await)
    }
}
