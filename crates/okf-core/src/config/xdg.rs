use anyhow::{anyhow, bail, Context, Result};
use std::env;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use toml_edit::{value, ArrayOfTables, DocumentMut, Item, Table};

pub(super) struct ProjectPaths {
    pub output: PathBuf,
    pub cache: PathBuf,
}

struct UserConfig {
    path: PathBuf,
    document: DocumentMut,
}

impl UserConfig {
    fn open() -> Result<Option<Self>> {
        let base = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                env::home_dir()
                    .filter(|path| path.is_absolute())
                    .map(|path| path.join(".config"))
            });
        let Some(base) = base else {
            return Ok(None);
        };
        let path = base.join("okf-rs/config.toml");
        let document = match fs::read_to_string(&path) {
            Ok(text) => text
                .parse::<DocumentMut>()
                .with_context(|| format!("failed to parse {}", path.display()))?,
            Err(err) if err.kind() == ErrorKind::NotFound => DocumentMut::new(),
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", path.display()))
            }
        };
        Ok(Some(Self { path, document }))
    }

    fn directory(&self) -> &Path {
        self.path.parent().expect("configuration path has a parent")
    }

    fn find(&self, project_root: &Path) -> Result<Option<(usize, ProjectPaths)>> {
        let Some(projects) = self.document.get("projects") else {
            return Ok(None);
        };
        if projects.as_array().is_some_and(|array| array.is_empty()) {
            return Ok(None);
        }
        let projects = projects.as_array_of_tables().ok_or_else(|| {
            anyhow!(
                "{}: expected an array of [[projects]] tables",
                self.path.display()
            )
        })?;
        let Ok(project_root) = project_root.canonicalize() else {
            return Ok(None);
        };
        let mut found = None;
        for (index, table) in projects.iter().enumerate() {
            let get = |key| {
                table
                    .get(key)
                    .and_then(Item::as_str)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        anyhow!(
                            "{}: projects[{}].{key} must be a non-empty path string",
                            self.path.display(),
                            index
                        )
                    })
            };
            // The `repository` key names a local project directory, not necessarily a Git repository.
            let repository = self.directory().join(get("repository")?);
            let Ok(repository) = repository.canonicalize() else {
                // The project directory might not exist on this machine.
                continue;
            };
            if repository != project_root {
                continue;
            }
            if found.is_some() {
                bail!(
                    "{}: multiple projects match {}",
                    self.path.display(),
                    project_root.display()
                );
            }
            found = Some((
                index,
                ProjectPaths {
                    output: get("output")?,
                    cache: get("cache")?,
                },
            ));
        }
        Ok(found)
    }

    fn save(&self) -> Result<()> {
        let destination = match fs::symlink_metadata(&self.path) {
            Ok(_) => self.path.canonicalize()?,
            Err(err) if err.kind() == ErrorKind::NotFound => self.path.clone(),
            Err(err) => return Err(err.into()),
        };
        let dir = destination
            .parent()
            .expect("configuration path has a parent");
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(self.document.to_string().as_bytes())?;
        file.persist(destination)?;
        Ok(())
    }
}

pub(super) fn load_paths(project_root: &Path) -> Result<Option<ProjectPaths>> {
    match UserConfig::open()? {
        Some(config) => Ok(config.find(project_root)?.map(|(_, paths)| paths)),
        None => Ok(None),
    }
}

/// Initialize in the user configuration if requested or already registered.
/// `None` tells the caller to use the normal setup in the project directory.
/// Paths passed here are relative to the project root and stored as supplied.
pub fn init_user_project(
    project_root: &Path,
    register: bool,
    output: Option<&Path>,
    cache: Option<&Path>,
) -> Result<Option<PathBuf>> {
    let Some(mut config) = UserConfig::open()? else {
        if register || cache.is_some() {
            bail!("cannot locate user configuration: set XDG_CONFIG_HOME or HOME");
        }
        return Ok(None);
    };
    let existing = config.find(project_root)?;
    if existing.is_none() && !register {
        if cache.is_some() {
            bail!("--cache requires --xdg for an unregistered project");
        }
        return Ok(None);
    }
    if existing.is_some() && output.is_none() && cache.is_none() {
        return Ok(Some(config.path));
    }

    fn path_value(path: &Path) -> Result<Item> {
        path.to_str()
            .filter(|text| !text.is_empty())
            .map(value)
            .ok_or_else(|| anyhow!("expected a non-empty UTF-8 path, got {path:?}"))
    }

    if let Some((index, _)) = existing {
        let table = config.document["projects"]
            .as_array_of_tables_mut()
            .and_then(|projects| projects.get_mut(index))
            .expect("matching table still exists");
        for (key, path) in [("output", output), ("cache", cache)] {
            if let Some(path) = path {
                let mut replacement = path_value(path)?;
                if let (Some(new), Some(old)) = (replacement.as_value_mut(), table[key].as_value())
                {
                    *new.decor_mut() = old.decor().clone();
                }
                table[key] = replacement;
            }
        }
    } else {
        let (Some(output), Some(cache)) = (output, cache) else {
            bail!("registering a project with --xdg requires --output and --cache");
        };
        let mut table = Table::new();
        table["repository"] = path_value(project_root)?;
        table["output"] = path_value(output)?;
        table["cache"] = path_value(cache)?;
        if config
            .document
            .get("projects")
            .and_then(Item::as_array_of_tables)
            .is_none()
        {
            config.document["projects"] = Item::ArrayOfTables(ArrayOfTables::new());
        }
        config.document["projects"]
            .as_array_of_tables_mut()
            .unwrap()
            .push(table);
    }
    config
        .save()
        .with_context(|| format!("failed to write {}", config.path.display()))?;
    Ok(Some(config.path))
}
