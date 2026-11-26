//! Compile-time full-screen modules: interactive settings and read-only views.

pub mod about;
pub mod clock;
pub mod registry;
pub mod rows;
pub mod settings;

pub use about::AboutModule;
pub use clock::ClockModule;
pub use registry::{Module, ModuleCtx, Registry};
pub use settings::SettingsModule;
