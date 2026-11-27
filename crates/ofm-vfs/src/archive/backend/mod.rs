//! Format backends (owned by T6.1; one file per library so they can be built in parallel).
//!
//! | file | formats | crate (ADR-0008) |
//! |---|---|---|
//! | `zip.rs` | zip | `zip` (random access: central directory, `visit` seeks per entry) |
//! | `tar.rs` | tar, tar.gz/bz2/xz/zst | `tar` + `flate2`, `bzip2`, `lzma-rust2` (xz), `zstd` |
//! | `sevenz.rs` | 7z | `sevenz-rust2` |
//!
//! Every backend exposes `pub fn open(...) -> Result<Box<dyn ArchiveReader>, ArchiveError>`:
//! build the index with `IndexBuilder`, never trust a stored size/path, honour `ArchiveLimits`.

use std::path::Path;

use ofm_core::CancelToken;

use super::error::ArchiveError;
use super::format::ArchiveFormat;
use super::limits::ArchiveLimits;
use super::password::PasswordProvider;
use super::reader::ArchiveReader;

pub(crate) mod multistream;
pub mod sevenz;
pub mod stream;
pub mod tar;
pub mod zip;

/// Dispatch to the backend for `format`. The reader borrows `passwords` (visited lazily for
/// encrypted entries), hence the `+ 'p` on the trait object.
pub fn open<'p>(
    format: ArchiveFormat,
    path: &Path,
    passwords: &'p dyn PasswordProvider,
    limits: &ArchiveLimits,
    cancel: &CancelToken,
) -> Result<Box<dyn ArchiveReader + 'p>, ArchiveError> {
    match format {
        ArchiveFormat::Zip => zip::open(path, passwords, limits, cancel),
        ArchiveFormat::SevenZ => sevenz::open(path, passwords, limits, cancel),
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarZst => tar::open(format, path, passwords, limits, cancel),
    }
}
