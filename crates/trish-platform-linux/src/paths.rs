use std::env;
use std::path::PathBuf;

/// User home directory from `HOME`.
pub(crate) fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// User data directory per the XDG Base Directory Specification.
pub(crate) fn data_home() -> Option<PathBuf> {
    if let Some(value) = env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path);
        }
    }
    home_dir().map(|home| home.join(".local/share"))
}

/// System data directories per the XDG Base Directory Specification.
pub(crate) fn data_dirs() -> Vec<PathBuf> {
    let raw = env::var_os("XDG_DATA_DIRS").filter(|value| !value.is_empty());
    let values: Vec<String> = match raw {
        Some(raw) => raw
            .to_string_lossy()
            .split(':')
            .map(str::to_string)
            .collect(),
        None => vec!["/usr/local/share".to_string(), "/usr/share".to_string()],
    };
    let mut dirs = Vec::new();
    for value in values {
        if value.is_empty() {
            continue;
        }
        let path = PathBuf::from(value);
        if path.is_absolute() && !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    dirs
}

pub(crate) fn push_unique(dirs: &mut Vec<PathBuf>, path: PathBuf) {
    if !path.as_os_str().is_empty() && !dirs.contains(&path) {
        dirs.push(path);
    }
}
