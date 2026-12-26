//! NTFS junctions (directory mount points): a directory that stands for another directory on a local volume. Unlike a
//! directory symlink, making one needs no privilege (a symlink needs Developer Mode or an elevated process), which is
//! why the resource pack overlay (#1688) and the mod content overlay (#7144) link folders with them on Windows.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetDriveTypeW,
    MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;

const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;

/// Makes `at` a junction to the directory `target`.
///
/// - `at` must not exist, and its parent must. `target` need not exist: the junction names it without checking, and
///   is followed only when opened.
/// - `target` and `at`'s parent must be on a local drive (`C:\…`, or `\\?\C:\…`): a share, a UNC path or a network
///   drive is refused with [`io::ErrorKind::Unsupported`], since a junction is followed on the machine that holds it,
///   where another machine's drive letter means nothing.
/// - A `target` whose path is too long for a reparse point (`MAXIMUM_REPARSE_DATA_BUFFER_SIZE`, 16 KiB with its
///   header: about 8,180 UTF-16 units) is refused with [`io::ErrorKind::InvalidInput`].
/// - These refusals come before anything is made. Otherwise the error is the OS's from making `at` or from setting
///   its reparse point (a filesystem without reparse points, such as FAT); `at` is then removed again, so an error
///   leaves no folder behind.
pub fn make(target: &Path, at: &Path) -> io::Result<()> {
    let target = local_path(target)?;
    let at_absolute = std::path::absolute(at)?;
    local_path(at_absolute.parent().unwrap_or(&at_absolute))?;
    let name: Vec<u16> = r"\??\".encode_utf16().chain(target).collect();
    let buffer = mount_point_buffer(&name)?;
    // What `mklink /J` does, without its ~100 ms `cmd` process per directory: an empty
    // directory given a mount point reparse point naming the target.
    std::fs::create_dir(at)?;
    set_reparse_point(at, &buffer).inspect_err(|_| {
        let _ = std::fs::remove_dir(at);
    })
}

/// `path` made absolute, as a drive path (`C:\…`, without a `\\?\` prefix), when its drive is not a share.
fn local_path(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    let wide: Vec<u16> = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) => path.as_os_str().encode_wide().collect(),
            // `\\?\C:\…`: the same path without its four-unit prefix.
            Prefix::VerbatimDisk(_) => path.as_os_str().encode_wide().skip(4).collect(),
            _ => return Err(not_local()),
        },
        _ => return Err(not_local()),
    };
    // `C:\` and its nul.
    let root: Vec<u16> = wide[..2]
        .iter()
        .copied()
        .chain([u16::from(b'\\'), 0])
        .collect();
    // SAFETY: `root` is a nul-terminated drive root, read for this synchronous call.
    if unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_REMOTE {
        return Err(not_local());
    }
    Ok(wide)
}

fn not_local() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "a junction is made on a local drive and points at one",
    )
}

/// The REPARSE_DATA_BUFFER of a mount point naming `name` (UTF-16, `\??\` prefixed), with an empty print name. A
/// name too long for the buffer is an [`io::ErrorKind::InvalidInput`] error, so the caller links another way.
fn mount_point_buffer(name: &[u16]) -> io::Result<Vec<u8>> {
    let too_long = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the target's path is too long for a junction",
        )
    };
    // Tag, data length and reserved (8 bytes), the four name offsets and lengths (8), the name and its NUL, then
    // the empty print name's NUL.
    if 20 + name.len() * 2 > MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize {
        return Err(too_long());
    }
    let name_bytes = u16::try_from(name.len() * 2).map_err(|_| too_long())?;
    let print_offset = name_bytes.checked_add(2).ok_or_else(too_long)?;
    let data_len = name_bytes.checked_add(12).ok_or_else(too_long)?;
    let mut buffer = Vec::with_capacity(16 + name.len() * 2 + 4);
    buffer.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend(data_len.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(name_bytes.to_le_bytes());
    buffer.extend(print_offset.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(name.iter().flat_map(|c| c.to_le_bytes()));
    buffer.extend([0; 4]);
    Ok(buffer)
}

fn set_reparse_point(at: &Path, buffer: &[u8]) -> io::Result<()> {
    let dir = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(at)?;
    let mut returned = 0;
    // SAFETY: a live directory handle for this synchronous call, `buffer` is a whole REPARSE_DATA_BUFFER of the
    // length passed and outlives the call, and FSCTL_SET_REPARSE_POINT writes no output.
    let ok = unsafe {
        windows_sys::Win32::System::IO::DeviceIoControl(
            dir.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn mount_point_buffer_layout() {
        let name: Vec<u16> = r"\??\C:\a".encode_utf16().collect();
        let bytes = u16::try_from(name.len() * 2).unwrap();
        let buffer = super::mount_point_buffer(&name).unwrap();
        assert_eq!(buffer[..4], 0xA000_0003u32.to_le_bytes());
        assert_eq!(buffer[4..6], (bytes + 12).to_le_bytes());
        assert_eq!(buffer[8..10], 0u16.to_le_bytes());
        assert_eq!(buffer[10..12], bytes.to_le_bytes());
        assert_eq!(buffer[12..14], (bytes + 2).to_le_bytes());
        assert_eq!(buffer.len(), 16 + usize::from(bytes) + 4);
        // Past the 8-byte header, the length field counts the rest of the buffer.
        assert_eq!(usize::from(bytes) + 12, buffer.len() - 8);
    }

    #[test]
    fn names_too_long_for_the_length_fields_are_errors() {
        // 32764 units is 65528 bytes: the name fits, its length field sums do not.
        let name = vec![b'a' as u16; 32_764];
        assert!(super::mount_point_buffer(&name).is_err());
        assert!(super::mount_point_buffer(&vec![0; 32_768]).is_err());
        assert!(super::mount_point_buffer(&[0; 100]).is_ok());
    }

    /// A reparse point holds at most 16,384 bytes (winnt.h's `MAXIMUM_REPARSE_DATA_BUFFER_SIZE`): 20 bytes of
    /// fields and NULs, so a name of 8,182 units fills it and one more is refused.
    #[test]
    fn a_name_past_the_reparse_point_limit_is_invalid_input() {
        let fits = super::mount_point_buffer(&vec![b'a' as u16; 8_182]).unwrap();
        assert_eq!(fits.len(), 16_384);
        let refused = super::mount_point_buffer(&vec![b'a' as u16; 8_183]).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
    }

    /// A share is refused before anything is made: the junction would be followed by the server.
    #[test]
    fn a_junction_to_a_share_is_unsupported_and_leaves_nothing() {
        let at =
            std::env::temp_dir().join(format!("sunrise-junction-share-{}", std::process::id()));
        let _ = std::fs::remove_dir(&at);
        let refused = super::make(std::path::Path::new(r"\\server\share\assets"), &at).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::Unsupported);
        assert!(
            std::fs::symlink_metadata(&at).is_err(),
            "a refused junction left a folder"
        );
    }
}
