use std::{
    collections::BTreeMap,
    fs,
    io::{Error, ErrorKind, Result},
    path::{Path, PathBuf},
};

use gent_types::AgentChatProvider;
use serde::{Deserialize, Serialize};

use super::directory::create_real;
use walk::{Stamp, Walk};

#[path = "provider_account_settings_merge.rs"]
mod merge;
#[path = "provider_account_settings_walk.rs"]
mod walk;

const MANIFEST: &str = "gent-shared-settings.json";

struct Shared {
    rules: &'static [&'static str],
    extras: &'static [&'static str],
    settings: merge::SharedSettings,
}

const CLAUDE: Shared = Shared {
    rules: &["CLAUDE.md", "rules"],
    extras: &["agents", "commands", "output-styles", "skills", "workflows"],
    settings: merge::CLAUDE,
};
const CODEX: Shared = Shared {
    rules: &["AGENTS.md", "AGENTS.override.md", "hooks.json", "rules"],
    extras: &["prompts", "skills"],
    settings: merge::CODEX,
};

#[derive(Clone, Debug)]
pub(crate) struct UserHomes {
    pub(crate) claude: Option<PathBuf>,
    pub(crate) codex: Option<PathBuf>,
}

impl UserHomes {
    pub(crate) fn detect() -> Self {
        let user = directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf());
        let home = |variable: &str, name: &str| {
            std::env::var_os(variable)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| user.as_ref().map(|user| user.join(name)))
        };
        Self {
            claude: home("CLAUDE_CONFIG_DIR", ".claude"),
            codex: home("CODEX_HOME", ".codex"),
        }
    }
}

#[derive(Default, Deserialize, PartialEq, Serialize)]
struct Manifest {
    files: BTreeMap<String, Stamp>,
    settings: Vec<String>,
}

pub(super) fn share(user: &UserHomes, provider: AgentChatProvider, home: &Path) -> Result<()> {
    let (source, shared) = match provider {
        AgentChatProvider::Claude => (user.claude.as_deref(), CLAUDE),
        AgentChatProvider::Codex => (user.codex.as_deref(), CODEX),
        AgentChatProvider::Claurst => return Ok(()),
    };
    let Some(source) = source else {
        return Ok(());
    };
    let owned = read_manifest(home);
    let mut next = Manifest {
        settings: merge::settings(&shared.settings, source, home, &owned.settings)?,
        ..Manifest::default()
    };
    for (name, stamp) in Walk::strict(source, shared.rules)? {
        copy(source, home, &name)?;
        next.files.insert(name, stamp);
    }
    for (name, stamp) in Walk::lenient(source, shared.extras) {
        let held = owned.files.get(&name).copied();
        let present = home.join(&name);
        let current = held == Some(stamp) && present.is_file();
        let yields = held.is_none() && fs::symlink_metadata(&present).is_ok();
        if current || (!yields && copy(source, home, &name).is_ok()) {
            next.files.insert(name, stamp);
        } else if let Some(held) = held {
            next.files.insert(name, held);
        }
    }
    for name in owned.files.keys() {
        if !next.files.contains_key(name) {
            remove(home, name)?;
        }
    }
    if next != owned {
        replace(&home.join(MANIFEST), &serde_json::to_vec(&next)?)?;
    }
    Ok(())
}

fn copy(source: &Path, home: &Path, name: &str) -> Result<()> {
    let bytes = fs::read(source.join(name))?;
    let mut directory = home.to_path_buf();
    for part in Path::new(name)
        .parent()
        .into_iter()
        .flat_map(Path::components)
    {
        directory.push(part);
        create_real(&directory)?;
    }
    write(&home.join(name), &bytes)
}

fn write(target: &Path, bytes: &[u8]) -> Result<()> {
    if account_file(target)?.as_deref() == Some(bytes) {
        return Ok(());
    }
    replace(target, bytes)
}

fn account_file(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => fs::read(path).map(Some),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn replace(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target.parent().unwrap_or(target);
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    std::io::Write::write_all(&mut staged, bytes)?;
    staged
        .persist(target)
        .map(|_| ())
        .map_err(|error| error.error)
}

fn remove(home: &Path, name: &str) -> Result<()> {
    let relative = Path::new(name);
    if !relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return Ok(());
    }
    let mut parent = home.to_path_buf();
    for part in relative.parent().into_iter().flat_map(Path::components) {
        parent.push(part);
        if fs::symlink_metadata(&parent).map_or(true, |data| data.file_type().is_symlink()) {
            return Ok(());
        }
    }
    match fs::remove_file(home.join(relative)) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => {
            for directory in relative.ancestors().skip(1) {
                if directory.as_os_str().is_empty() || fs::remove_dir(home.join(directory)).is_err()
                {
                    break;
                }
            }
            Ok(())
        }
    }
}

fn read_manifest(home: &Path) -> Manifest {
    fs::read(home.join(MANIFEST))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidData, message)
}

#[cfg(test)]
#[path = "provider_account_settings_tests.rs"]
mod tests;
