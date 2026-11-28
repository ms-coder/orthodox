//! Path handling that never guesses where `..` leads.
//!
//! `a/link/..` is NOT `a` when `link` is a symlink: only the file system knows. So no code that
//! touches the file system may remove a `..` component textually. It either keeps the path as it
//! is ([`tidy`]) and lets the kernel resolve it, or asks the kernel what it means
//! ([`resolve_dotdot`]) where a `..`-free spelling is needed (panel locations, and everything that
//! goes through GIO, which collapses `..` textually).

use std::path::{Component, Path, PathBuf};

/// `path` without `.` components and redundant slashes. `..` is kept. No file system access.
pub fn tidy(path: &Path) -> PathBuf {
    let out: PathBuf = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    if out.as_os_str().is_empty() && !path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Whether `path` has a `..` component.
pub fn has_dotdot(path: &Path) -> bool {
    path.components().any(|c| c == Component::ParentDir)
}

/// `path` with the part up to its last `..` replaced by the real directory the kernel finds there;
/// what follows the last `..` keeps its spelling (symlinks included). A path without `..`, and one
/// whose `..` part cannot be resolved, comes back unchanged.
///
/// Does file I/O: never call it on the GTK main thread.
pub fn resolve_dotdot(path: &Path) -> PathBuf {
    let parts: Vec<Component<'_>> = path.components().collect();
    let Some(last) = parts.iter().rposition(|c| *c == Component::ParentDir) else {
        return path.to_path_buf();
    };
    let head: PathBuf = parts[..=last].iter().collect();
    match std::fs::canonicalize(head) {
        Ok(mut real) => {
            real.extend(&parts[last + 1..]);
            real
        }
        Err(_) => path.to_path_buf(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn tidy_keeps_dotdot() {
        let t = |s: &str| tidy(Path::new(s));
        assert_eq!(t("/a//b/./c/").as_os_str(), Path::new("/a/b/c").as_os_str());
        assert_eq!(t("/a/link/..").as_os_str(), "/a/link/..");
        assert_eq!(t("./../x/.").as_os_str(), "../x");
        assert_eq!(t("/..").as_os_str(), "/..");
        assert_eq!(t(".").as_os_str(), ".");
        assert_eq!(t("").as_os_str(), "");
    }

    #[test]
    fn resolve_follows_the_symlink_before_the_dotdot() {
        let t = tempdir("resolve");
        std::fs::create_dir_all(t.join("data/proj/sub")).unwrap();
        std::fs::create_dir_all(t.join("work")).unwrap();
        std::os::unix::fs::symlink(t.join("data/proj/sub"), t.join("work/link")).unwrap();
        std::os::unix::fs::symlink("sub", t.join("data/proj/alias")).unwrap();

        assert_eq!(resolve_dotdot(&t.join("work/link/..")), t.join("data/proj"));
        // What follows the last `..` keeps its spelling, symlinks and missing names included.
        assert_eq!(
            resolve_dotdot(&t.join("work/link/../alias/new")),
            t.join("data/proj/alias/new")
        );
        assert_eq!(resolve_dotdot(&t.join("work/link")), t.join("work/link"));
        let gone = t.join("work/gone/../x");
        assert_eq!(resolve_dotdot(&gone), gone);
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// A fresh directory (canonical spelling) below the system temp directory.
    fn tempdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ofm-paths-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }
}
