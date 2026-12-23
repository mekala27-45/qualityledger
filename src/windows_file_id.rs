//! Windows file identity for the output path check. Canonicalizing two
//! hard links leaves two paths even though they share storage.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io;
use std::mem::size_of;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::Path;

// FILE_ID_INFO from winbase.h. A file ID is unique only within its volume.
#[repr(C)]
#[derive(Default, PartialEq, Eq)]
pub(super) struct FileId {
    volume: u64,
    id: [u8; 16],
}

const FILE_ID_INFO_CLASS: i32 = 18; // FileIdInfo in FILE_INFO_BY_HANDLE_CLASS

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        handle: RawHandle,
        class: i32,
        buffer: *mut c_void,
        size: u32,
    ) -> i32;
}

pub(super) fn get(path: &Path) -> io::Result<Option<FileId>> {
    // Ask only for metadata. Never create or truncate a destination here.
    let file = match OpenOptions::new().access_mode(0).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut info = FileId::default();
    // SAFETY: file owns the handle for the duration of this synchronous
    // call. The buffer has the layout and exact size required by FileIdInfo.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            (&mut info as *mut FileId).cast(),
            size_of::<FileId>() as u32,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("cannot identify {}: {error}", path.display()),
        ));
    }
    Ok(Some(info))
}
