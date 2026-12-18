//! Shared embedded PNG window icon helper for `egui::ViewportBuilder`.

/// Decode an embedded PNG icon into `egui::IconData`, logging a warning on failure.
pub fn load_window_icon(png_bytes: &[u8], app_name: &str) -> Option<egui::IconData> {
    match eframe::icon_data::from_png_bytes(png_bytes) {
        Ok(icon) => Some(icon),
        Err(error) => {
            log::warn!("Could not decode {app_name} window icon: {error}");
            None
        }
    }
}

/// Attach an embedded PNG icon to `viewport` when decoding succeeds.
pub fn apply_window_icon(viewport: egui::ViewportBuilder, png_bytes: &[u8], app_name: &str) -> egui::ViewportBuilder {
    match load_window_icon(png_bytes, app_name) {
        Some(icon) => viewport.with_icon(icon),
        None => viewport,
    }
}
