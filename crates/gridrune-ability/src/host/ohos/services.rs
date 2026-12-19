//! GridCraft's existing host service hooks, backed by OpenHarmony Ability plugins.

use super::{clipboard::Clipboard, files};
use gridcraft_ui_egui::{Inbox, Services};
use openharmony_ability::OpenHarmonyApp;
use std::sync::Arc;

pub fn build(ability: &OpenHarmonyApp, grants: &Arc<files::Grants>, ctx: &egui::Context) -> (Services, Clipboard) {
    let inbox = Inbox::default();
    let open_inbox = Arc::clone(&inbox);
    let open_ability = ability.clone();
    let open_grants = Arc::clone(grants);
    let open_ctx = ctx.clone();
    let picture_ability = ability.clone();
    let picture_grants = Arc::clone(grants);
    let picture_ctx = ctx.clone();
    let save_ability = ability.clone();
    let save_grants = Arc::clone(grants);
    let save_ctx = ctx.clone();
    let url_ability = ability.clone();
    let clipboard = Clipboard::new(ability.clone(), ctx.clone());
    let copy_clip = clipboard.clone();
    let image = clipboard.clone();
    let html = clipboard.clone();
    let text = clipboard.clone();
    let services = Services {
        branding: Some(gridcraft_ui_egui::Branding {
            name: "Gridrune",
            icon_png: include_bytes!("../../../../../branding/gridrune-128.png"),
            attribution: "Gridrune is an independent HarmonyOS adaptation of GridCraft. MIT OR Apache-2.0. Copyright 2026 ArtCraft Team and the GridCraft contributors. Upstream contributor and model credits are retained.",
        }),
        open_async: Some(Box::new(move || {
            files::open_async(open_ability.clone(), Arc::clone(&open_grants), Arc::clone(&open_inbox), open_ctx.clone(), false);
        })),
        pick_picture_async: Some(Box::new(move |inbox| {
            files::open_async(picture_ability.clone(), Arc::clone(&picture_grants), inbox, picture_ctx.clone(), true);
        })),
        inbox: Some(inbox),
        save_dialog: Some(Box::new(move |suggested| files::save_dialog(&save_ability, &save_grants, &save_ctx, suggested))),
        copy_html: Some(Box::new(move |html, text| copy_clip.copy_html(html, text))),
        paste_html: Some(Box::new(move || html.read_html())),
        paste_image: Some(Box::new(move || image.read_image())),
        paste_text: Some(Box::new(move || text.read_text())),
        open_url: Some(Box::new(move |url| {
            let gridcraft_engine::links::LinkKind::External(url) = gridcraft_engine::links::classify(url) else {
                log::warn!("Only http, https and mailto links can be opened");
                return;
            };
            if let Err(error) = zaoyu_ohos_common::url::open_url(&url_ability, url.as_str()) {
                log::warn!("{error}");
            }
        })),
        ..Default::default()
    };
    (services, clipboard)
}
