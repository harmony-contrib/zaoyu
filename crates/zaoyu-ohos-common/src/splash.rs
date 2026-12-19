//! Minimal full-bleed brand-color startup splash painted while async startup (fonts/grants) finishes.
//!
//! The motif must sit exactly where HarmonyOS drew `startWindowIllustration` (and where ArkTS
//! `EditorHostSurface` keeps it) so the hand-off from the system launch window to the app is
//! seamless. [`start_window_motif`] is the single shared geometry formula; it mirrors
//! `startWindowMotifLayout` in `packages/ability-host/src/main/ets/EditorHostSurface.ets`.

/// Fixed top margin (vp) HarmonyOS reserves above the launch-window illustration zone.
pub const ILLUSTRATION_TOP_MARGIN_VP: f32 = 36.0;
/// Fraction of the full window height occupied by the illustration zone; the remainder is the
/// (optional) branding zone, which stays reserved even when no branding image is configured.
pub const ILLUSTRATION_ZONE_FRACTION: f32 = 0.70;
/// Illustration side as a fraction of `min(window_height / 2, window_width)`.
pub const ILLUSTRATION_SCALE: f32 = 0.80;

/// Window measurements in physical pixels, as reported by the window manager.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowMetrics {
    /// Full window width (`windowRect.width`).
    pub window_width: f32,
    /// Full window height including system decorations (`windowRect.height`).
    pub window_height: f32,
    /// Height of the system title bar / decor above the drawable content (`drawableRect.top`).
    /// `0` on fullscreen and tablet windows.
    pub decor_height: f32,
}

/// Square motif placement in content-area coordinates (origin at the drawable top-left).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotifLayout {
    pub center_x: f32,
    pub center_y: f32,
    pub side: f32,
}

/// Compute the launch-window illustration placement.
///
/// All lengths are in one unit (egui points == vp in practice); `vp_per_unit` converts the fixed
/// vp margin into that unit (`1.0` when working in vp) and `asset_side` is the illustration's
/// native pixel size already converted to the same unit (images are never upscaled).
pub fn start_window_motif(window: WindowMetrics, vp_per_unit: f32, asset_side: f32) -> MotifLayout {
    let width = window.window_width.max(0.0);
    let height = window.window_height.max(0.0);
    let decor = window.decor_height.clamp(0.0, height);
    let zone_top = ILLUSTRATION_TOP_MARGIN_VP * vp_per_unit;
    let zone_bottom = (height * ILLUSTRATION_ZONE_FRACTION).max(zone_top);
    let mut side = (height / 2.0).min(width) * ILLUSTRATION_SCALE;
    if asset_side > 0.0 {
        side = side.min(asset_side);
    }
    MotifLayout { center_x: width / 2.0, center_y: (zone_top + zone_bottom) / 2.0 - decor, side: side.max(0.0) }
}

/// Like [`start_window_motif`] but in physical pixels: `vpr` is the display's virtual pixel ratio
/// (px per vp) and `asset_px` the illustration's native pixel size.
pub fn start_window_motif_px(window: WindowMetrics, vpr: f32, asset_px: f32) -> MotifLayout {
    start_window_motif(window, vpr.max(f32::EPSILON), asset_px)
}

#[cfg(target_env = "ohos")]
// The thread-local below is already `const`-initialized; clippy 1.99 still reports it.
#[allow(clippy::missing_const_for_thread_local)]
mod window_source {
    use std::cell::RefCell;

    use super::WindowMetrics;

    thread_local! {
        static APP: RefCell<Option<openharmony_ability::OpenHarmonyApp>> = const { RefCell::new(None) };
    }

    /// Remember the ability so the splash can read the main window's real geometry.
    pub fn track_window(app: &openharmony_ability::OpenHarmonyApp) {
        APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    }

    /// Main window metrics in physical pixels, if the window manager has reported them yet.
    pub fn main_window_metrics() -> Option<WindowMetrics> {
        APP.with(|slot| {
            let slot = slot.borrow();
            let app = slot.as_ref()?;
            let outer = app.outer_rect_for(0);
            if outer.width <= 0 || outer.height <= 0 {
                return None;
            }
            let inner = app.inner_rect_for(0);
            Some(WindowMetrics {
                window_width: outer.width as f32,
                window_height: outer.height as f32,
                decor_height: (inner.top - outer.top).max(0) as f32,
            })
        })
    }
}

#[cfg(target_env = "ohos")]
pub use window_source::{main_window_metrics, track_window};

/// Render a full-screen brand-color splash with the launch motif placed exactly like HarmonyOS's
/// launch window (`start_window.json`) and ArkTS `EditorHostSurface`.
///
/// Call [`track_window`] once with the ability before `eframe::run_native` so the real window
/// geometry is available; otherwise the content area is used with no decor offset.
#[cfg(target_env = "ohos")]
pub fn paint_startup_splash(ui: &mut egui::Ui, motif_png: &[u8], app_id: &str, bg: egui::Color32, error: Option<&str>) {
    let ivory = egui::Color32::from_rgb(0xF6, 0xED, 0xD7);

    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(bg)).show(ui, |ui| {
        let rect = ui.max_rect();
        let key = egui::Id::unique(("zaoyu_splash_motif", app_id));
        let texture = ui.ctx().data(|data| data.get_temp::<egui::TextureHandle>(key)).or_else(|| {
            let icon = eframe::icon_data::from_png_bytes(motif_png).ok()?;
            let size = [usize::try_from(icon.width).ok()?, usize::try_from(icon.height).ok()?];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
            let handle = ui.ctx().load_texture(format!("{app_id}-splash-motif"), image, egui::TextureOptions::LINEAR);
            ui.ctx().data_mut(|data| data.insert_temp(key, handle.clone()));
            Some(handle)
        });

        let ppp = ui.ctx().pixels_per_point().max(f32::EPSILON);
        let native_ppp = ui.ctx().input(|input| input.viewport().native_pixels_per_point).unwrap_or(ppp);
        let asset_px = texture.as_ref().map_or(0.0, |texture| texture.size()[0] as f32);
        let layout = match main_window_metrics() {
            Some(window) => {
                let px = start_window_motif_px(window, native_ppp, asset_px);
                MotifLayout { center_x: px.center_x / ppp, center_y: px.center_y / ppp, side: px.side / ppp }
            }
            None => start_window_motif(
                WindowMetrics { window_width: rect.width(), window_height: rect.height(), decor_height: 0.0 },
                native_ppp / ppp,
                asset_px / ppp,
            ),
        };
        let center = egui::pos2(rect.min.x + layout.center_x, rect.min.y + layout.center_y);
        let motif_rect = egui::Rect::from_center_size(center, egui::vec2(layout.side, layout.side));
        if let Some(texture) = texture {
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(texture.id(), motif_rect, uv, egui::Color32::WHITE);
        }

        if let Some(message) = error {
            let text_pos = egui::pos2(rect.center().x, (motif_rect.max.y + 24.0).min(rect.max.y - 24.0));
            ui.painter().text(text_pos, egui::Align2::CENTER_TOP, message, egui::FontId::proportional(14.0), ivory);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{MotifLayout, WindowMetrics, start_window_motif, start_window_motif_px};

    fn approx(actual: MotifLayout, expected: MotifLayout) {
        let close = |a: f32, b: f32| (a - b).abs() < 0.05;
        assert!(
            close(actual.center_x, expected.center_x) && close(actual.center_y, expected.center_y) && close(actual.side, expected.side),
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn matches_matebook_default_freeform_window_in_px() {
        // HAD-W32 2in1 default freeform window: 2573x1447 px, VPR 1.9, 70 px title bar.
        let window = WindowMetrics { window_width: 2573.0, window_height: 1447.0, decor_height: 70.0 };
        let layout = start_window_motif_px(window, 1.9, 640.0);
        // Zone [68.4, 1012.9] px -> center 540.65 px from the window top, 470.65 px in content.
        approx(layout, MotifLayout { center_x: 1286.5, center_y: 470.65, side: 578.8 });
    }

    #[test]
    fn vp_and_px_formulas_agree() {
        let vpr = 1.9;
        let px = WindowMetrics { window_width: 2432.0, window_height: 1628.0, decor_height: 70.0 };
        let vp = WindowMetrics {
            window_width: px.window_width / vpr,
            window_height: px.window_height / vpr,
            decor_height: px.decor_height / vpr,
        };
        let a = start_window_motif_px(px, vpr, 640.0);
        let b = start_window_motif(vp, 1.0, 640.0 / vpr);
        approx(MotifLayout { center_x: a.center_x / vpr, center_y: a.center_y / vpr, side: a.side / vpr }, b);
    }

    #[test]
    fn caps_side_at_native_asset_size_on_large_windows() {
        let window = WindowMetrics { window_width: 3840.0, window_height: 2160.0, decor_height: 0.0 };
        let layout = start_window_motif_px(window, 1.9, 640.0);
        assert!((layout.side - 640.0).abs() < f32::EPSILON);
        approx(layout, MotifLayout { center_x: 1920.0, center_y: (68.4 + 1512.0) / 2.0, side: 640.0 });
    }

    #[test]
    fn narrow_portrait_window_is_width_bound() {
        let window = WindowMetrics { window_width: 360.0, window_height: 780.0, decor_height: 0.0 };
        let layout = start_window_motif(window, 1.0, 0.0);
        approx(layout, MotifLayout { center_x: 180.0, center_y: (36.0 + 546.0) / 2.0, side: 288.0 });
    }

    #[test]
    fn degenerate_windows_stay_finite() {
        let window = WindowMetrics { window_width: 0.0, window_height: 0.0, decor_height: 40.0 };
        let layout = start_window_motif(window, 1.0, 100.0);
        assert!(layout.side.abs() < f32::EPSILON);
        assert!(layout.center_x.is_finite() && layout.center_y.is_finite());
    }
}
