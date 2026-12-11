//! Built-in providers shipped with huffi.
//!
//! These are the concrete [`Provider`](crate::engine::provider::Provider)
//! implementations bundled with huffi. They are re-exported from
//! [`crate::engine::provider`] so they can be registered on a
//! [`ProviderCollection`](crate::engine::provider::ProviderCollection) by name.

pub mod actions;
pub mod ai;
pub mod calculator;
pub mod cliphist;
pub mod desktop;
pub mod files;
pub mod home_assistant;
pub mod meta;
pub mod nerdfont;
pub mod nix;
pub mod providers;
pub mod runner;
pub mod test_provider;
pub mod unicode;

pub use actions::ActionsProvider;
pub use ai::AiProvider;
pub use calculator::CalculatorProvider;
pub use cliphist::CliphistProvider;
pub use desktop::DesktopEntryProvider;
pub use files::FilesProvider;
pub use home_assistant::HomeAssistantProvider;
pub use meta::MetaProvider;
pub use nerdfont::NerdfontProvider;
pub use nix::NixRunProvider;
pub use providers::ProvidersProvider;
pub use runner::RunnerProvider;
pub use test_provider::TestProvider;
pub use unicode::UnicodeProvider;
