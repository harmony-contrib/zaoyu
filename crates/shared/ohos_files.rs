//! OpenHarmony document picker for editors that use Craft file tickets.
//! Each editor builds this adapter against its UI's pinned Craft API and grant store.

use super::{
    files,
    framework::host::{FileError, Files, PendingPick, PickId, PickKind, PickRequest, Picked, WriteIntent},
};
use openharmony_ability::OpenHarmonyApp;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use winit::platform::ohos::{
    drag_drop,
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    task::CommandQueue,
};

#[derive(Default)]
struct Dialogs {
    serial: u64,
    pending: BTreeMap<PickId, PickRequest>,
    answers: BTreeMap<PickId, Picked>,
    folders: BTreeMap<String, PathBuf>,
}

pub(super) struct Picker {
    ability: OpenHarmonyApp,
    grants: Arc<files::Grants>,
    context: egui::Context,
    dialogs: Arc<Mutex<Dialogs>>,
    queue: CommandQueue,
}

impl Picker {
    pub(super) fn new(ability: OpenHarmonyApp, grants: Arc<files::Grants>, context: egui::Context) -> Self {
        Self { ability, grants, context, dialogs: Default::default(), queue: Default::default() }
    }

    fn enqueue(&self, mut request: PickRequest, bytes: Option<Vec<u8>>) -> PickId {
        let mut dialogs = self.dialogs.lock().unwrap_or_else(PoisonError::into_inner);
        dialogs.serial += 1;
        let id = PickId(dialogs.serial);
        if request.directory.is_none() {
            request.directory = dialogs.folders.get(&request.purpose).cloned();
        }
        dialogs.pending.insert(id, request.clone());
        drop(dialogs);

        let dialogs = Arc::clone(&self.dialogs);
        let grants = Arc::clone(&self.grants);
        let ability = self.ability.clone();
        let ctx = self.context.clone();
        self.queue.push(async move {
            if !dialogs.lock().unwrap_or_else(PoisonError::into_inner).pending.contains_key(&id) {
                return;
            }
            let mut answer = choose(&ability, &grants, &request).await.unwrap_or_else(Picked::Unavailable);
            if !dialogs.lock().unwrap_or_else(PoisonError::into_inner).pending.contains_key(&id) {
                return;
            }
            if let (Some(bytes), Picked::Saved { path, .. }) = (bytes, &answer)
                && let Err(error) = files::write_picked(path, &bytes)
            {
                answer = Picked::Failed(error);
            }
            let mut state = dialogs.lock().unwrap_or_else(PoisonError::into_inner);
            if state.pending.remove(&id).is_none() {
                return;
            }
            if let Some(path) = answer.first_path() {
                let folder = if request.kind == PickKind::Folder { Some(path.as_path()) } else { path.parent() };
                if let Some(folder) = folder {
                    state.folders.insert(request.purpose, folder.to_owned());
                }
            }
            state.answers.insert(id, answer);
            drop(state);
            ctx.request_repaint();
        });
        id
    }
}

async fn choose(ability: &OpenHarmonyApp, grants: &files::Grants, request: &PickRequest) -> Result<Picked, String> {
    let mode = match request.kind {
        PickKind::Save => "save-file",
        PickKind::Folder => "open-folder",
        PickKind::Open | PickKind::OpenMany => "open-file",
    };
    let filters = request.filters.iter().map(|f| FileDialogFilter::new().name(f.name.clone()).pattern(f.extensions.join(";"))).collect();
    let mut options = FileDialogOptions::new(mode).filters(filters).allow_many(request.kind == PickKind::OpenMany);
    if let Some(uri) = request.directory.as_deref().or(request.default_directory.as_deref()).and_then(drag_drop::file_uri) {
        options = options.default_location(uri);
    }
    if let Some(name) = request.file_name.as_deref().and_then(|name| Path::new(name).file_name()) {
        options = options.suggested_name(name.to_string_lossy().into_owned());
    }
    let response = ability.show_file_dialog(options).await.map_err(|error| error.to_string())?;
    let Some(uri) = response.files.first() else { return Ok(Picked::Cancelled) };
    if request.kind != PickKind::Save {
        return grants.persist(&response.files, request.kind == PickKind::Folder).map(Picked::Paths);
    }
    let mut path = drag_drop::file_path(uri).ok_or("Cannot resolve the selected save URI")?;
    let file_type = usize::try_from(response.filter).ok().filter(|index| *index < request.filters.len());
    let extension = file_type
        .and_then(|index| request.filters[index].extensions.first().map(String::as_str))
        .or(request.suggested_extension.as_deref());
    if path.extension().is_none()
        && let Some(ext) = extension.filter(|ext| !ext.is_empty())
    {
        path.set_extension(ext);
        if path.exists() {
            return Err(format!("Choose {} explicitly to replace it", path.display()));
        }
    }
    if grants.authorize_save(ability, &path).await? { Ok(Picked::Saved { path, file_type }) } else { Ok(Picked::Cancelled) }
}

impl Files for Picker {
    fn pick(&self, request: PickRequest) -> PickId {
        self.enqueue(request, None)
    }
    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        self.enqueue(request, Some(bytes))
    }
    fn take_answer(&self, id: PickId) -> Option<Picked> {
        self.dialogs.lock().unwrap_or_else(PoisonError::into_inner).answers.remove(&id)
    }
    fn forget(&self, id: PickId) {
        let mut state = self.dialogs.lock().unwrap_or_else(PoisonError::into_inner);
        state.pending.remove(&id);
        state.answers.remove(&id);
    }
    fn pending_pick(&self) -> Option<PendingPick> {
        self.dialogs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .values()
            .next()
            .cloned()
            .map(|request| PendingPick { request, sheet: true })
    }
    fn last_folder(&self, purpose: &str) -> Option<PathBuf> {
        self.dialogs.lock().unwrap_or_else(PoisonError::into_inner).folders.get(purpose).cloned()
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, FileError> {
        files::read_picked(path).map_err(FileError::Other)
    }
    fn write(&self, path: &Path, bytes: &[u8], _: WriteIntent) -> Result<bool, FileError> {
        files::authorize_write(&self.ability, &self.grants, path).map_err(FileError::Other)?;
        files::write_picked(path, bytes).map(|()| false).map_err(FileError::Other)
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn can_pick(&self) -> bool {
        true
    }
    fn browser_saves(&self) -> bool {
        false
    }
}
