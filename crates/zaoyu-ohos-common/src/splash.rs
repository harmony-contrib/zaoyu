//! Minimal full-bleed brand-color startup splash painted while async startup (fonts/grants) finishes.

/// Render a full-screen brand-color splash with a large centered transparent motif matching
/// HarmonyOS's launch window (`start_window.json`) and ArkTS `EditorHostSurface`.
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

        let side = 300.0_f32.min(rect.width().min(rect.height()) * 0.65);
        let motif_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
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
