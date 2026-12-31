pub mod desktop;
pub mod login;
#[cfg(feature = "desktop")]
pub mod updates;
#[cfg(feature = "desktop")]
pub mod usage;
pub mod vault;

pub type Result<T> = std::result::Result<T, String>;
