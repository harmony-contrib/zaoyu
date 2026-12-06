//! Authenticate validation clients with the Craft transport, then dispatch on the editor's logic pass.

use craft_automation_motrune::{
    ControlChannel,
    server::{self, Listening},
};
use craft_control_motrune::auth::TokenFile;
use effectcraft_automation::control_token;
use effectcraft_ui_egui::ControlRequest;
use std::{net::TcpListener, path::Path, sync::mpsc};

pub(super) struct Control {
    _listener: Listening,
    _token: TokenFile,
    channel: ControlChannel,
    editor: mpsc::Sender<ControlRequest>,
}

pub(super) fn start(directory: &Path, ctx: &egui::Context) -> Result<(Control, mpsc::Receiver<ControlRequest>), String> {
    let listener = TcpListener::bind(("127.0.0.1", 7878)).map_err(|error| error.to_string())?;
    let auth = control_token::app(effectcraft_host::config_dir, true);
    let token = control_token::launch_token(&auth)?;
    let path = directory.join("control/7878.token");
    auth.write_token_file(&path, &token).map_err(|error| error.to_string())?;
    let guard = TokenFile(path, token.clone());
    let (requests, listener) =
        server::serve(listener, token, craft_ui_motrune::runtime::windows::WindowHost::of(ctx)).map_err(|e| e.to_string())?;
    let (editor, rx) = mpsc::channel();
    effectcraft_engine::config::atomic_write(&directory.join("control.json"), br#"{"port":7878}"#).map_err(|e| e.to_string())?;
    Ok((Control { _listener: listener, _token: guard, channel: ControlChannel::new(requests), editor }, rx))
}

impl Control {
    pub(super) fn forward(&mut self) {
        while let Some(request) = self.channel.next_request() {
            let message = ControlRequest {
                method: request.method,
                params: request.params,
                reply: request.reply,
                deadline: request.deadline,
                abandoned: Default::default(),
                agent: None,
            };
            if self.editor.send(message).is_err() {
                break;
            }
        }
    }
}
