use super::*;

pub(crate) struct DirectoryHandle;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "retained artifact filesystem is unsupported",
    )
}

impl DirectoryHandle {
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Err(unsupported())
    }

    pub(crate) fn verify_same_directory(&self, _expected: &Self) -> io::Result<()> {
        Err(unsupported())
    }

    pub(crate) fn open_root(_path: &Path) -> io::Result<Self> {
        Err(unsupported())
    }

    pub(crate) fn open_directory(&self, _component: &str) -> io::Result<Self> {
        Err(unsupported())
    }

    pub(crate) fn open_or_create_directory(&self, _component: &str) -> io::Result<Self> {
        Err(unsupported())
    }

    pub(crate) fn create_directory(&self, _component: &str) -> io::Result<Self> {
        Err(unsupported())
    }

    pub(crate) fn create_new_file(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn open_and_lock_file(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn verify_path(&self, _path: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    pub(crate) fn exact_regular_file_names(&self) -> io::Result<BTreeSet<String>> {
        Err(unsupported())
    }

    pub(crate) fn open_existing_file(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn open_existing_deletable_file(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn open_existing_executable(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn open_existing_read_stable_file(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn open_existing_terminal_stage(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn create_new_terminal_stage(&self, _file_name: &str) -> io::Result<File> {
        Err(unsupported())
    }

    pub(crate) fn verify_file(&self, _file_name: &str, _file: &File) -> io::Result<()> {
        Err(unsupported())
    }

    pub(crate) fn install_file_no_replace_terminal(
        &self,
        _staged_file: &File,
        _staged_name: &str,
        _final_name: &str,
        _verify_before_commit: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        Err(unsupported())
    }

    pub(crate) fn publish_staged_file_no_replace(
        &self,
        _staged_file: &File,
        _staged_name: &str,
        _final_name: &str,
        _verify_before_staged_unlink: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        Err(unsupported())
    }

    pub(crate) fn discard_same_file(
        &self,
        _staged_file: &File,
        _staged_name: &str,
    ) -> io::Result<()> {
        Err(unsupported())
    }

    pub(crate) fn install_directory_no_replace_checked(
        &self,
        _staged_name: &str,
        _final_name: &str,
        _verify_after_commit: impl FnMut() -> io::Result<()>,
    ) -> Result<(), DirectoryInstallError> {
        Err(DirectoryInstallError::before_commit(unsupported()))
    }

    pub(crate) fn discard_empty_same_directory(
        &self,
        _component: &str,
        _expected: &Self,
    ) -> io::Result<()> {
        Err(unsupported())
    }
}
