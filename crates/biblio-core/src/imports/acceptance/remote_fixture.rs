use super::Checkpoint;
use crate::commands::remote::disposal::{ObjectState, RemoteDisposal};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Debug, Deserialize, Serialize)]
struct Object {
    id: String,
    md5: Option<String>,
    body: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct State {
    conditional: bool,
    objects: HashMap<String, Object>,
    known_absent: HashSet<String>,
    fail_delete: HashSet<String>,
    replace_on_delete: HashMap<String, Object>,
}

#[derive(Serialize)]
struct Request<'a> {
    operation: &'a str,
    path: &'a str,
    id: Option<&'a str>,
    conditional: bool,
}

struct Fixture {
    directory: PathBuf,
    access: Mutex<()>,
    checkpoint: Checkpoint,
}

#[derive(Clone)]
pub(super) struct Provider(Arc<Fixture>);

impl Provider {
    pub(super) fn open(directory: PathBuf, checkpoint: Checkpoint) -> Result<Self, String> {
        fs::create_dir_all(&directory).map_err(error)?;
        Ok(Self(Arc::new(Fixture {
            directory,
            access: Mutex::new(()),
            checkpoint,
        })))
    }
}

impl Fixture {
    fn read(&self) -> Result<State, String> {
        match fs::read(self.directory.join("state.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(error),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(err) => Err(error(err)),
        }
    }

    fn save(&self, state: &State) -> Result<(), String> {
        let mut file = tempfile::NamedTempFile::new_in(&self.directory).map_err(error)?;
        serde_json::to_writer_pretty(file.as_file_mut(), state).map_err(error)?;
        file.as_file().sync_all().map_err(error)?;
        file.persist(self.directory.join("state.json"))
            .map_err(error)?;
        Ok(())
    }

    fn log(&self, request: Request<'_>) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.directory.join("requests.jsonl"))
            .map_err(error)?;
        serde_json::to_writer(&mut file, &request).map_err(error)?;
        file.write_all(b"\n").map_err(error)?;
        file.sync_data().map_err(error)
    }
}

#[async_trait::async_trait]
impl RemoteDisposal for Provider {
    fn conditions(&self) -> bool {
        let _access = self.0.access.lock().unwrap();
        self.0.read().is_ok_and(|state| state.conditional)
    }

    async fn account(&self) -> Result<String, String> {
        Ok("isolated-fixture-account".into())
    }

    async fn inspect(
        &self,
        path: &str,
        id: Option<&str>,
        md5: Option<&str>,
    ) -> Result<ObjectState, String> {
        let provider = self.0.clone();
        let path = path.to_owned();
        let id = id.map(str::to_owned);
        let md5 = md5.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let result = {
                let _access = provider.access.lock().unwrap();
                provider.log(Request {
                    operation: "inspect",
                    path: &path,
                    id: id.as_deref(),
                    conditional: false,
                })?;
                let state = provider.read()?;
                if (id.is_some() || md5.is_some())
                    && state.objects.get(&path).is_some_and(|object| {
                        id.as_ref().is_none_or(|id| *id == object.id)
                            && md5
                                .as_ref()
                                .is_none_or(|md5| Some(md5) == object.md5.as_ref())
                    })
                {
                    ObjectState::Match
                } else if id.is_some_and(|id| state.known_absent.contains(&id)) {
                    ObjectState::Gone
                } else {
                    ObjectState::Unknown
                }
            };
            (provider.checkpoint)("remote-inspected", Path::new(&path));
            Ok(result)
        })
        .await
        .map_err(error)?
    }

    async fn delete(&self, path: &str, id: Option<&str>, conditional: bool) -> Result<(), String> {
        let provider = self.0.clone();
        let path = path.to_owned();
        let id = id.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            {
                let _access = provider.access.lock().unwrap();
                provider.log(Request {
                    operation: "delete",
                    path: &path,
                    id: id.as_deref(),
                    conditional,
                })?;
                let mut state = provider.read()?;
                if state.fail_delete.contains(&path) {
                    return Err("The fixture refused to delete this object".into());
                }
                if let Some(replacement) = state.replace_on_delete.remove(&path) {
                    state.objects.insert(path.clone(), replacement);
                }
                if conditional
                    && (id.is_none()
                        || state.objects.get(&path).map(|object| &object.id) != id.as_ref())
                {
                    provider.save(&state)?;
                    return Err("The original object no longer occupies this path".into());
                }
                if let Some(original) = state.objects.remove(&path) {
                    state.known_absent.insert(original.id);
                }
                provider.save(&state)?;
            }
            (provider.checkpoint)("remote-deleted", Path::new(&path));
            Ok(())
        })
        .await
        .map_err(error)?
    }
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}
