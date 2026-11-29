use biblio_ui::{
    APP_ID, ImportOptions, NativeImportAcceptance, root_with_import_options_and_reader_writes,
};
#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;
use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

struct Control {
    root: PathBuf,
    log: Mutex<fs::File>,
}

impl Control {
    fn open(root: PathBuf) -> io::Result<Self> {
        for directory in ["arm", "reached", "resume"] {
            fs::create_dir_all(root.join(directory))?;
        }
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("events.log"))?;
        Ok(Self {
            root,
            log: Mutex::new(log),
        })
    }

    fn checkpoint(&self, stage: &str, path: &Path) {
        let resume = self.root.join("resume").join(stage);
        let reached = self.root.join("reached").join(stage);
        {
            let mut log = self.log.lock().unwrap();
            writeln!(log, "{stage}\t{}", path.display()).expect("record acceptance checkpoint");
            let arm = self.root.join("arm").join(stage);
            let pattern = match fs::read_to_string(&arm) {
                Ok(pattern) => pattern,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return,
                Err(error) => panic!("read acceptance checkpoint {}: {error}", arm.display()),
            };
            let pattern = pattern.trim_end_matches(['\r', '\n']);
            if pattern != "*"
                && path.as_os_str() != OsStr::new(pattern)
                && path.file_name() != Some(OsStr::new(pattern))
            {
                return;
            }
            fs::remove_file(&arm).expect("consume acceptance checkpoint");
            remove_marker(&resume).expect("clear acceptance release");
            let pending = reached.with_extension("pending");
            fs::write(&pending, path.to_string_lossy().as_bytes())
                .expect("write acceptance checkpoint");
            fs::rename(&pending, &reached).expect("publish acceptance checkpoint");
        }
        loop {
            if remove_marker(&resume).expect("read acceptance release") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn remove_marker(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn disposable_root(path: PathBuf) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if fs::symlink_metadata(&path)?.file_type().is_symlink() {
        return Err("The fixture root must be a disposable directory".into());
    }
    let path = path.canonicalize()?;
    let in_system_temp = path.parent() == Some(std::env::temp_dir().canonicalize()?.as_path());
    #[cfg(unix)]
    let in_system_temp =
        in_system_temp || path.parent() == Some(Path::new("/tmp").canonicalize()?.as_path());
    if !in_system_temp
        || !path.file_name().is_some_and(|name| {
            name.to_str()
                .is_some_and(|name| name.starts_with("biblio-step-10."))
        })
    {
        return Err(
            "Use a biblio-step-10.* directory created directly in system temporary storage".into(),
        );
    }
    Ok(path)
}

fn fixture_picks(root: &Path, selection: &Path, folders: bool) -> Option<Vec<PathBuf>> {
    let contents = fs::read_to_string(selection).expect("read the native fixture's selections");
    let paths: Vec<_> = contents
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let relative = Path::new(line);
            assert!(
                relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
                "fixture selections must be relative paths"
            );
            let path = root.join(relative);
            assert!(
                path.canonicalize()
                    .is_ok_and(|resolved| resolved.starts_with(root)),
                "fixture selections must stay inside the disposable directory"
            );
            assert_eq!(
                path.is_dir(),
                folders,
                "fixture selection does not match the picker"
            );
            path
        })
        .collect();
    (!paths.is_empty()).then_some(paths)
}

fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let Some(fixture) = arguments.next() else {
        return Ok(std::process::ExitCode::SUCCESS);
    };
    if arguments.next().is_some() {
        return Err("Supply only the disposable fixture root".into());
    }
    let fixture = disposable_root(fixture.into())?;
    let profile = fixture.join("first-profile");
    let control_path = fixture.join("control");
    let selection = control_path.join("picks");
    let remote = fixture.join("remote");
    for directory in [&profile, &control_path, &remote] {
        if directory.is_symlink() {
            return Err(
                format!("Expected a disposable directory at {}", directory.display()).into(),
            );
        }
    }
    let control = Arc::new(Control::open(control_path)?);
    let validation = control.clone();
    let acceptance = NativeImportAcceptance::new(
        Arc::new(move |stage, path| control.checkpoint(stage, path)),
        remote,
    )?;
    let vndb_port = match fs::read_to_string(fixture.join("vndb-port")) {
        Ok(port) => port.trim().parse::<u16>()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };
    let mut options = ImportOptions {
        before_completion: Some(Arc::new(move |paths| {
            for path in paths {
                validation.checkpoint("validation", path);
            }
        })),
        acceptance: Some(acceptance),
        vndb_endpoint: Some(format!("http://127.0.0.1:{vndb_port}/kana/vn")),
        ..Default::default()
    };
    if selection.is_file() {
        options.pick_sources = Some(Arc::new(move |folders| {
            fixture_picks(&fixture, &selection, folders)
        }));
    }
    let (root, writes) = root_with_import_options_and_reader_writes(&profile, options)?;
    let result = platform::run_app(
        platform::AppSource::Rust(root),
        platform::AppOptions {
            app_id: format!("{APP_ID}.import-acceptance"),
            title: "Biblio Import Acceptance".into(),
            size: (1200, 800),
            data_dir: Some(profile.join("desktop")),
            ..Default::default()
        },
    );
    writes.drain()?;
    Ok(std::process::Termination::report(result))
}
