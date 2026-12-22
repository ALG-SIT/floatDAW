//! Unpacks a verified `.tar.gz` package next to the installation it replaces.

use super::{UpdateError, VerifiedPackage};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    ffi::OsStr,
    path::{Component, Path, PathBuf},
};

const EXPANDED_LIMIT: u64 = 1024 * 1024 * 1024;

/// Unpacks into a sibling directory of `installed`, so the later exchange stays on one
/// filesystem. Only plain files and directories below one accepted root are allowed.
pub(super) fn stage(
    package: VerifiedPackage,
    installed: &Path,
    accepts_root: impl Fn(&OsStr) -> bool,
) -> Result<(tempfile::TempDir, PathBuf), UpdateError> {
    let failed = |_| UpdateError::InstallFailed;
    let parent = installed.parent().ok_or(UpdateError::InstallFailed)?;
    let staging = tempfile::Builder::new()
        .prefix(".float-update-")
        .tempdir_in(parent)
        .map_err(failed)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(package.0.as_slice()));
    let mut root = None;
    let mut expanded = 0u64;
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        let path = entry.path().map_err(failed)?.into_owned();
        let mut components = path.components();
        let Some(Component::Normal(name)) = components.next() else {
            return Err(UpdateError::InstallFailed);
        };
        let kind = entry.header().entry_type();
        if !accepts_root(name)
            || components.any(|c| !matches!(c, Component::Normal(_)))
            || !kind.is_file() && !kind.is_dir()
        {
            return Err(UpdateError::InstallFailed);
        }
        let staged = staging.path().join(name);
        if root.get_or_insert_with(|| staged.clone()) != &staged {
            return Err(UpdateError::InstallFailed);
        }
        expanded = expanded
            .checked_add(entry.size())
            .filter(|n| *n <= EXPANDED_LIMIT)
            .ok_or(UpdateError::InstallFailed)?;
        if !entry.unpack_in(staging.path()).map_err(failed)? {
            return Err(UpdateError::InstallFailed);
        }
    }
    let staged = root.ok_or(UpdateError::InstallFailed)?;
    Ok((staging, staged))
}

/// Swaps both directories in one OS operation: on failure the old application remains.
pub(super) fn exchange(installed: &Path, staged: &Path) -> Result<(), UpdateError> {
    renameat_with(CWD, installed, CWD, staged, RenameFlags::EXCHANGE)
        .map_err(|_| UpdateError::InstallFailed)
}

#[cfg(test)]
pub(super) fn fixture(source: &Path, root: &str) -> VerifiedPackage {
    // The VerifiedPackage constructor stands in for the separate Minisign check, not for
    // any of the archive checks.
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut archive = tar::Builder::new(gzip);
    archive.follow_symlinks(false);
    archive.append_dir_all(root, source).unwrap();
    VerifiedPackage(archive.into_inner().unwrap().finish().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchanges_only_when_both_paths_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let installed = tmp.path().join("old");
        let staged = tmp.path().join("new");
        let version = |path: &Path| std::fs::read_to_string(path.join("version")).unwrap();
        std::fs::create_dir(&installed).unwrap();
        std::fs::write(installed.join("version"), "old").unwrap();
        assert_eq!(
            exchange(&installed, &staged),
            Err(UpdateError::InstallFailed)
        );
        assert_eq!(version(&installed), "old");
        std::fs::create_dir(&staged).unwrap();
        std::fs::write(staged.join("version"), "new").unwrap();
        exchange(&installed, &staged).unwrap();
        assert_eq!(version(&installed), "new");
        assert_eq!(version(&staged), "old");
    }

    #[test]
    fn refuses_unexpected_roots_and_links() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("file"), "x").unwrap();
        let installed = tmp.path().join("installed");
        let accepts = |name: &OsStr| name == "app";
        assert!(stage(fixture(&source, "app"), &installed, accepts).is_ok());
        assert!(stage(fixture(&source, "other"), &installed, accepts).is_err());
        std::os::unix::fs::symlink("/etc", source.join("link")).unwrap();
        assert!(stage(fixture(&source, "app"), &installed, accepts).is_err());
    }
}
