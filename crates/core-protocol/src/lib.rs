//! Platform-neutral M2 protocol contracts.
//! Formatting is checked by the repository's pinned stable Rust CI toolchain.
//!
//! Cryptographic wire encoders and concrete socket adapters are injected at
//! explicit boundaries. This crate never stores account credentials or
//! implements hidden network access.

#![forbid(unsafe_code)]

pub mod catalog;
pub mod danmaku;
pub mod device;
pub mod signing;
pub mod transport;
pub mod v103_sign;
pub mod verify;

pub use catalog::{
    CatalogAlbum, CatalogAlbumSeason, CatalogCategories, CatalogCategoryBook,
    CatalogCategoryFilterGroup, CatalogCategoryFilterOption, CatalogCategoryLandingCursor,
    CatalogCategoryLandingOptions, CatalogCategoryLandingPage,
    CatalogCategoryLandingRequestOptions, CatalogDiscoverChange, CatalogDiscoverChannel,
    CatalogDiscoverContinuation, CatalogDiscoverOptions, CatalogDiscoverResolvedOptions,
    CatalogDiscoverTab, CatalogEpisode, CatalogHotBoard, CatalogHotItem, CatalogHotSearch,
    CatalogHotTopic, CatalogNewRelease, CatalogNewReleasesOptions, CatalogNewReleasesPage,
    CatalogNovel, CatalogPerson, CatalogPersonWork, CatalogPersonWorksCursor,
    CatalogPersonWorksPage, CatalogPersonWorksResult, CatalogPersonWorksTab, CatalogRankBoard,
    CatalogRankChange, CatalogRankContent, CatalogRankGroup, CatalogRankItem, CatalogRankPage,
    CatalogRankRowsOptions, CatalogSecondaryInfo, CatalogSeriesBatchPlan,
    CatalogSeriesBatchRequestBudget, CatalogSeriesDetail, CatalogSeriesRecommendations,
    CatalogShortFilterCursor, CatalogShortFilterOption, CatalogShortFilterOptions,
    CatalogShortFilterPage, CatalogShortFilterResolvedOptions, CatalogShortFilterResult,
    CatalogShortFilterRow, CatalogShortRankCursor, CatalogShortRankItem, CatalogShortRankOptions,
    CatalogShortRankPage, CatalogShortRankResolvedOptions, CatalogShortRankResponse,
    CatalogSuggestion, V103CatalogProtocol,
};
pub use danmaku::{Danmaku, DanmakuCursor, DanmakuOptions, DanmakuPage, DanmakuResolvedOptions};
pub use device::{
    DeviceProtocol, DeviceRecoveryGate, DeviceRecoveryPermit, ProfileStore,
    RegistrationEnvelopeEncoder, RegistrationResult, V103DeviceProtocol,
    V103RegistrationEnvelopeEncoder, is_v103_device_rejection, parse_registration_response,
    replace_profile_transactionally,
};
pub use signing::{Signature, SignatureBackend, SigningFamily, SigningInput, V103Signer};
pub use transport::{
    CancellationToken, HttpClient, HttpRequest, HttpResponse, RedirectPolicy, RequestBudget,
    RoundTripper, TransportLimits,
};
pub use v103_sign::V103BuiltinSignatureBackend;
