//! Icon file lookup in freedesktop.org directories.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};
use std::thread;

use trish_backend::system::{AppRecord, IconResolver};

use crate::paths::{data_dirs, data_home, home_dir, push_unique};

/// Icon theme directories scanned by default.
pub fn default_icon_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = data_home() {
        push_unique(&mut roots, home.join("icons"));
    }
    for data in data_dirs() {
        push_unique(&mut roots, data.join("icons"));
    }
    if let Some(home) = home_dir() {
        push_unique(&mut roots, home.join(".icons"));
        push_unique(
            &mut roots,
            home.join(".local/share/flatpak/exports/share/icons"),
        );
    }
    push_unique(
        &mut roots,
        PathBuf::from("/var/lib/flatpak/exports/share/icons"),
    );
    roots
}

/// Directories with themed raster icons (`hicolor`-compatible fallback).
pub fn default_pixmap_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = data_home() {
        push_unique(&mut dirs, home.join("pixmaps"));
    }
    for data in data_dirs() {
        push_unique(&mut dirs, data.join("pixmaps"));
    }
    dirs
}

/// A directory in a theme root. Only directories are indexed; icon files are
/// checked on demand instead of walking and hashing every file upfront.
struct IconDir {
    path: PathBuf,
    relative: String,
    root_index: usize,
}

/// Candidate directories grouped by `(context_rank, symbolic_rank, size_rank)`.
/// Groups are ordered from best to worst; directories inside a group are
/// ordered by root and relative path.
struct IconIndex {
    groups: Vec<((u8, u8, u8), Vec<IconDir>)>,
}

/// Looks up an icon by name in freedesktop themes and `pixmaps`.
pub struct LinuxIconResolver {
    icon_roots: Vec<PathBuf>,
    pixmap_dirs: Vec<PathBuf>,
    index: OnceLock<IconIndex>,
    lookup_cache: RwLock<HashMap<String, Option<PathBuf>>>,
}

impl Default for LinuxIconResolver {
    fn default() -> Self {
        Self::new(default_icon_roots(), default_pixmap_dirs())
    }
}

impl LinuxIconResolver {
    /// Creates a resolver over the given icon and pixmap directories.
    pub fn new(icon_roots: Vec<PathBuf>, pixmap_dirs: Vec<PathBuf>) -> Self {
        Self {
            icon_roots,
            pixmap_dirs,
            index: OnceLock::new(),
            lookup_cache: RwLock::new(HashMap::new()),
        }
    }

    fn index(&self) -> &IconIndex {
        self.index
            .get_or_init(|| build_index(&self.icon_roots, &self.pixmap_dirs))
    }

    fn lookup(&self, name: &str) -> Option<PathBuf> {
        let key = strip_image_extension(name);
        if key.is_empty() {
            return None;
        }
        if let Ok(cache) = self.lookup_cache.read()
            && let Some(cached) = cache.get(key)
        {
            return cached.clone();
        }
        let found = self.lookup_uncached(key);
        if let Ok(mut cache) = self.lookup_cache.write()
            && cache.len() < 4096
        {
            cache.insert(key.to_string(), found.clone());
        }
        found
    }

    fn lookup_uncached(&self, key: &str) -> Option<PathBuf> {
        let candidates = [
            format!("{key}.png"),
            format!("{key}.svg"),
            format!("{key}.xpm"),
        ];
        for (_, dirs) in &self.index().groups {
            // Extension rank is part of the score before the root index.
            for candidate in &candidates {
                for dir in dirs {
                    let path = dir.path.join(candidate);
                    if path.is_file() {
                        return Some(path);
                    }
                }
            }
        }
        None
    }
}

impl IconResolver for LinuxIconResolver {
    fn resolve(&self, app: &AppRecord) -> Option<PathBuf> {
        for candidate in [app.icon.as_deref(), app.icon_fallback.as_deref()]
            .into_iter()
            .flatten()
        {
            if candidate.is_empty() {
                continue;
            }
            let path = Path::new(candidate);
            if path.is_absolute() {
                if path.is_file() {
                    return Some(path.to_path_buf());
                }
                continue;
            }
            if candidate.contains('/') {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Some(path);
                }
                continue;
            }
            if let Some(path) = self.lookup(candidate) {
                return Some(path);
            }
        }
        None
    }
}

fn strip_image_extension(name: &str) -> &str {
    for extension in [".png", ".svg", ".xpm"] {
        if let Some(stripped) = name.strip_suffix(extension) {
            return stripped;
        }
    }
    name
}

type Groups = BTreeMap<(u8, u8, u8), Vec<IconDir>>;

struct DirTask {
    root: PathBuf,
    dir: PathBuf,
    root_index: usize,
    pixmap: bool,
}

fn build_index(icon_roots: &[PathBuf], pixmap_dirs: &[PathBuf]) -> IconIndex {
    let mut groups: Groups = BTreeMap::new();
    let mut tasks = Vec::new();
    for (root_index, root) in icon_roots.iter().enumerate() {
        collect_top(root, root_index, false, &mut groups, &mut tasks);
    }
    for (root_index, root) in pixmap_dirs.iter().enumerate() {
        collect_top(root, root_index, true, &mut groups, &mut tasks);
    }

    if !tasks.is_empty() {
        let workers = thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
            .min(tasks.len())
            .min(8);
        let next = AtomicUsize::new(0);
        let local_groups: Vec<Groups> = thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let tasks = &tasks;
                    let next = &next;
                    scope.spawn(move || {
                        let mut groups = Groups::new();
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(task) = tasks.get(index) else {
                                break;
                            };
                            collect_dirs(
                                &task.root,
                                &task.dir,
                                1,
                                task.root_index,
                                task.pixmap,
                                &mut groups,
                            );
                        }
                        groups
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        for local in local_groups {
            for (score, dirs) in local {
                groups.entry(score).or_default().extend(dirs);
            }
        }
    }

    let groups = groups
        .into_iter()
        .map(|(score, mut dirs)| {
            dirs.sort_by(|a, b| {
                a.root_index
                    .cmp(&b.root_index)
                    .then_with(|| a.relative.cmp(&b.relative))
            });
            (score, dirs)
        })
        .collect();
    IconIndex { groups }
}

fn collect_top(
    root: &Path,
    root_index: usize,
    pixmap: bool,
    groups: &mut Groups,
    tasks: &mut Vec<DirTask>,
) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    add_dir(root, root, root_index, pixmap, groups);
    for entry in entries.flatten() {
        if entry_is_dir(&entry, 0) {
            tasks.push(DirTask {
                root: root.to_path_buf(),
                dir: entry.path(),
                root_index,
                pixmap,
            });
        }
    }
}

fn collect_dirs(
    root: &Path,
    dir: &Path,
    depth: usize,
    root_index: usize,
    pixmap: bool,
    groups: &mut Groups,
) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    add_dir(root, dir, root_index, pixmap, groups);
    for entry in entries.flatten() {
        if entry_is_dir(&entry, depth) {
            collect_dirs(root, &entry.path(), depth + 1, root_index, pixmap, groups);
        }
    }
}

fn add_dir(root: &Path, dir: &Path, root_index: usize, pixmap: bool, groups: &mut Groups) {
    let relative = dir.strip_prefix(root).unwrap_or(Path::new(""));
    let score = if pixmap {
        (2, 0, 0)
    } else {
        dir_score(relative)
    };
    let mut relative_name = relative.to_string_lossy().into_owned();
    if !relative_name.is_empty() {
        relative_name.push('/');
    }
    groups.entry(score).or_default().push(IconDir {
        path: dir.to_path_buf(),
        relative: relative_name,
        root_index,
    });
}

fn entry_is_dir(entry: &fs::DirEntry, depth: usize) -> bool {
    if depth >= 8 {
        return false;
    }
    let Ok(file_type) = entry.file_type() else {
        return false;
    };
    if file_type.is_symlink() {
        // Theme directories contain thousands of symlinked icon files.
        // They can never be traversed, so avoid a stat for each of them.
        let name = entry.file_name();
        let is_icon_file = Path::new(&name)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("png")
                    || extension.eq_ignore_ascii_case("svg")
                    || extension.eq_ignore_ascii_case("xpm")
            });
        if is_icon_file {
            return false;
        }
        fs::metadata(entry.path())
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false)
    } else {
        file_type.is_dir()
    }
}

fn dir_score(relative: &Path) -> (u8, u8, u8) {
    let mut context_rank = 1;
    let mut symbolic_rank = 0;
    let mut size = 10;
    for component in relative.components() {
        let Some(component) = component.as_os_str().to_str() else {
            continue;
        };
        if component == "apps" || component == "applications" {
            context_rank = 0;
        }
        if component.contains("symbolic") {
            symbolic_rank = 1;
        }
        if let Some(rank) = size_rank(component)
            && rank < size
        {
            size = rank;
        }
    }
    (context_rank, symbolic_rank, size)
}

fn size_rank(component: &str) -> Option<u8> {
    if component == "scalable" {
        return Some(2);
    }
    let base = component.split('@').next().unwrap_or(component);
    let mut parts = base.split('x');
    let width = parts.next()?.parse::<u32>().ok()?;
    let height = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() || width == 0 || height == 0 {
        return None;
    }
    let size = width.max(height);
    Some(match size {
        64 => 0,
        48 => 1,
        128 => 3,
        256 => 4,
        32 => 5,
        512 => 6,
        24 => 7,
        16 => 8,
        96 => 9,
        _ => 10,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("trish-icons-{name}-{}-{nanos}", std::process::id()))
    }

    fn app(icon: Option<&str>, fallback: Option<&str>) -> AppRecord {
        AppRecord {
            id: "demo.desktop".to_string(),
            name: "Demo".to_string(),
            subtitle: None,
            command: vec!["demo".to_string()],
            icon: icon.map(str::to_string),
            icon_fallback: fallback.map(str::to_string),
        }
    }

    #[test]
    fn resolves_absolute_and_themed_icons_and_prefers_apps_context() {
        let base = temp_dir("resolve");
        let root = base.join("icons");
        let pixmaps = base.join("pixmaps");
        let apps_dir = root.join("hicolor/64x64/apps");
        let status_dir = root.join("hicolor/64x64/status");
        fs::create_dir_all(&apps_dir).unwrap();
        fs::create_dir_all(&status_dir).unwrap();
        fs::create_dir_all(&pixmaps).unwrap();
        fs::write(apps_dir.join("demo.png"), b"png").unwrap();
        fs::write(status_dir.join("demo.png"), b"png").unwrap();
        fs::write(pixmaps.join("demo.svg"), b"svg").unwrap();
        let absolute = base.join("absolute.png");
        fs::write(&absolute, b"png").unwrap();

        let resolver = LinuxIconResolver::new(vec![root], vec![pixmaps]);
        assert_eq!(
            resolver.resolve(&app(absolute.to_str(), None)),
            Some(absolute)
        );
        assert_eq!(
            resolver.resolve(&app(Some("demo"), None)),
            Some(apps_dir.join("demo.png"))
        );
        assert_eq!(
            resolver.resolve(&app(Some("missing"), Some("demo"))),
            Some(apps_dir.join("demo.png"))
        );
        assert_eq!(resolver.resolve(&app(Some("missing"), None)), None);

        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn prefers_apps_context_then_size_then_extension_then_root() {
        let base = temp_dir("precedence");
        let root_a = base.join("a");
        let root_b = base.join("b");
        let dirs = [
            root_a.join("theme/16x16/status"),
            root_a.join("theme/64x64/apps"),
            root_a.join("theme/symbolic/apps"),
            root_b.join("theme/64x64/apps"),
        ];
        for dir in &dirs {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(dirs[0].join("demo.png"), b"png").unwrap();
        fs::write(dirs[1].join("demo.svg"), b"svg").unwrap();
        fs::write(dirs[2].join("demo.png"), b"png").unwrap();
        fs::write(dirs[3].join("demo.png"), b"png").unwrap();

        let resolver = LinuxIconResolver::new(vec![root_a.clone(), root_b.clone()], Vec::new());
        // Extension rank precedes root index.
        assert_eq!(
            resolver.resolve(&app(Some("demo"), None)),
            Some(dirs[3].join("demo.png"))
        );

        fs::remove_file(dirs[3].join("demo.png")).unwrap();
        fs::write(dirs[3].join("demo.svg"), b"svg").unwrap();
        let resolver = LinuxIconResolver::new(vec![root_a.clone(), root_b.clone()], Vec::new());
        // Earlier root wins when the score is equal.
        assert_eq!(
            resolver.resolve(&app(Some("demo"), None)),
            Some(dirs[1].join("demo.svg"))
        );

        fs::remove_dir_all(&dirs[1]).unwrap();
        let resolver = LinuxIconResolver::new(vec![root_a.clone(), root_b.clone()], Vec::new());
        // Non-symbolic icons beat symbolic ones even in another root.
        assert_eq!(
            resolver.resolve(&app(Some("demo"), None)),
            Some(dirs[3].join("demo.svg"))
        );

        fs::remove_dir_all(&dirs[3]).unwrap();
        let resolver = LinuxIconResolver::new(vec![root_a.clone(), root_b.clone()], Vec::new());
        // Apps context beats a non-apps context even for symbolic icons.
        assert_eq!(
            resolver.resolve(&app(Some("demo"), None)),
            Some(dirs[2].join("demo.png"))
        );

        fs::remove_dir_all(&dirs[2]).unwrap();
        let resolver = LinuxIconResolver::new(vec![root_a, root_b], Vec::new());
        assert_eq!(
            resolver.resolve(&app(Some("demo"), None)),
            Some(dirs[0].join("demo.png"))
        );

        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn falls_back_to_pixmaps() {
        let base = temp_dir("pixmap");
        let pixmaps = base.join("pixmaps");
        fs::create_dir_all(&pixmaps).unwrap();
        let icon = pixmaps.join("demo.xpm");
        fs::write(&icon, b"xpm").unwrap();
        fs::set_permissions(&icon, fs::Permissions::from_mode(0o644)).unwrap();

        let resolver = LinuxIconResolver::new(Vec::new(), vec![pixmaps]);
        assert_eq!(resolver.resolve(&app(Some("demo"), None)), Some(icon));

        let _ = fs::remove_dir_all(base);
    }
}
