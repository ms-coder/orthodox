//! Create links (T3.2 owns this file; F18). Symbolic: `fs.symlink(target, link)` with `target`
//! stored verbatim (`SymbolicRelative`: relative to the link's real folder); hard: `fs.hard_link(target, link)` (refuse directories with a clear error).
//! An existing `link` is an error (never replaced silently); `ctx.note_created(link)` on success.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::ctx::{ErrorResolution, JobCtx};
use crate::error::JobError;
use crate::event::Operation;
use crate::spec::LinkKind;

/// Create `link` pointing at `target`.
pub fn run(ctx: &mut JobCtx, target: &Path, link: &Path, kind: LinkKind) -> Result<(), JobError> {
    if !link.is_absolute() {
        return Err(JobError::Invalid(format!(
            "link path must be absolute: {}",
            link.display()
        )));
    }
    if target.as_os_str().is_empty() {
        return Err(JobError::Invalid("link target is empty".into()));
    }
    if kind == LinkKind::Hard {
        if !target.is_absolute() {
            return Err(JobError::Invalid(format!(
                "hard link target must be absolute: {}",
                target.display()
            )));
        }
        // Directories cannot be hard-linked; say so instead of passing on a bare EPERM.
        let st = ctx.attempt(target, Operation::Link, |fs| fs.lstat(target))?;
        match st {
            None => return Ok(()),
            Some(st) if st.is_dir() => {
                return Err(JobError::io(
                    target,
                    io::Error::new(
                        io::ErrorKind::IsADirectory,
                        "hard links to directories are not allowed",
                    ),
                ));
            }
            Some(_) => {}
        }
    }

    ctx.set_totals(1, 0);
    ctx.set_current(link);
    let relative;
    let target = if kind == LinkKind::SymbolicRelative {
        if !target.is_absolute() {
            return Err(JobError::Invalid(format!(
                "target of a relative link must be given as an absolute path: {}",
                target.display()
            )));
        }
        let Some(text) = ctx.attempt(link, Operation::Link, |_| {
            real_relative_target(link, target)
        })?
        else {
            return Ok(());
        };
        relative = text;
        relative.as_path()
    } else {
        target
    };
    let result = loop {
        ctx.checkpoint()?;
        let fs = ctx.fs();
        let r = match kind {
            LinkKind::Symbolic | LinkKind::SymbolicRelative => fs.symlink(target, link),
            LinkKind::Hard => fs.hard_link(target, link),
        };
        match r {
            Ok(()) => break Some(()),
            // Never replaced silently, and asking "retry" would not help.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(JobError::io(link, e));
            }
            Err(e) => match ctx.resolve_error(link, Operation::Link, &e)? {
                ErrorResolution::Retry => {}
                ErrorResolution::Skip => break None,
            },
        }
    };
    if result.is_some() {
        ctx.file_done();
        ctx.note_created(link);
    }
    Ok(())
}

/// The text of a relative symlink at `link` that reaches `target`. The kernel resolves such a text
/// from the folder the link really is in, so both folders are looked up first (`canonicalize`:
/// symlinks and `..` resolved). The target's own last name is kept: a link to a symlink points at
/// that symlink.
fn real_relative_target(link: &Path, target: &Path) -> io::Result<PathBuf> {
    let (Some(dir), Some(name)) = (link.parent(), link.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the link path names no new entry",
        ));
    };
    let real_link = std::fs::canonicalize(dir)?.join(name);
    let real_target = match (target.parent(), target.file_name()) {
        (Some(dir), Some(name)) => std::fs::canonicalize(dir)?.join(name),
        _ => std::fs::canonicalize(target)?,
    };
    Ok(relative_target(&real_link, &real_target))
}

/// Textual relative path from the directory containing `link` to `target`:
/// `relative_target("/a/b/l", "/a/c/t") == "../c/t"`. Both paths must be absolute (otherwise
/// `target` is returned unchanged); no file system access. Only meaningful for REAL paths (no
/// symlinked folders, no `..`): the engine resolves both before calling this.
pub fn relative_target(link: &Path, target: &Path) -> PathBuf {
    if !link.is_absolute() || !target.is_absolute() {
        return target.to_path_buf();
    }
    let base: Vec<Component<'_>> = link
        .parent()
        .map_or_else(Vec::new, |p| p.components().collect());
    let tgt: Vec<Component<'_>> = target.components().collect();
    let common = base.iter().zip(&tgt).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..base.len() {
        out.push("..");
    }
    for c in &tgt[common..] {
        out.push(c.as_os_str());
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_targets() {
        let r = |l: &str, t: &str| relative_target(Path::new(l), Path::new(t));
        assert_eq!(r("/a/b/l", "/a/c/t"), PathBuf::from("../c/t"));
        assert_eq!(r("/a/l", "/a/t"), PathBuf::from("t"));
        assert_eq!(r("/a/b/c/l", "/a/t"), PathBuf::from("../../t"));
        assert_eq!(r("/a/l", "/a"), PathBuf::from("."));
        assert_eq!(r("/a/b/l", "/a"), PathBuf::from(".."));
        assert_eq!(r("/a/l", "/a/l/x"), PathBuf::from("l/x"));
        assert_eq!(r("/l", "/t/u"), PathBuf::from("t/u"));
        assert_eq!(r("rel/l", "/t"), PathBuf::from("/t"));
    }
}
