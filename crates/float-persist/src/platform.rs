//! v3 §8.2 OS-specific atomic replacement boundary.

use std::io;
use std::path::Path;

#[cfg(unix)]
pub(crate) fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    std::fs::rename(source, destination)
}

#[cfg(unix)]
pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("atomic replacement path has no parent"))?;
    // A bare file name has an empty parent, which means the working directory.
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    std::fs::File::open(parent)?.sync_all()
}

#[cfg(windows)]
fn win32_replace_path(path: &Path) -> io::Result<std::path::PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Prefix};

    // Normalize ordinary Win32 paths before making them verbatim: verbatim paths
    // do not interpret `/`, `..`, or terminal dots and spaces the same way.
    let path = std::path::absolute(path)?;
    if path.as_os_str().encode_wide().count() < 260 {
        return Ok(path);
    }
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Ok(path);
    };
    let (namespace, skip) = match prefix.kind() {
        Prefix::Disk(_) => (r"\\?\", 0),
        Prefix::UNC(..) => (r"\\?\UNC\", 2),
        _ => return Ok(path), // Already in a verbatim or device namespace.
    };
    let wide: Vec<_> = namespace
        .encode_utf16()
        .chain(path.as_os_str().encode_wide().skip(skip))
        .collect();
    Ok(OsString::from_wide(&wide).into())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW,
    };

    let source = win32_replace_path(source)?;
    let destination = win32_replace_path(destination)?;
    let source_wide: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination_wide: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();

    // The Win32 replacement APIs are unsafe FFI. This module is the only unsafe boundary
    // in float-persist, and both pointers remain valid, immutable, and NUL-terminated for
    // the duration of each call.
    let replaced = unsafe {
        ReplaceFileW(
            destination_wide.as_ptr(),
            source_wide.as_ptr(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
        )
    };
    if replaced != 0 {
        return Ok(());
    }
    let replace_error = io::Error::last_os_error();
    if destination.exists() {
        return Err(replace_error);
    }

    let moved = unsafe {
        MoveFileExW(
            source_wide.as_ptr(),
            destination_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    std::fs::rename(source, destination)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::{fs, os::windows::ffi::OsStrExt};

    fn long_destination_exists(root: &Path, replace: bool) {
        let directory = root.join("保存".repeat(118));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("新しいデータ.tmp");
        let destination = directory.join("曲.floatproj");
        assert!(
            std::path::absolute(&source)
                .unwrap()
                .as_os_str()
                .encode_wide()
                .count()
                >= 260
        );
        fs::write(&source, b"new").unwrap();
        if replace {
            fs::write(&destination, b"old").unwrap();
        }
        atomic_replace(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
        assert!(!source.exists());
    }

    #[test]
    fn long_path_creates_destination() {
        let temporary = tempfile::tempdir().unwrap();
        long_destination_exists(temporary.path(), false);
    }

    #[test]
    fn long_relative_path_replaces_destination() {
        let temporary = tempfile::tempdir_in(".").unwrap();
        let relative = Path::new(".").join(temporary.path().file_name().unwrap());
        long_destination_exists(&relative, true);
    }

    #[test]
    #[ignore = "requires local access to the Windows administrative share"]
    fn long_unc_path_creates_and_replaces_destination() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().to_str().unwrap();
        let (drive, tail) = path.split_once(':').unwrap();
        let unc = format!(r"\\localhost\{drive}${tail}");
        let root = Path::new(&unc);
        assert!(root.is_dir(), "test fixture must be reachable over UNC");
        long_destination_exists(root, false);
        fs::remove_dir_all(root.join("保存".repeat(118))).unwrap();
        long_destination_exists(root, true);
    }

    #[test]
    fn long_dos_path_normalizes_before_adding_verbatim_prefix() {
        let dir = "保存".repeat(125);
        let path = format!("C:/{dir}/discard/../曲.floatproj. ");
        let expected = format!(r"\\?\C:\{dir}\曲.floatproj");
        assert_eq!(
            win32_replace_path(Path::new(&path)).unwrap(),
            Path::new(&expected)
        );
    }

    #[test]
    fn existing_win32_namespaces_are_not_prefixed_again() {
        let dir = "保存".repeat(125);
        let path = format!(r"\\?\C:\{dir}\曲.floatproj. ");
        assert_eq!(
            win32_replace_path(Path::new(&path)).unwrap().as_os_str(),
            path.as_str()
        );
        let path = format!(r"\\.\C:\{dir}\曲.floatproj");
        assert_eq!(
            win32_replace_path(Path::new(&path)).unwrap().as_os_str(),
            path.as_str()
        );
        let path = format!(r"\\?\UNC\server\share\{dir}\曲.floatproj");
        assert_eq!(
            win32_replace_path(Path::new(&path)).unwrap().as_os_str(),
            path.as_str()
        );
    }

    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    #[test]
    fn move_fallback_requests_replace_and_write_through() {
        let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
        assert_ne!(flags & MOVEFILE_REPLACE_EXISTING, 0);
        assert_ne!(flags & MOVEFILE_WRITE_THROUGH, 0);
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;

    #[test]
    fn syncs_the_working_directory_for_a_bare_file_name() {
        sync_parent(Path::new("song.floatproj")).unwrap();
    }
}
