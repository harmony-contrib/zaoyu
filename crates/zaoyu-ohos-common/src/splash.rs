//! Unified Zaoyu studio startup splash painted while async startup (fonts/grants) finishes.

/// Render a dark studio splash matching HarmonyOS's `#111316` launch window and warm ivory typography.
pub fn paint_startup_splash(
    ui: &mut egui::Ui,
    icon_png: &[u8],
    name: &str,
    subtitle: &str,
    accent: egui::Color32,
    status: &str,
    is_error: bool,
) {
    let bg = egui::Color32::from_rgb(0x11, 0x13, 0x16);
    let card_bg = egui::Color32::from_rgb(0x17, 0x1A, 0x1F);
    let border = egui::Color32::from_rgb(0x28, 0x2C, 0x34);
    let ivory = egui::Color32::from_rgb(0xF6, 0xED, 0xD7);
    let muted = egui::Color32::from_rgb(0x8E, 0x95, 0xA0);

    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(bg)).show(ui, |ui| {
        let rect = ui.max_rect();
        let card_size = egui::vec2(368.0, 244.0);
        let card_rect = egui::Rect::from_center_size(rect.center(), card_size);
        let painter = ui.painter();
        painter.rect_filled(card_rect, 18.0, card_bg);
        painter.rect_stroke(card_rect, 18.0, egui::Stroke::new(1.0, border), egui::StrokeKind::Inside);
        let bar_rect = egui::Rect::from_min_size(card_rect.min + egui::vec2(20.0, 0.0), egui::vec2(card_size.x - 40.0, 3.0));
        painter.rect_filled(bar_rect, 2.0, accent);

        let key = egui::Id::unique(("zaoyu_splash_icon", name));
        let texture = ui.ctx().data(|data| data.get_temp::<egui::TextureHandle>(key)).or_else(|| {
            let icon = eframe::icon_data::from_png_bytes(icon_png).ok()?;
            let size = [usize::try_from(icon.width).ok()?, usize::try_from(icon.height).ok()?];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
            let handle = ui.ctx().load_texture(format!("{name}-splash-icon"), image, egui::TextureOptions::LINEAR);
            ui.ctx().data_mut(|data| data.insert_temp(key, handle.clone()));
            Some(handle)
        });

        let inner = card_rect.shrink2(egui::vec2(24.0, 24.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Center)), |ui| {
            ui.add_space(8.0);
            if let Some(texture) = texture {
                let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(68.0, 68.0), egui::Sense::hover());
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter().image(texture.id(), icon_rect, uv, egui::Color32::WHITE);
            }
            ui.add_space(14.0);
            ui.label(egui::RichText::new(name).size(22.0).strong().color(ivory));
            ui.add_space(3.0);
            ui.label(egui::RichText::new(subtitle).size(12.5).color(accent));
            ui.add_space(18.0);
            if is_error {
                ui.label(egui::RichText::new(status).size(12.5).color(egui::Color32::from_rgb(0xFF, 0x7A, 0x85)));
            } else {
                ui.horizontal(|ui| {
                    let approx = (status.chars().count() as f32 * 6.4 + 28.0).min(ui.available_width());
                    ui.add_space(((ui.available_width() - approx) * 0.5).max(0.0));
                    ui.spinner();
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(status).size(12.5).color(muted));
                });
            }
        });
    });
}
