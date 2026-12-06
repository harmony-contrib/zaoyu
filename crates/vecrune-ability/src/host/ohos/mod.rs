//! OpenHarmony lifecycle and operating-system services.

use craft as framework;

mod clipboard;
#[cfg(feature = "ohos-control")]
#[path = "../../../../shared/control_endpoint.rs"]
mod control_endpoint;
mod files;
mod logging;
#[path = "../../../../shared/ohos_files.rs"]
mod picker;
mod policy;
mod runtime;
mod screen;
mod services;

pub(super) use runtime::start;
