use std::env;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use tempfile::NamedTempFile;
use url::Url;

use crate::error::ArtifactError;

/// Returns the deterministic platform default Coursier `v1` cache directory
/// without reading `COURSIER_CACHE`.
#[must_use]
pub(crate) fn default_cache_dir_no_env() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME") {
            return PathBuf::from(home).join("Library/Caches/Coursier/v1");
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = env::var("LOCALAPPDATA")
            && !local_app_data.trim().is_empty()
        {
            return PathBuf::from(local_app_data)
                .join("Coursier")
                .join("cache")
                .join("v1");
        }
        if let Ok(profile) = env::var("USERPROFILE")
            && !profile.trim().is_empty()
        {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Coursier")
                .join("cache")
                .join("v1");
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Ok(xdg) = env::var("XDG_CACHE_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("coursier").join("v1");
        }
        if let Some(home) = env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".cache")
                .join("coursier")
                .join("v1");
        }
    }

    env::temp_dir().join("coursier").join("v1")
}

/// Returns the default Coursier `v1` cache directory for the current platform
/// (respecting `COURSIER_CACHE`).
#[must_use]
pub fn default_cache_dir() -> PathBuf {
    if let Ok(val) = env::var("COURSIER_CACHE")
        && !val.trim().is_empty()
    {
        return PathBuf::from(val);
    }

    default_cache_dir_no_env()
}

/// Returns Coursier configuration directories for the current platform
/// (respecting `COURSIER_CONFIG_DIR`).
#[must_use]
pub fn default_config_dirs() -> Vec<PathBuf> {
    if let Ok(val) = env::var("COURSIER_CONFIG_DIR")
        && !val.trim().is_empty()
    {
        return vec![PathBuf::from(val)];
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME") {
            let base = PathBuf::from(home);
            return vec![
                base.join("Library/Application Support/Coursier"),
                base.join("Library/Preferences/Coursier"),
            ];
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(app_data) = env::var("APPDATA")
            && !app_data.trim().is_empty()
        {
            return vec![PathBuf::from(app_data).join("Coursier").join("config")];
        }
        if let Ok(local_app_data) = env::var("LOCALAPPDATA")
            && !local_app_data.trim().is_empty()
        {
            return vec![
                PathBuf::from(local_app_data)
                    .join("Coursier")
                    .join("config"),
            ];
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return vec![PathBuf::from(xdg).join("coursier")];
        }
        if let Some(home) = env::var_os("HOME") {
            return vec![PathBuf::from(home).join(".config").join("coursier")];
        }
    }

    Vec::new()
}

fn is_unsafe_unit(unit: u16) -> bool {
    unit > 128 || (unit < 128 && " %$&+,:;=?@<>#%".contains(unit as u8 as char))
}

fn to_hex_java(n: u32) -> char {
    let code = if n < 10 {
        u32::from(b'0') + n
    } else {
        u32::from(b'A') + n - 10
    };
    char::from_u32(code).unwrap_or('?')
}

/// Percent-encodes unsafe characters in a cache path (matching `coursier.paths.CachePath.escape`).
///
/// Crucially, `'/'` is preserved so directory hierarchies match Coursier's `v1` layout.
#[must_use]
pub fn escape_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for unit in input.encode_utf16() {
        if is_unsafe_unit(unit) {
            let code = u32::from(unit);
            out.push('%');
            out.push(to_hex_java(code / 16));
            out.push(to_hex_java(code % 16));
        } else if let Some(ch) = char::from_u32(u32::from(unit)) {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn file_url_to_path(url_str: &str) -> Result<PathBuf, ArtifactError> {
    if let Ok(parsed) = Url::parse(url_str)
        && parsed.scheme() == "file"
        && let Ok(p) = parsed.to_file_path()
    {
        return Ok(p);
    }

    if let Some(rest) = url_str.strip_prefix("file:///") {
        return Ok(PathBuf::from(format!("/{rest}")));
    }
    if let Some(rest) = url_str.strip_prefix("file:/") {
        return Ok(PathBuf::from(format!("/{rest}")));
    }

    Err(ArtifactError::download_error(format!(
        "Invalid file URL: {url_str}"
    )))
}

/// Computes the local cache path for `url` under `cache_dir`, matching `CachePath.localFile`.
pub fn local_file(
    url: &str,
    cache_dir: &Path,
    user: Option<&str>,
    local_artifacts_should_be_cached: bool,
) -> Result<PathBuf, ArtifactError> {
    if url.starts_with("file:/") && !local_artifacts_should_be_cached {
        return file_url_to_path(url);
    }

    let Some((protocol, remaining0)) = url.split_once(':') else {
        return Err(ArtifactError::download_error(format!(
            "No protocol found in URL {url}"
        )));
    };

    let mut remaining = if let Some(s) = remaining0.strip_prefix("///") {
        s.to_owned()
    } else if let Some(s) = remaining0.strip_prefix('/') {
        s.to_owned()
    } else {
        return Err(ArtifactError::download_error(format!(
            "URL {url} doesn't contain an absolute path"
        )));
    };

    if remaining.ends_with('/') {
        remaining.push_str(".directory");
    }

    while remaining.starts_with('/') {
        remaining.remove(0);
    }

    let user_part = match user {
        Some(u) if !u.is_empty() => format!("{u}@"),
        _ => String::new(),
    };

    let escaped = escape_path(&format!("{protocol}/{user_part}{remaining}"));
    let rel_path = Path::new(&escaped);
    for comp in rel_path.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(ArtifactError::download_error(format!(
                "{url} contains at least one redundant path element"
            )));
        }
    }

    Ok(normalize_lexical(cache_dir).join(rel_path))
}

/// Lexically normalizes `.` and `..` without touching the filesystem.
#[must_use]
pub(crate) fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(comp);
                }
            }
            _ => out.push(comp),
        }
    }
    out
}

/// Best-effort canonicalization resolving relative paths and existing symlinked ancestors even
/// when trailing path components have not been created yet.
#[must_use]
pub(crate) fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let normalized = normalize_lexical(&abs);

    let mut existing = normalized.as_path();
    let mut suffix = Vec::new();
    let base_canon = loop {
        if let Ok(canon) = fs::canonicalize(existing) {
            break Some(canon);
        }
        let Some(name) = existing.file_name() else {
            break None;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break None;
        };
        existing = parent;
    };

    let Some(mut base) = base_canon else {
        return normalized;
    };
    for part in suffix.into_iter().rev() {
        base.push(part);
    }
    base
}

/// Temporary partial download file (`<dir>/.<name>.part`).
#[must_use]
pub(crate) fn temporary_file(file: &Path) -> PathBuf {
    let name = file
        .file_name()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    match file.parent() {
        Some(parent) => parent.join(format!(".{name}.part")),
        None => PathBuf::from(format!(".{name}.part")),
    }
}

/// Lock file path (`<file>.lock`).
#[must_use]
pub(crate) fn lock_file(file: &Path) -> PathBuf {
    let name = file
        .file_name()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    match file.parent() {
        Some(parent) => parent.join(format!("{name}.lock")),
        None => PathBuf::from(format!("{name}.lock")),
    }
}

/// Structure lock path (`<cache_dir>/.structure.lock`).
#[must_use]
pub(crate) fn structure_lock_file(cache_dir: &Path) -> PathBuf {
    cache_dir.join(".structure.lock")
}

/// Last-checked TTL marker file (`<dir>/.<name>.checked`).
#[must_use]
pub(crate) fn ttl_file(file: &Path) -> PathBuf {
    let name = file
        .file_name()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    match file.parent() {
        Some(parent) => parent.join(format!(".{name}.checked")),
        None => PathBuf::from(format!(".{name}.checked")),
    }
}

/// Cached negative 404 marker file (`<dir>/.<name>.error`).
#[must_use]
pub(crate) fn error_file(file: &Path) -> PathBuf {
    let name = file
        .file_name()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    match file.parent() {
        Some(parent) => parent.join(format!(".{name}.error")),
        None => PathBuf::from(format!(".{name}.error")),
    }
}

/// Sidecar `.length` file stored alongside `.part` while streaming (`<tmp_name>.length`).
#[must_use]
pub(crate) fn length_file(tmp: &Path) -> PathBuf {
    let name = tmp
        .file_name()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    match tmp.parent() {
        Some(parent) => parent.join(format!("{name}.length")),
        None => PathBuf::from(format!("{name}.length")),
    }
}

fn auxiliary_prefix(file: &Path) -> String {
    let name = file
        .file_name()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    format!(".{name}__")
}

/// Auxiliary sidecar file (`<dir>/.<name>__<key_lower_no_dash>`).
#[must_use]
pub(crate) fn auxiliary_file(file: &Path, key: &str) -> PathBuf {
    let key0: String = key
        .to_ascii_lowercase()
        .chars()
        .filter(|&c| c != '-')
        .collect();
    let full = format!("{}{key0}", auxiliary_prefix(file));
    match file.parent() {
        Some(parent) => parent.join(full),
        None => PathBuf::from(full),
    }
}

/// Deletes all auxiliary files matching `.<name>__*` next to `file`.
pub(crate) fn clear_auxiliary_files(file: &Path) -> io::Result<()> {
    let Some(parent) = file.parent() else {
        return Ok(());
    };
    if !parent.exists() {
        return Ok(());
    }
    let prefix = auxiliary_prefix(file);
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str()
            && name.starts_with(&prefix)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Removes `path` without following it if it is a symbolic link.
pub(crate) fn delete_if_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::remove_file(path),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Atomically writes `data` to `path` without ever writing through a planted symlink.
pub(crate) fn write_no_follow(path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Path has no parent: {}", path.display()),
        )
    })?;
    fs::create_dir_all(parent)?;
    delete_if_symlink(path)?;

    let mut tmp = NamedTempFile::new_in(parent)?;
    io::Write::write_all(&mut tmp, data)?;
    tmp.as_file().sync_all().or_else(|e| {
        if e.kind() == io::ErrorKind::InvalidInput {
            Ok(())
        } else {
            Err(e)
        }
    })?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Returns sorted entry names inside `dir` (with trailing `'/'` for subdirectories).
pub(crate) fn sorted_directory_entries(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let mut name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() {
            name.push('/');
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// Renders an HTML index page listing `names` matching Coursier's directory listing format.
pub(crate) fn render_directory_html(names: &[String]) -> String {
    let list_items: String = names
        .iter()
        .map(|n| format!("<li><a href=\"{n}\">{n}</a></li>"))
        .collect();
    format!(
        "<!DOCTYPE html>\n<html>\n<head></head>\n<body>\n<ul>\n{list_items}\n</ul>\n</body>\n</html>"
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        auxiliary_file, clear_auxiliary_files, error_file, length_file, lock_file,
        structure_lock_file, temporary_file, ttl_file, write_no_follow,
    };

    #[test]
    fn sidecar_filenames_match_coursier_v1_layout() {
        let cache = Path::new("/tmp/cache");
        let target = Path::new("/tmp/cache/https/example.com/foo.jar");

        assert_eq!(
            temporary_file(target),
            Path::new("/tmp/cache/https/example.com/.foo.jar.part")
        );
        assert_eq!(
            lock_file(target),
            Path::new("/tmp/cache/https/example.com/foo.jar.lock")
        );
        assert_eq!(
            ttl_file(target),
            Path::new("/tmp/cache/https/example.com/.foo.jar.checked")
        );
        assert_eq!(
            error_file(target),
            Path::new("/tmp/cache/https/example.com/.foo.jar.error")
        );
        assert_eq!(
            length_file(&temporary_file(target)),
            Path::new("/tmp/cache/https/example.com/.foo.jar.part.length")
        );
        assert_eq!(
            auxiliary_file(target, "SHA-1"),
            Path::new("/tmp/cache/https/example.com/.foo.jar__sha1")
        );
        assert_eq!(
            auxiliary_file(target, "SHA-256.computed"),
            Path::new("/tmp/cache/https/example.com/.foo.jar__sha256.computed")
        );
        assert_eq!(
            structure_lock_file(cache),
            Path::new("/tmp/cache/.structure.lock")
        );
    }

    #[test]
    fn write_no_follow_replaces_symlinks_without_modifying_target() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tmp.path().join("victim.txt");
        std::fs::write(&victim, b"untouched").unwrap();

        let link_path = tmp.path().join("link.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&victim, &link_path).unwrap();

        write_no_follow(&link_path, b"safe").unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
        assert_eq!(std::fs::read(&link_path).unwrap(), b"safe");

        let target = tmp.path().join("foo.jar");
        let aux1 = auxiliary_file(&target, "SHA-1");
        let aux2 = auxiliary_file(&target, "SHA-1.computed");
        std::fs::write(&aux1, b"a").unwrap();
        std::fs::write(&aux2, b"b").unwrap();
        clear_auxiliary_files(&target).unwrap();
        assert!(!aux1.exists());
        assert!(!aux2.exists());
    }
}
