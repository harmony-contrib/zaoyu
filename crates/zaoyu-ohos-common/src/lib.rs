//! Shared OpenHarmony runtime utilities for Zaoyu ability crates.
#![forbid(unsafe_code)]

pub mod config;
pub mod grant_io;
pub mod url;

#[cfg(target_env = "ohos")]
pub mod clipboard;
#[cfg(target_env = "ohos")]
pub mod fonts;
#[cfg(target_env = "ohos")]
pub mod gpu;
#[cfg(target_env = "ohos")]
pub mod grants;
#[cfg(target_env = "ohos")]
pub mod icon;
#[cfg(target_env = "ohos")]
pub mod splash;
