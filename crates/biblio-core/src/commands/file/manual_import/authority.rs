use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::disk::{self, Object};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Instance {
    profile: Object,
    database: Object,
    generation: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Stage {
    RollBackImport,
    FinishImport,
    RenameCategory,
    DisposeDuplicate,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Authority {
    instance: Instance,
    attempt: Uuid,
    id: Uuid,
    stage: Stage,
}

impl Authority {
    pub(crate) fn issue(profile: &Path, attempt: Uuid, stage: Stage) -> io::Result<Self> {
        let area = area(profile);
        fs::create_dir_all(&area)?;
        disk::sync(&File::open(profile)?)?;
        let auth = Self {
            instance: instance(profile, true)?,
            attempt,
            id: Uuid::new_v4(),
            stage,
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(auth.path(profile))?;
        serde_json::to_writer(&mut file, &auth)?;
        file.sync_all()?;
        disk::sync(&File::open(area)?)?;
        Ok(auth)
    }

    pub(crate) fn id(&self) -> String {
        self.id.to_string()
    }

    pub(crate) fn inspect(profile: &Path, attempt: Uuid, expected: &str) -> io::Result<Self> {
        let key = Uuid::parse_str(expected).map_err(io::Error::other)?;
        let path = area(profile).join(attempt.to_string());
        let auth: Self = serde_json::from_reader(disk::open(&path)?)?;
        if auth.instance != instance(profile, false)? || auth.attempt != attempt || auth.id != key {
            return Err(io::Error::other(
                "This profile has no authority for the operation",
            ));
        }
        Ok(auth)
    }

    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    pub(crate) fn finish_import(&mut self, profile: &Path) -> io::Result<()> {
        if !matches!(self.stage, Stage::RollBackImport | Stage::FinishImport) {
            return Err(io::Error::other(
                "This authority cannot clean up an import",
            ));
        }
        if self.stage == Stage::RollBackImport {
            self.stage = Stage::FinishImport;
            write_atomic(&area(profile), &self.path(profile), |file| {
                serde_json::to_writer(file, self).map_err(Into::into)
            })?;
        }
        Ok(())
    }

    pub(crate) fn revoke(&self, profile: &Path) -> io::Result<()> {
        fs::remove_file(self.path(profile))?;
        disk::sync(&File::open(area(profile))?)
    }

    fn path(&self, profile: &Path) -> PathBuf {
        area(profile).join(self.attempt.to_string())
    }
}

fn area(profile: &Path) -> PathBuf {
    profile.join("import-authority")
}

fn instance(profile: &Path, create_generation: bool) -> io::Result<Instance> {
    let generation_path = area(profile).join("generation");
    if create_generation && !generation_path.try_exists()? {
        rotate_generation(profile)?;
    }
    let generation =
        Uuid::parse_str(&fs::read_to_string(generation_path)?).map_err(io::Error::other)?;
    Ok(Instance {
        profile: Object::of(&disk::directory(profile)?)?,
        database: Object::of(&disk::open(&profile.join("biblio.db"))?)?,
        generation,
    })
}

pub(crate) fn rotate_generation(profile: &Path) -> io::Result<()> {
    let area = area(profile);
    fs::create_dir_all(&area)?;
    disk::sync(&File::open(profile)?)?;
    write_atomic(&area, &area.join("generation"), |file| {
        write!(file, "{}", Uuid::new_v4())
    })
}

fn write_atomic(
    area: &Path,
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(area)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    disk::sync(&File::open(area)?)
}
