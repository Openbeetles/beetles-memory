use super::*;
use std::ffi::{CStr, CString};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn clear_readdir_errno() {
    // SAFETY: the selected platform function returns this thread's live errno slot.
    unsafe { *errno_location() = 0 };
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn clear_readdir_errno() {}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn readdir_errno() -> libc::c_int {
    // SAFETY: the selected platform function returns this thread's live errno slot.
    unsafe { *errno_location() }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn readdir_errno() -> libc::c_int {
    0
}

#[cfg(target_os = "linux")]
unsafe fn errno_location() -> *mut libc::c_int {
    // SAFETY: caller treats the returned pointer as the current thread's errno slot.
    unsafe { libc::__errno_location() }
}

#[cfg(target_os = "macos")]
unsafe fn errno_location() -> *mut libc::c_int {
    // SAFETY: caller treats the returned pointer as the current thread's errno slot.
    unsafe { libc::__error() }
}

pub(crate) struct DirectoryHandle(OwnedFd);

impl DirectoryHandle {
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(self.0.try_clone()?))
    }

    pub(crate) fn verify_same_directory(&self, expected: &Self) -> io::Result<()> {
        require_same_node(
            self.0.as_raw_fd(),
            expected.0.as_raw_fd(),
            "retained directory",
        )
    }

    pub(crate) fn open_root(root: &Path) -> io::Result<Self> {
        validate_canonical_root(root)?;
        // Anchor traversal at the filesystem root, then retain-open every component without
        // following any intermediate symlink.
        let slash = CString::new("/").expect("static root path has no NUL");
        // SAFETY: slash is a live NUL-terminated string.
        let fd = unsafe {
            libc::open(
                slash.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        let mut current = owned_fd(fd)?;
        for component in root.components() {
            match component {
                Component::RootDir => {}
                Component::Normal(component) => {
                    let component = component.to_str().ok_or_else(|| {
                        invalid_input("retained artifact root component must be valid UTF-8")
                    })?;
                    current = open_directory_at(current.as_raw_fd(), component)?;
                }
                _ => {
                    return Err(invalid_input(
                        "retained artifact root must be an absolute normal path",
                    ));
                }
            }
        }
        require_directory_fd(current.as_raw_fd())?;
        Ok(Self(current))
    }

    pub(crate) fn from_file(file: File) -> io::Result<Self> {
        let fd = OwnedFd::from(file);
        require_directory_fd(fd.as_raw_fd())?;
        Ok(Self(fd))
    }

    pub(crate) fn try_clone_file(&self) -> io::Result<File> {
        Ok(File::from(self.0.try_clone()?))
    }

    pub(crate) fn raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    pub(crate) fn open_directory(&self, component: &str) -> io::Result<Self> {
        let fd = open_directory_at(self.0.as_raw_fd(), component)?;
        require_directory_fd(fd.as_raw_fd())?;
        let value = Self(fd);
        self.verify_directory(component, &value)?;
        Ok(value)
    }

    pub(crate) fn open_or_create_directory(&self, component: &str) -> io::Result<Self> {
        create_directory_at(self.0.as_raw_fd(), component, true).map(Self)
    }

    pub(crate) fn create_directory(&self, component: &str) -> io::Result<Self> {
        create_directory_at(self.0.as_raw_fd(), component, false).map(Self)
    }

    pub(crate) fn create_new_file(&self, file_name: &str) -> io::Result<File> {
        let file = self.create_new_terminal_stage(file_name)?;
        sync_fd(self.0.as_raw_fd())?;
        Ok(file)
    }

    pub(crate) fn open_and_lock_file(&self, file_name: &str) -> io::Result<File> {
        let file_name = c_component(file_name)?;
        // SAFETY: the retained directory and single component remain live for openat.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                file_name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        let fd = owned_fd(fd)?;
        require_regular_fd(fd.as_raw_fd())?;
        // SAFETY: flock applies to this retained lock descriptor and releases on close.
        if unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::WouldBlock {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, error));
            }
            return Err(error);
        }
        Ok(File::from(fd))
    }

    pub(crate) fn exact_regular_file_names(&self) -> io::Result<BTreeSet<String>> {
        let duplicate = self.0.try_clone()?.into_raw_fd();
        // SAFETY: duplicate is a new owned directory descriptor transferred to fdopendir.
        let directory = unsafe { libc::fdopendir(duplicate) };
        if directory.is_null() {
            // SAFETY: fdopendir failed and therefore did not consume duplicate.
            unsafe { libc::close(duplicate) };
            return Err(io::Error::last_os_error());
        }
        // SAFETY: directory is a live DIR pointer and rewinddir resets this enumeration pass.
        unsafe { libc::rewinddir(directory) };
        let result = (|| {
            let mut names = BTreeSet::new();
            loop {
                clear_readdir_errno();
                // SAFETY: directory remains live for the complete loop.
                let entry = unsafe { libc::readdir(directory) };
                if entry.is_null() {
                    let errno = readdir_errno();
                    if errno != 0 {
                        return Err(io::Error::from_raw_os_error(errno));
                    }
                    break;
                }
                // SAFETY: d_name is NUL-terminated storage owned by the live DIR entry.
                let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }
                    .to_str()
                    .map_err(|_| invalid_input("retained artifact name must be valid UTF-8"))?;
                if matches!(name, "." | "..") {
                    continue;
                }
                validate_component(name)?;
                let file = self.open_existing_read_stable_file(name)?;
                self.verify_file(name, &file)?;
                if !names.insert(name.to_string()) {
                    return Err(invalid_input("duplicate retained artifact name"));
                }
            }
            Ok(names)
        })();
        // SAFETY: fdopendir consumed duplicate; closedir closes that descriptor exactly once.
        if unsafe { libc::closedir(directory) } != 0 {
            return Err(io::Error::last_os_error());
        }
        result
    }

    pub(crate) fn verify_path(&self, path: &Path) -> io::Result<()> {
        let current = Self::open_root(path)?;
        require_same_node(self.0.as_raw_fd(), current.0.as_raw_fd(), "directory")
    }

    pub(crate) fn open_existing_file(&self, file_name: &str) -> io::Result<File> {
        self.open_file(file_name, libc::O_RDONLY)
    }

    pub(crate) fn open_existing_deletable_file(&self, file_name: &str) -> io::Result<File> {
        self.open_existing_file(file_name)
    }

    pub(crate) fn open_existing_executable(&self, file_name: &str) -> io::Result<File> {
        self.open_existing_file(file_name)
    }

    pub(crate) fn open_existing_read_stable_file(&self, file_name: &str) -> io::Result<File> {
        self.open_existing_file(file_name)
    }

    pub(crate) fn open_existing_terminal_stage(&self, file_name: &str) -> io::Result<File> {
        self.open_file(file_name, libc::O_RDWR)
    }

    pub(crate) fn create_new_terminal_stage(&self, file_name: &str) -> io::Result<File> {
        let name = c_component(file_name)?;
        // SAFETY: retained directory descriptor and component remain live.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        let fd = owned_fd(fd)?;
        require_regular_fd(fd.as_raw_fd())?;
        Ok(File::from(fd))
    }

    fn open_file(&self, file_name: &str, access: libc::c_int) -> io::Result<File> {
        let name = c_component(file_name)?;
        // SAFETY: the retained directory descriptor and component remain live.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                access | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        let fd = owned_fd(fd)?;
        require_regular_fd(fd.as_raw_fd())?;
        Ok(File::from(fd))
    }

    pub(crate) fn verify_file(&self, file_name: &str, file: &File) -> io::Result<()> {
        let current = self.open_existing_read_stable_file(file_name)?;
        require_same_node(file.as_raw_fd(), current.as_raw_fd(), "artifact")
    }

    pub(crate) fn verify_directory(&self, component: &str, directory: &Self) -> io::Result<()> {
        let current = Self(open_directory_at(self.0.as_raw_fd(), component)?);
        require_directory_fd(current.0.as_raw_fd())?;
        require_same_node(directory.0.as_raw_fd(), current.0.as_raw_fd(), "directory")
    }

    pub(crate) fn install_directory_no_replace(
        &self,
        staged_name: &str,
        final_name: &str,
    ) -> io::Result<()> {
        let staged_name = c_component(staged_name)?;
        let final_name = c_component(final_name)?;
        rename_no_replace(self.0.as_raw_fd(), &staged_name, &final_name)
    }

    pub(crate) fn install_directory_no_replace_checked(
        &self,
        staged_name: &str,
        final_name: &str,
        mut verify_after_commit: impl FnMut() -> io::Result<()>,
    ) -> Result<(), DirectoryInstallError> {
        let staged_c = c_component(staged_name).map_err(DirectoryInstallError::before_commit)?;
        let final_c = c_component(final_name).map_err(DirectoryInstallError::before_commit)?;
        let staged = open_directory_at(self.0.as_raw_fd(), staged_name)
            .map_err(DirectoryInstallError::before_commit)?;
        sync_fd(staged.as_raw_fd()).map_err(DirectoryInstallError::before_commit)?;
        rename_no_replace(self.0.as_raw_fd(), &staged_c, &final_c)
            .map_err(DirectoryInstallError::before_commit)?;
        verify_after_commit().map_err(DirectoryInstallError::after_commit)?;
        let installed = open_directory_at(self.0.as_raw_fd(), final_name)
            .map_err(DirectoryInstallError::after_commit)?;
        require_same_node(
            staged.as_raw_fd(),
            installed.as_raw_fd(),
            "published directory",
        )
        .map_err(DirectoryInstallError::after_commit)?;
        sync_fd(installed.as_raw_fd()).map_err(DirectoryInstallError::after_commit)?;
        sync_fd(self.0.as_raw_fd()).map_err(DirectoryInstallError::after_commit)
    }

    pub(crate) fn discard_empty_same_directory(
        &self,
        component: &str,
        directory: &Self,
    ) -> io::Result<()> {
        self.verify_directory(component, directory)?;
        let component = c_component(component)?;
        // SAFETY: unlinkat is constrained to the retained parent and exact verified child.
        if unsafe { libc::unlinkat(self.0.as_raw_fd(), component.as_ptr(), libc::AT_REMOVEDIR) }
            != 0
        {
            return Err(io::Error::last_os_error());
        }
        sync_fd(self.0.as_raw_fd())
    }

    pub(crate) fn sync_all(&self) -> io::Result<()> {
        sync_fd(self.0.as_raw_fd())
    }

    pub(crate) fn physical_identity(&self) -> io::Result<(u64, u64)> {
        let stat = file_stat(self.0.as_raw_fd())?;
        #[cfg(target_os = "linux")]
        let device = stat.st_dev;
        #[cfg(not(target_os = "linux"))]
        let device = u64::try_from(stat.st_dev)
            .map_err(|_| invalid_input("retained directory device is invalid"))?;
        Ok((device, stat.st_ino))
    }

    pub(crate) fn install_file_no_replace_terminal(
        &self,
        staged_file: &File,
        staged_name: &str,
        final_name: &str,
        mut verify_before_commit: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let staged_c = c_component(staged_name)?;
        let final_c = c_component(final_name)?;
        let current = self.open_existing_read_stable_file(staged_name)?;
        require_same_node(
            staged_file.as_raw_fd(),
            current.as_raw_fd(),
            "staged artifact",
        )?;
        verify_before_commit()?;
        let rebound = self.open_existing_read_stable_file(staged_name)?;
        require_same_node(
            staged_file.as_raw_fd(),
            rebound.as_raw_fd(),
            "staged artifact",
        )?;
        verify_before_commit()?;
        rename_no_replace(self.0.as_raw_fd(), &staged_c, &final_c)
    }

    pub(crate) fn publish_staged_file_no_replace(
        &self,
        staged_file: &File,
        staged_name: &str,
        final_name: &str,
        mut verify_before_staged_unlink: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let staged_c = c_component(staged_name)?;
        let final_c = c_component(final_name)?;
        let named_staged = open_regular_at(self.0.as_raw_fd(), &staged_c)?;
        require_same_node(
            staged_file.as_raw_fd(),
            named_staged.as_raw_fd(),
            "staged artifact",
        )?;
        // SAFETY: both names are single components owned by the retained directory handle.
        if unsafe {
            libc::linkat(
                self.0.as_raw_fd(),
                staged_c.as_ptr(),
                self.0.as_raw_fd(),
                final_c.as_ptr(),
                0,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let named_final = open_regular_at(self.0.as_raw_fd(), &final_c)?;
        require_same_node(
            staged_file.as_raw_fd(),
            named_final.as_raw_fd(),
            "published artifact",
        )?;
        verify_before_staged_unlink()?;
        unlink_same_file(self.0.as_raw_fd(), &staged_c, staged_file.as_raw_fd())?;
        sync_fd(self.0.as_raw_fd())
    }

    pub(crate) fn discard_same_file(
        &self,
        staged_file: &File,
        staged_name: &str,
    ) -> io::Result<()> {
        let staged_c = c_component(staged_name)?;
        unlink_same_file(self.0.as_raw_fd(), &staged_c, staged_file.as_raw_fd())?;
        sync_fd(self.0.as_raw_fd())
    }
}

fn c_component(component: &str) -> io::Result<CString> {
    validate_component(component)?;
    CString::new(component).map_err(|_| invalid_input("artifact name contains NUL"))
}

fn owned_fd(fd: RawFd) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a non-negative descriptor returned by open/openat is newly owned.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn open_directory_at(parent: RawFd, component: &str) -> io::Result<OwnedFd> {
    let component = c_component(component)?;
    // SAFETY: parent is live and component is one valid C path component.
    let fd = unsafe {
        libc::openat(
            parent,
            component.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    owned_fd(fd)
}

fn open_regular_at(parent: RawFd, component: &CString) -> io::Result<OwnedFd> {
    // SAFETY: parent is live and component is one valid C path component.
    let fd = unsafe {
        libc::openat(
            parent,
            component.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    let fd = owned_fd(fd)?;
    require_regular_fd(fd.as_raw_fd())?;
    Ok(fd)
}

fn unlink_same_file(parent: RawFd, component: &CString, expected: RawFd) -> io::Result<()> {
    let named = open_regular_at(parent, component)?;
    require_same_node(expected, named.as_raw_fd(), "staged artifact")?;
    // SAFETY: identity was checked through the retained parent immediately before unlinkat.
    if unsafe { libc::unlinkat(parent, component.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn create_directory_at(
    parent: RawFd,
    component: &str,
    allow_existing: bool,
) -> io::Result<OwnedFd> {
    let component_c = c_component(component)?;
    // SAFETY: parent is live and component is one valid C path component.
    let status = unsafe { libc::mkdirat(parent, component_c.as_ptr(), 0o700) };
    let created = status == 0;
    if !created {
        let error = io::Error::last_os_error();
        if !(allow_existing && error.kind() == io::ErrorKind::AlreadyExists) {
            return Err(error);
        }
    }
    let result = (|| {
        let directory = open_directory_at(parent, component)?;
        require_directory_fd(directory.as_raw_fd())?;
        if created {
            sync_fd(directory.as_raw_fd())?;
            sync_fd(parent)?;
        }
        Ok(directory)
    })();
    if created && result.is_err() {
        // SAFETY: remove only the exact component just created under the retained parent.
        unsafe {
            libc::unlinkat(parent, component_c.as_ptr(), libc::AT_REMOVEDIR);
        }
    }
    result
}

fn rename_no_replace(parent: RawFd, staged_name: &CString, final_name: &CString) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            parent,
            staged_name.as_ptr(),
            parent,
            final_name.as_ptr(),
            libc::RENAME_NOREPLACE,
        ) as libc::c_int
    };
    #[cfg(target_os = "macos")]
    let status = unsafe {
        libc::renameatx_np(
            parent,
            staged_name.as_ptr(),
            parent,
            final_name.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let status = {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "atomic no-replace rename is unsupported on this Unix platform",
        ));
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn sync_fd(fd: RawFd) -> io::Result<()> {
    // SAFETY: fd remains live for the duration of fsync.
    if unsafe { libc::fsync(fd) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn require_regular_fd(fd: RawFd) -> io::Result<()> {
    let stat = file_stat(fd)?;
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err(invalid_input("retained artifact must be a regular file"));
    }
    Ok(())
}

fn require_directory_fd(fd: RawFd) -> io::Result<()> {
    let stat = file_stat(fd)?;
    if stat.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(invalid_input("retained artifact root must be a directory"));
    }
    Ok(())
}

fn file_stat(fd: RawFd) -> io::Result<libc::stat> {
    // SAFETY: fstat initializes the supplied stat buffer.
    let mut stat = unsafe { std::mem::zeroed::<libc::stat>() };
    // SAFETY: fd is live and stat points to writable storage.
    if unsafe { libc::fstat(fd, &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stat)
}

fn require_same_node(left: RawFd, right: RawFd, label: &str) -> io::Result<()> {
    let left = file_stat(left)?;
    let right = file_stat(right)?;
    if left.st_dev != right.st_dev || left.st_ino != right.st_ino {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("retained {label} handle differs from its directory entry"),
        ));
    }
    Ok(())
}
