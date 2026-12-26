use super::*;
use std::ffi::{c_void, OsString};
use std::mem::{offset_of, size_of, zeroed, MaybeUninit};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            NtCreateFile, FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
            FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
        },
    },
    Win32::{
        Foundation::{
            RtlNtStatusToDosError, ERROR_LOCK_VIOLATION, ERROR_NO_MORE_FILES, HANDLE,
            INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, UNICODE_STRING,
        },
        Storage::FileSystem::{
            CreateFileW, FileBasicInfo, FileDispositionInfo, FileIdBothDirectoryInfo,
            FileIdBothDirectoryRestartInfo, FileIdInfo, FileRenameInfo,
            GetFileInformationByHandleEx, LockFileEx, SetFileInformationByHandle, DELETE,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_BASIC_INFO, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_ID_BOTH_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
            FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, OPEN_EXISTING, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

pub(crate) struct DirectoryHandle(OwnedHandle);

impl DirectoryHandle {
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(self.0.try_clone()?))
    }

    pub(crate) fn verify_same_directory(&self, expected: &Self) -> io::Result<()> {
        require_same_node(
            self.0.as_raw_handle(),
            expected.0.as_raw_handle(),
            "retained directory",
        )
    }

    pub(crate) fn open_root(root: &Path) -> io::Result<Self> {
        validate_canonical_root(root)?;
        let mut anchor = PathBuf::new();
        let mut relative_components = Vec::new();
        for component in root.components() {
            match component {
                Component::Prefix(prefix) => anchor.push(prefix.as_os_str()),
                Component::RootDir => anchor.push(Path::new("\\")),
                Component::Normal(component) => {
                    relative_components.push(component.to_str().ok_or_else(|| {
                        invalid_input("retained artifact root component must be valid UTF-8")
                    })?);
                }
                _ => {
                    return Err(invalid_input(
                        "retained artifact root must be an absolute normal path",
                    ));
                }
            }
        }
        if !anchor.has_root() {
            return Err(invalid_input(
                "retained artifact root has no fixed volume root",
            ));
        }
        let mut path = anchor.as_os_str().encode_wide().collect::<Vec<_>>();
        path.push(0);
        // SAFETY: path is NUL-terminated and all pointer arguments remain live for the call.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateFileW returned a new owned handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        require_directory(handle.as_raw_handle())?;
        let mut current = handle;
        for component in relative_components {
            current = nt_open_directory(&current, component, FILE_OPEN)?;
        }
        Ok(Self(current))
    }

    pub(crate) fn open_directory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        nt_open_directory(&self.0, component, FILE_OPEN).map(Self)
    }

    pub(crate) fn open_or_create_directory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        nt_open_directory(&self.0, component, FILE_OPEN_IF).map(Self)
    }

    pub(crate) fn create_directory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        nt_open_directory(&self.0, component, FILE_CREATE).map(Self)
    }

    pub(crate) fn create_new_file(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        let handle = nt_create_relative(
            &self.0,
            file_name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        require_regular_file(handle.as_raw_handle())?;
        Ok(File::from(handle))
    }

    pub(crate) fn create_new_terminal_stage(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        let handle = nt_create_relative_with_share(
            &self.0,
            file_name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            FILE_SHARE_READ,
        )?;
        require_regular_file(handle.as_raw_handle())?;
        Ok(File::from(handle))
    }

    pub(crate) fn open_existing_terminal_stage(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        let handle = nt_create_relative_with_share(
            &self.0,
            file_name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            FILE_SHARE_READ,
        )?;
        require_regular_file(handle.as_raw_handle())?;
        Ok(File::from(handle))
    }

    pub(crate) fn open_and_lock_file(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        let handle = nt_create_relative(
            &self.0,
            file_name,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE,
            FILE_OPEN_IF,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        require_regular_file(handle.as_raw_handle())?;
        // SAFETY: OVERLAPPED is valid when zero-initialized for synchronous range locking.
        let mut overlapped = unsafe { zeroed() };
        // SAFETY: the retained handle and OVERLAPPED buffer remain live for the lock call.
        if unsafe {
            LockFileEx(
                handle.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, error));
            }
            return Err(error);
        }
        Ok(File::from(handle))
    }

    pub(crate) fn open_existing_file(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        let handle = nt_create_relative(
            &self.0,
            file_name,
            FILE_GENERIC_READ | SYNCHRONIZE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        require_regular_file(handle.as_raw_handle())?;
        Ok(File::from(handle))
    }

    pub(crate) fn open_existing_deletable_file(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        let handle = nt_create_relative(
            &self.0,
            file_name,
            FILE_GENERIC_READ | DELETE | SYNCHRONIZE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        require_regular_file(handle.as_raw_handle())?;
        Ok(File::from(handle))
    }

    pub(crate) fn open_existing_executable(&self, file_name: &str) -> io::Result<File> {
        self.open_existing_read_stable_file(file_name)
    }

    pub(crate) fn open_existing_read_stable_file(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        let handle = nt_create_relative_with_share(
            &self.0,
            file_name,
            FILE_GENERIC_READ | SYNCHRONIZE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            FILE_SHARE_READ,
        )?;
        require_regular_file(handle.as_raw_handle())?;
        Ok(File::from(handle))
    }

    pub(crate) fn exact_regular_file_names(&self) -> io::Result<BTreeSet<String>> {
        let byte_capacity: usize = 64 * 1024;
        let mut storage = vec![0_usize; byte_capacity.div_ceil(size_of::<usize>())];
        let mut class = FileIdBothDirectoryRestartInfo;
        let mut names = BTreeSet::new();
        loop {
            // SAFETY: the retained directory handle and aligned storage remain live.
            let status = unsafe {
                GetFileInformationByHandleEx(
                    self.0.as_raw_handle(),
                    class,
                    storage.as_mut_ptr().cast(),
                    u32::try_from(storage.len() * size_of::<usize>())
                        .map_err(|_| invalid_input("directory enumeration buffer is too large"))?,
                )
            };
            if status == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                    break;
                }
                return Err(error);
            }
            class = FileIdBothDirectoryInfo;
            let available = storage.len() * size_of::<usize>();
            let base = storage.as_ptr().cast::<u8>();
            let mut offset = 0_usize;
            loop {
                if offset
                    .checked_add(size_of::<FILE_ID_BOTH_DIR_INFO>())
                    .is_none_or(|end| end > available)
                {
                    return Err(invalid_input(
                        "retained directory enumeration returned a truncated record",
                    ));
                }
                // SAFETY: offset was bounds-checked and storage has native alignment.
                let info = unsafe { &*base.add(offset).cast::<FILE_ID_BOTH_DIR_INFO>() };
                let name_bytes = usize::try_from(info.FileNameLength)
                    .map_err(|_| invalid_input("directory entry name is too long"))?;
                if name_bytes % size_of::<u16>() != 0 {
                    return Err(invalid_input(
                        "directory entry name has an invalid UTF-16 byte length",
                    ));
                }
                let name_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
                let name_end = offset
                    .checked_add(name_offset)
                    .and_then(|start| start.checked_add(name_bytes))
                    .ok_or_else(|| invalid_input("directory entry name length overflow"))?;
                if name_end > available {
                    return Err(invalid_input(
                        "retained directory enumeration returned a truncated name",
                    ));
                }
                // SAFETY: name range is within the aligned OS buffer and has even byte length.
                let name_units = unsafe {
                    std::slice::from_raw_parts(
                        base.add(offset + name_offset).cast::<u16>(),
                        name_bytes / size_of::<u16>(),
                    )
                };
                let name = OsString::from_wide(name_units).into_string().map_err(|_| {
                    invalid_input("retained directory entry name must be valid UTF-8")
                })?;
                if !matches!(name.as_str(), "." | "..") {
                    if info.FileAttributes
                        & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                        != 0
                    {
                        return Err(invalid_input(
                            "retained artifact directory contains a non-regular entry",
                        ));
                    }
                    validate_component(&name)?;
                    let file = self.open_existing_read_stable_file(&name)?;
                    self.verify_file(&name, &file)?;
                    if !names.insert(name) {
                        return Err(invalid_input(
                            "retained directory enumeration produced a duplicate entry",
                        ));
                    }
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                offset = offset
                    .checked_add(
                        usize::try_from(info.NextEntryOffset)
                            .map_err(|_| invalid_input("directory entry offset does not fit"))?,
                    )
                    .ok_or_else(|| invalid_input("directory entry offset overflow"))?;
            }
        }
        Ok(names)
    }

    pub(crate) fn verify_path(&self, path: &Path) -> io::Result<()> {
        let current = Self::open_root(path)?;
        require_same_node(
            self.0.as_raw_handle(),
            current.0.as_raw_handle(),
            "directory",
        )
    }

    pub(crate) fn verify_file(&self, file_name: &str, file: &File) -> io::Result<()> {
        validate_component(file_name)?;
        let current = nt_create_relative(
            &self.0,
            file_name,
            FILE_GENERIC_READ | SYNCHRONIZE,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )?;
        require_regular_file(current.as_raw_handle())?;
        require_same_node(file.as_raw_handle(), current.as_raw_handle(), "artifact")
    }

    pub(crate) fn install_file_no_replace_terminal(
        &self,
        staged_file: &File,
        staged_name: &str,
        final_name: &str,
        mut verify_before_commit: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.verify_file(staged_name, staged_file)?;
        validate_component(final_name)?;
        let (storage, total_bytes) = build_rename_buffer(self.0.as_raw_handle(), final_name)?;
        verify_before_commit()?;
        self.verify_file(staged_name, staged_file)?;
        verify_before_commit()?;
        // SAFETY: staged_file, directory handle, and rename buffer remain live.
        if unsafe {
            SetFileInformationByHandle(
                staged_file.as_raw_handle(),
                FileRenameInfo,
                storage.as_ptr().cast(),
                total_bytes,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn publish_staged_file_no_replace(
        &self,
        staged_file: &File,
        staged_name: &str,
        final_name: &str,
        _verify_before_staged_unlink: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.verify_file(staged_name, staged_file)?;
        validate_component(final_name)?;
        let (storage, total_bytes) = build_rename_buffer(self.0.as_raw_handle(), final_name)?;
        // SAFETY: staged_file and directory handles are live and storage owns the full buffer.
        if unsafe {
            SetFileInformationByHandle(
                staged_file.as_raw_handle(),
                FileRenameInfo,
                storage.as_ptr().cast(),
                total_bytes,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn discard_same_file(
        &self,
        staged_file: &File,
        staged_name: &str,
    ) -> io::Result<()> {
        self.verify_file(staged_name, staged_file)?;
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: staged_file is live and disposition has the declared layout and size.
        if unsafe {
            SetFileInformationByHandle(
                staged_file.as_raw_handle(),
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn install_directory_no_replace_checked(
        &self,
        _staged_name: &str,
        _final_name: &str,
        _verify_after_commit: impl FnMut() -> io::Result<()>,
    ) -> Result<(), DirectoryInstallError> {
        Err(DirectoryInstallError::before_commit(io::Error::new(
            io::ErrorKind::Unsupported,
            "atomic retained directory publication is unsupported on Windows",
        )))
    }

    pub(crate) fn discard_empty_same_directory(
        &self,
        _component: &str,
        _expected: &Self,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "retained directory cleanup is unsupported on Windows",
        ))
    }
}

fn build_rename_buffer(root_directory: HANDLE, final_name: &str) -> io::Result<(Vec<usize>, u32)> {
    let final_name = final_name.encode_utf16().collect::<Vec<_>>();
    let name_bytes = final_name
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or_else(|| invalid_input("artifact name is too long"))?;
    let total_bytes = offset_of!(FILE_RENAME_INFO, FileName)
        .checked_add(name_bytes)
        .ok_or_else(|| invalid_input("artifact name is too long"))?;
    let mut storage = vec![0_usize; total_bytes.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: storage is aligned for FILE_RENAME_INFO and sized for the complete name.
    unsafe {
        (*info).Anonymous.ReplaceIfExists = false;
        (*info).RootDirectory = root_directory;
        (*info).FileNameLength =
            u32::try_from(name_bytes).map_err(|_| invalid_input("artifact name is too long"))?;
        std::ptr::copy_nonoverlapping(
            final_name.as_ptr(),
            (*info).FileName.as_mut_ptr(),
            final_name.len(),
        );
    }
    let total_bytes =
        u32::try_from(total_bytes).map_err(|_| invalid_input("rename buffer is too long"))?;
    Ok((storage, total_bytes))
}

fn nt_open_directory(
    parent: &OwnedHandle,
    component: &str,
    disposition: u32,
) -> io::Result<OwnedHandle> {
    let handle = nt_create_relative(
        parent,
        component,
        FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        disposition,
        FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
    )?;
    require_directory(handle.as_raw_handle())?;
    Ok(handle)
}

fn nt_create_relative(
    parent: &OwnedHandle,
    component: &str,
    desired_access: u32,
    disposition: u32,
    create_options: u32,
) -> io::Result<OwnedHandle> {
    nt_create_relative_with_share(
        parent,
        component,
        desired_access,
        disposition,
        create_options,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )
}

fn nt_create_relative_with_share(
    parent: &OwnedHandle,
    component: &str,
    desired_access: u32,
    disposition: u32,
    create_options: u32,
    share_access: u32,
) -> io::Result<OwnedHandle> {
    let mut name = component.encode_utf16().collect::<Vec<_>>();
    let byte_len = name
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|length| u16::try_from(length).ok())
        .ok_or_else(|| invalid_input("retained artifact path component is too long"))?;
    let mut unicode_name = UNICODE_STRING {
        Length: byte_len,
        MaximumLength: byte_len,
        Buffer: name.as_mut_ptr(),
    };
    let object_attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &mut unicode_name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut status_block = MaybeUninit::<IO_STATUS_BLOCK>::uninit();
    let mut handle = MaybeUninit::<HANDLE>::uninit();
    // SAFETY: RootDirectory and all pointed-to structures remain live through NtCreateFile.
    let status = unsafe {
        NtCreateFile(
            handle.as_mut_ptr(),
            desired_access,
            &object_attributes,
            status_block.as_mut_ptr(),
            null(),
            FILE_ATTRIBUTE_NORMAL,
            share_access,
            disposition,
            create_options,
            null(),
            0,
        )
    };
    if status < 0 {
        // SAFETY: RtlNtStatusToDosError is a pure status-code conversion.
        let error = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    // SAFETY: successful NtCreateFile initialized a new owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.assume_init()) })
}

fn basic_info(handle: *mut c_void) -> io::Result<FILE_BASIC_INFO> {
    // SAFETY: GetFileInformationByHandleEx initializes info on success.
    let mut info = unsafe { zeroed::<FILE_BASIC_INFO>() };
    // SAFETY: handle is live and info is valid writable storage of the declared size.
    let status = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if status == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn require_directory(handle: *mut c_void) -> io::Result<()> {
    let attributes = basic_info(handle)?.FileAttributes;
    if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 || attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(invalid_input(
            "retained artifact root must be a non-reparse directory",
        ));
    }
    Ok(())
}

fn require_regular_file(handle: *mut c_void) -> io::Result<()> {
    let attributes = basic_info(handle)?.FileAttributes;
    if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(invalid_input(
            "retained artifact must be a regular non-reparse file",
        ));
    }
    Ok(())
}

fn require_same_node(left: *mut c_void, right: *mut c_void, label: &str) -> io::Result<()> {
    fn identity(handle: *mut c_void) -> io::Result<FILE_ID_INFO> {
        let mut info = MaybeUninit::<FILE_ID_INFO>::uninit();
        // SAFETY: handle is live and info has the exact layout requested by FileIdInfo.
        let status = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                info.as_mut_ptr().cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if status == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful GetFileInformationByHandleEx initialized info.
        Ok(unsafe { info.assume_init() })
    }

    let left = identity(left)?;
    let right = identity(right)?;
    if left.VolumeSerialNumber != right.VolumeSerialNumber
        || left.FileId.Identifier != right.FileId.Identifier
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("retained {label} handle differs from its directory entry"),
        ));
    }
    Ok(())
}
