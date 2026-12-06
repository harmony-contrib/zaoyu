//! Pixrune HarmonyOS platform boundary.

use craft_pixrune as framework;

#[cfg(feature = "ohos-control")]
#[path = "../../../../shared/control_endpoint.rs"]
mod control_endpoint;
mod display;
mod files;
mod logging;
#[path = "../../../../shared/ohos_files.rs"]
mod picker;
mod runtime;
mod services;

pub(super) use runtime::start;
