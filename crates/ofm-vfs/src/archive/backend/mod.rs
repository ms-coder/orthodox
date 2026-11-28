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

/// Windows file time (100 ns units since 1601, UTC) to unix ns; 7z and zip NTFS fields use it.
fn filetime_to_unix_ns(ft: u64) -> i128 {
    const EPOCH_DIFF: i128 = 116_444_736_000_000_000; // 1601 -> 1970 in 100 ns units
    (i128::from(ft) - EPOCH_DIFF) * 100
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_time_converts_to_unix_time() {
        // 2023-01-01T00:00:00Z, and one second before the unix epoch.
        assert_eq!(
            filetime_to_unix_ns(133_170_048_000_000_000),
            1_672_531_200 * 1_000_000_000
        );
        assert_eq!(filetime_to_unix_ns(116_444_735_990_000_000), -1_000_000_000);
    }
}
