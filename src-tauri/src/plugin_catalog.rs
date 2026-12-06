use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, SystemTime},
};

use crate::plugin::PluginDefinition;

const SCAN_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct PluginCatalog {
    pub directory: Option<String>,
    pub plugins: Vec<Arc<PluginDefinition>>,
    pub errors: Vec<String>,
}

pub struct PluginCatalogWatcher {
    // Disconnecting the channel wakes the scanner when the app shuts down.
    _stop: mpsc::Sender<()>,
}

impl PluginCatalogWatcher {
    pub fn spawn(
        folder: PathBuf,
        mut publish: impl FnMut(PluginCatalog) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let (stop, wait) = mpsc::channel();
        thread::Builder::new()
            .name("bitstream-plugins".into())
            .spawn(move || {
                // The scan reports a useful error if the folder cannot be created or opened.
                let _ = fs::create_dir_all(&folder);
                let mut index = PluginIndex::default();
                let mut previous = None;
                loop {
                    let catalog = index.scan(&folder);
                    let ids = catalog
                        .plugins
                        .iter()
                        .map(|plugin| plugin.view.id)
                        .collect::<Vec<_>>();
                    let state = (ids, catalog.errors.clone());
                    if previous.as_ref() != Some(&state) {
                        if !publish(catalog) {
                            break;
                        }
                        previous = Some(state);
                    }
                    if !matches!(
                        wait.recv_timeout(SCAN_INTERVAL),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })?;
        Ok(Self { _stop: stop })
    }
}

#[derive(Default)]
struct PluginIndex {
    files: BTreeMap<PathBuf, CachedPlugin>,
    next_id: u32,
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    length: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

struct CachedPlugin {
    stamp: FileStamp,
    definition: Result<Arc<PluginDefinition>, String>,
    retry: bool,
}

impl PluginIndex {
    fn scan(&mut self, folder: &Path) -> PluginCatalog {
        let mut errors = Vec::new();
        match folder.read_dir() {
            Ok(entries) => {
                let mut current = BTreeMap::new();
                for entry in entries {
                    match entry {
                        Ok(entry) => {
                            let path = entry.path();
                            if !path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
                            {
                                continue;
                            }
                            match self.read_plugin(&path) {
                                Ok(Some(plugin)) => {
                                    current.insert(path, plugin);
                                }
                                Ok(None) => (),
                                Err(error) if error.kind() == ErrorKind::NotFound => (),
                                Err(error) => errors.push(format!("{} — {error}", path.display())),
                            }
                        }
                        Err(error) => {
                            errors.push(format!("Cannot read a plugin folder entry — {error}"))
                        }
                    }
                }
                self.files = current;
            }
            Err(error) => {
                if error.kind() == ErrorKind::NotFound {
                    self.files.clear();
                }
                errors.push(format!("Cannot open the plugins folder — {error}"));
            }
        }

        let mut plugins = Vec::new();
        for plugin in self.files.values() {
            match &plugin.definition {
                Ok(definition) => plugins.push(Arc::clone(definition)),
                Err(error) => errors.push(error.clone()),
            }
        }
        // The file path breaks ties for plugins whose display names match.
        plugins.sort_by_cached_key(|plugin| plugin.view.name.to_lowercase());
        errors.sort();
        PluginCatalog {
            directory: Some(folder.to_string_lossy().into_owned()),
            plugins,
            errors,
        }
    }

    fn read_plugin(&mut self, path: &Path) -> io::Result<Option<CachedPlugin>> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() {
            return Ok(None);
        }
        let stamp = FileStamp {
            length: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
        };
        if let Some(cached) = self.files.remove(path)
            && !cached.retry
            && cached.stamp == stamp
        {
            return Ok(Some(cached));
        }
        let mut retry = false;
        let definition = PluginDefinition::load(path)
            .map(|mut plugin| {
                self.next_id += 1;
                plugin.view.id = self.next_id;
                Arc::new(plugin)
            })
            .map_err(|error| {
                // A file can be locked while it is being copied or replaced.
                retry = error.is::<io::Error>();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("{name} — {error:#}")
            });
        Ok(Some(CachedPlugin {
            stamp,
            definition,
            retry,
        }))
    }
}
