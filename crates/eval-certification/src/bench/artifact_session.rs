use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7RegularFileFreshness {
    pub(super) len: u64,
    pub(super) modified: Option<SystemTime>,
    #[cfg(unix)]
    pub(super) device: u64,
    #[cfg(unix)]
    pub(super) inode: u64,
    #[cfg(unix)]
    pub(super) mode: u32,
    #[cfg(unix)]
    pub(super) modified_seconds: i64,
    #[cfg(unix)]
    pub(super) modified_nanoseconds: i64,
    #[cfg(unix)]
    pub(super) changed_seconds: i64,
    #[cfg(unix)]
    pub(super) changed_nanoseconds: i64,
}

impl P7RegularFileFreshness {
    pub(super) fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            mode: metadata.mode(),
            #[cfg(unix)]
            modified_seconds: metadata.mtime(),
            #[cfg(unix)]
            modified_nanoseconds: metadata.mtime_nsec(),
            #[cfg(unix)]
            changed_seconds: metadata.ctime(),
            #[cfg(unix)]
            changed_nanoseconds: metadata.ctime_nsec(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum P7PlatformFileIdentity {
    #[cfg(unix)]
    Unix { device: u64, inode: u64 },
    #[cfg(windows)]
    Windows {
        volume_serial_number: u64,
        file_id: [u8; 16],
    },
}

#[cfg(unix)]
pub(super) fn p7_platform_file_identity(file: &File) -> Result<P7PlatformFileIdentity> {
    let metadata = file.metadata().map_err(|source| Error::Io {
        source,
        stage: "p7_provenance_stat_file_identity",
    })?;
    Ok(P7PlatformFileIdentity::Unix {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(windows)]
pub(super) fn p7_platform_file_identity(file: &File) -> Result<P7PlatformFileIdentity> {
    use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };

    let mut info = MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: file owns a live handle and info has the exact layout requested by FileIdInfo.
    let status = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if status == 0 {
        return Err(Error::Io {
            source: std::io::Error::last_os_error(),
            stage: "p7_provenance_read_file_identity",
        });
    }
    // SAFETY: a successful GetFileInformationByHandleEx initialized info.
    let info = unsafe { info.assume_init() };
    Ok(P7PlatformFileIdentity::Windows {
        volume_serial_number: info.VolumeSerialNumber,
        file_id: info.FileId.Identifier,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7OpenedArtifact {
    pub(super) path: PathBuf,
    pub(super) file_name: String,
    pub(super) canonical_path: PathBuf,
    pub(super) freshness: P7RegularFileFreshness,
    pub(super) identity: P7PlatformFileIdentity,
    pub(super) sha256: String,
}

impl P7OpenedArtifact {
    #[cfg(test)]
    pub(super) fn capture(
        path: &Path,
        canonical_parent: &Path,
        canonical_root: &Path,
    ) -> Result<Self> {
        let mut session = P7ArtifactReadSession::default();
        let (_, _, _) = session.read_with(
            path,
            canonical_parent,
            canonical_root,
            None,
            P7ArtifactReadKind::Control,
            |reader, _| {
                std::io::copy(reader, &mut std::io::sink()).map_err(|source| Error::Io {
                    source,
                    stage: "p7_capture_snapshot",
                })?;
                Ok(())
            },
        )?;
        session.verify_retained()?;
        Ok(session.retained.remove(0).artifact)
    }

    pub(super) fn open(path: &Path, owner: &P7RetainedDirectoryOwner) -> Result<(Self, File)> {
        if path.parent() != Some(owner.path()) {
            return Err(p7_provenance_error(
                "P7 streamed artifact escaped its canonical owner directory",
            ));
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| p7_provenance_error("P7 artifact name is not valid UTF-8"))?
            .to_string();
        owner.verify_unchanged().map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_verify_owner_before_open",
        })?;
        let file = owner
            .open_existing_file(&file_name)
            .map_err(|source| Error::Io {
                source,
                stage: "p7_provenance_openat_streamed_artifact",
            })?;
        Self::from_open_file(path, owner, file)
    }

    pub(super) fn from_open_file(
        path: &Path,
        owner: &P7RetainedDirectoryOwner,
        file: File,
    ) -> Result<(Self, File)> {
        if path.parent() != Some(owner.path()) {
            return Err(p7_provenance_error(
                "P7 streamed artifact escaped its retained owner directory",
            ));
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| p7_provenance_error("P7 artifact name is not valid UTF-8"))?
            .to_string();
        let handle_metadata = file.metadata().map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_stat_open_streamed_artifact",
        })?;
        let freshness = P7RegularFileFreshness::from_metadata(&handle_metadata);
        let identity = p7_platform_file_identity(&file)?;
        owner
            .verify_file_identity(&file_name, &file)
            .map_err(|source| Error::Io {
                source,
                stage: "p7_provenance_verify_openat_artifact_identity",
            })?;
        Ok((
            Self {
                path: path.to_path_buf(),
                file_name,
                canonical_path: path.to_path_buf(),
                freshness,
                identity,
                sha256: String::new(),
            },
            file,
        ))
    }

    pub(super) fn verify_retained_handle_unchanged(
        &self,
        file: &File,
        owner: &P7RetainedDirectoryOwner,
    ) -> Result<()> {
        owner.verify_unchanged().map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_verify_retained_owner",
        })?;
        owner
            .verify_file_identity(&self.file_name, file)
            .map_err(|source| Error::Io {
                source,
                stage: "p7_provenance_verify_retained_artifact_entry",
            })?;
        let handle_changed = file
            .metadata()
            .map(|metadata| P7RegularFileFreshness::from_metadata(&metadata) != self.freshness)
            .unwrap_or(true);
        let identity_changed = p7_platform_file_identity(file)
            .map(|identity| identity != self.identity)
            .unwrap_or(true);
        if handle_changed || identity_changed || owner.path().join(&self.file_name) != self.path {
            return Err(p7_provenance_error(
                "P7 evidence artifact identity or freshness changed during verification",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn verify_unchanged(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| p7_provenance_error("P7 snapshot artifact has no owner"))?;
        let owner = P7RetainedDirectoryOwner::open_root(parent).map_err(|source| Error::Io {
            source,
            stage: "p7_snapshot_open_owner",
        })?;
        let file = owner
            .open_existing_file(&self.file_name)
            .map_err(|source| Error::Io {
                source,
                stage: "p7_snapshot_open_artifact",
            })?;
        self.verify_retained_handle_unchanged(&file, &owner)
    }
}

#[cfg(test)]
pub(super) type P7RegularArtifactSnapshot = P7OpenedArtifact;

pub(super) trait P7ArtifactAdmissionIdentity {
    fn canonical_path(&self) -> &Path;
    fn physical_identity(&self) -> Option<&P7PlatformFileIdentity>;
}

impl P7ArtifactAdmissionIdentity for P7OpenedArtifact {
    fn canonical_path(&self) -> &Path {
        &self.canonical_path
    }

    fn physical_identity(&self) -> Option<&P7PlatformFileIdentity> {
        Some(&self.identity)
    }
}

impl P7ArtifactAdmissionIdentity for Path {
    fn canonical_path(&self) -> &Path {
        self
    }

    fn physical_identity(&self) -> Option<&P7PlatformFileIdentity> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum P7ArtifactReadKind {
    Control,
    Dataset,
    Detail,
    Operator,
    Release,
    Summary,
}

#[derive(Default)]
pub(super) struct P7ArtifactReadLedger {
    pub(super) canonical_paths: BTreeSet<PathBuf>,
    pub(super) physical_identities: BTreeSet<P7PlatformFileIdentity>,
    pub(super) admitted_artifact_bytes: u64,
    pub(super) artifact_bytes_read: u64,
    pub(super) detail_artifact_bytes_read: u64,
    pub(super) admitted_detail_bytes: u64,
    pub(super) full_read_pass_count: u64,
    pub(super) duplicate_artifact_count: u64,
}

impl P7ArtifactReadLedger {
    pub(super) fn admit<T: P7ArtifactAdmissionIdentity + ?Sized>(
        &mut self,
        artifact: &T,
        byte_len: u64,
        kind: P7ArtifactReadKind,
    ) -> Result<()> {
        let duplicate_path = self.canonical_paths.contains(artifact.canonical_path());
        let duplicate_identity = artifact
            .physical_identity()
            .is_some_and(|identity| self.physical_identities.contains(identity));
        if duplicate_path || duplicate_identity {
            self.duplicate_artifact_count = self
                .duplicate_artifact_count
                .checked_add(1)
                .ok_or_else(|| p7_provenance_error("P7 duplicate artifact count overflow"))?;
            return Err(p7_provenance_error(
                "P7 verifier attempted a duplicate path or physical artifact read",
            ));
        }
        self.canonical_paths
            .insert(artifact.canonical_path().to_path_buf());
        if let Some(identity) = artifact.physical_identity() {
            self.physical_identities.insert(identity.clone());
        }
        if kind == P7ArtifactReadKind::Detail && byte_len > P7_MAX_DETAIL_ARTIFACT_BYTES {
            return Err(p7_provenance_error(
                "P7 detail artifact exceeds its individual metadata admission",
            ));
        }
        let admitted_detail_bytes = if kind == P7ArtifactReadKind::Detail {
            self.admitted_detail_bytes
                .checked_add(byte_len)
                .ok_or_else(|| p7_provenance_error("P7 all-detail admission overflow"))?
        } else {
            self.admitted_detail_bytes
        };
        if admitted_detail_bytes > P7_MAX_ALL_DETAIL_ARTIFACT_BYTES {
            return Err(p7_provenance_error(
                "P7 detail artifacts exceed the all-detail metadata admission",
            ));
        }
        let admitted_artifact_bytes = self
            .admitted_artifact_bytes
            .checked_add(byte_len)
            .ok_or_else(|| p7_provenance_error("P7 global artifact admission overflow"))?;
        if admitted_artifact_bytes > P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES {
            return Err(p7_provenance_error(
                "P7 artifacts exceed the global metadata admission",
            ));
        }
        self.admitted_detail_bytes = admitted_detail_bytes;
        self.admitted_artifact_bytes = admitted_artifact_bytes;
        Ok(())
    }

    pub(super) fn complete(
        &mut self,
        admitted_len: u64,
        bytes_read: u64,
        kind: P7ArtifactReadKind,
    ) -> Result<()> {
        if bytes_read != admitted_len {
            return Err(p7_provenance_error(
                "P7 artifact byte length changed during its full read pass",
            ));
        }
        self.full_read_pass_count = self
            .full_read_pass_count
            .checked_add(1)
            .ok_or_else(|| p7_provenance_error("P7 full read pass count overflow"))?;
        self.artifact_bytes_read = self
            .artifact_bytes_read
            .checked_add(bytes_read)
            .ok_or_else(|| p7_provenance_error("P7 artifact bytes-read overflow"))?;
        if kind == P7ArtifactReadKind::Detail {
            self.detail_artifact_bytes_read = self
                .detail_artifact_bytes_read
                .checked_add(bytes_read)
                .ok_or_else(|| p7_provenance_error("P7 detail bytes-read overflow"))?;
        }
        Ok(())
    }

    pub(super) fn performance(&self, elapsed: Duration) -> P7VerifierPerformanceReport {
        P7VerifierPerformanceReport {
            schema_version: P7_VERIFIER_PERFORMANCE_SCHEMA_VERSION.to_string(),
            elapsed_millis: elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
            max_elapsed_millis: P7_VERIFIER_MAX_WALL_TIME.as_millis() as u64,
            unique_artifact_count: self.canonical_paths.len() as u64,
            full_read_pass_count: self.full_read_pass_count,
            admitted_artifact_bytes: self.admitted_artifact_bytes,
            artifact_bytes_read: self.artifact_bytes_read,
            detail_artifact_bytes_read: self.detail_artifact_bytes_read,
            duplicate_artifact_count: self.duplicate_artifact_count,
            max_artifact_bytes_read: P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES,
            passed: elapsed <= P7_VERIFIER_MAX_WALL_TIME
                && self.admitted_artifact_bytes <= P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES
                && self.artifact_bytes_read <= P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES
                && self.canonical_paths.len() as u64 == self.full_read_pass_count
                && self.duplicate_artifact_count == 0,
        }
    }
}

pub(super) struct P7RetainedArtifact {
    pub(super) artifact: P7OpenedArtifact,
    pub(super) file: File,
    pub(super) owner: Rc<P7RetainedDirectoryOwner>,
}

impl P7RetainedArtifact {
    pub(super) fn verify_unchanged(&self) -> Result<()> {
        self.artifact
            .verify_retained_handle_unchanged(&self.file, self.owner.as_ref())
    }
}

#[derive(Default)]
pub(super) struct P7ArtifactReadSession {
    pub(super) ledger: P7ArtifactReadLedger,
    pub(super) retained: Vec<P7RetainedArtifact>,
    pub(super) owners: BTreeMap<PathBuf, Rc<P7RetainedDirectoryOwner>>,
}

impl P7ArtifactReadSession {
    pub(super) fn owner_for(
        &mut self,
        canonical_parent: &Path,
        canonical_root: &Path,
    ) -> Result<Rc<P7RetainedDirectoryOwner>> {
        if !canonical_parent.starts_with(canonical_root) {
            return Err(p7_provenance_error(
                "P7 artifact owner escaped the canonical benchmark root",
            ));
        }
        if let Some(owner) = self.owners.get(canonical_parent) {
            owner.verify_unchanged().map_err(|source| Error::Io {
                source,
                stage: "p7_provenance_verify_cached_owner",
            })?;
            return Ok(Rc::clone(owner));
        }

        let mut current_path = canonical_root.to_path_buf();
        let mut current = if let Some(owner) = self.owners.get(canonical_root) {
            Rc::clone(owner)
        } else {
            let owner = Rc::new(P7RetainedDirectoryOwner::open_root(canonical_root).map_err(
                |source| Error::Io {
                    source,
                    stage: "p7_provenance_open_retained_root",
                },
            )?);
            self.owners
                .insert(canonical_root.to_path_buf(), Rc::clone(&owner));
            owner
        };

        let relative = canonical_parent.strip_prefix(canonical_root).map_err(|_| {
            p7_provenance_error("P7 artifact owner is outside the canonical benchmark root")
        })?;
        for component in relative.components() {
            let Component::Normal(component) = component else {
                return Err(p7_provenance_error(
                    "P7 artifact owner contains a non-normal path component",
                ));
            };
            let component = component.to_str().ok_or_else(|| {
                p7_provenance_error("P7 artifact owner component is not valid UTF-8")
            })?;
            current_path.push(component);
            current = if let Some(owner) = self.owners.get(&current_path) {
                Rc::clone(owner)
            } else {
                let owner =
                    Rc::new(
                        current
                            .open_directory(component)
                            .map_err(|source| Error::Io {
                                source,
                                stage: "p7_provenance_openat_retained_directory",
                            })?,
                    );
                self.owners.insert(current_path.clone(), Rc::clone(&owner));
                owner
            };
        }
        current.verify_unchanged().map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_verify_retained_owner",
        })?;
        Ok(current)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn read_with<T>(
        &mut self,
        path: &Path,
        canonical_parent: &Path,
        canonical_root: &Path,
        expected_sha256: Option<&str>,
        kind: P7ArtifactReadKind,
        consume: impl FnOnce(&mut dyn Read, u64) -> Result<T>,
    ) -> Result<(T, String, u64)> {
        let owner = self.owner_for(canonical_parent, canonical_root)?;
        let (artifact, file) = P7OpenedArtifact::open(path, owner.as_ref())?;
        self.consume_opened(artifact, file, owner, expected_sha256, kind, consume)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_read_with<T>(
        &mut self,
        path: &Path,
        canonical_parent: &Path,
        canonical_root: &Path,
        expected_sha256: Option<&str>,
        kind: P7ArtifactReadKind,
        consume: impl FnOnce(&mut dyn Read, u64) -> Result<T>,
    ) -> Result<Option<(T, String, u64)>> {
        let owner = self.owner_for(canonical_parent, canonical_root)?;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| p7_provenance_error("P7 artifact name is not valid UTF-8"))?;
        let Some(file) = owner
            .try_open_existing_file(file_name)
            .map_err(|source| Error::Io {
                source,
                stage: "p7_provenance_try_openat_streamed_artifact",
            })?
        else {
            return Ok(None);
        };
        let (artifact, file) = P7OpenedArtifact::from_open_file(path, owner.as_ref(), file)?;
        self.consume_opened(artifact, file, owner, expected_sha256, kind, consume)
            .map(Some)
    }

    pub(super) fn consume_opened<T>(
        &mut self,
        mut artifact: P7OpenedArtifact,
        mut file: File,
        owner: Rc<P7RetainedDirectoryOwner>,
        expected_sha256: Option<&str>,
        kind: P7ArtifactReadKind,
        consume: impl FnOnce(&mut dyn Read, u64) -> Result<T>,
    ) -> Result<(T, String, u64)> {
        if expected_sha256.is_some_and(|digest| !is_sha256(digest)) {
            return Err(p7_provenance_error(
                "P7 streamed artifact expected digest is invalid",
            ));
        }
        if self.retained.len() >= P7_MAX_RETAINED_ARTIFACT_HANDLES {
            return Err(p7_provenance_error(
                "P7 read session exceeded its retained handle limit",
            ));
        }
        let admitted_len = artifact.freshness.len;
        self.ledger.admit(&artifact, admitted_len, kind)?;
        let read_limit = admitted_len
            .checked_add(1)
            .ok_or_else(|| p7_provenance_error("P7 artifact read limit overflow"))?;
        let mut limited = (&mut file).take(read_limit);
        let mut reader = HashingReader::new(&mut limited);
        let material = consume(&mut reader, admitted_len)?;
        std::io::copy(&mut reader, &mut std::io::sink()).map_err(|source| Error::Io {
            source,
            stage: "p7_stream_artifact_growth_probe",
        })?;
        let digest = reader.finish();
        let (actual_sha256, bytes_read) = (digest.sha256, digest.byte_len);
        if bytes_read > admitted_len {
            return Err(p7_provenance_error(
                "P7 artifact grew beyond its admitted length during verification",
            ));
        }
        self.ledger.complete(admitted_len, bytes_read, kind)?;
        if expected_sha256.is_some_and(|expected| expected != actual_sha256) {
            return Err(p7_provenance_error("P7 artifact digest mismatch"));
        }
        artifact.sha256 = actual_sha256.clone();
        artifact.verify_retained_handle_unchanged(&file, owner.as_ref())?;
        self.retained.push(P7RetainedArtifact {
            artifact,
            file,
            owner,
        });
        Ok((material, actual_sha256, bytes_read))
    }

    pub(super) fn read_json<T: DeserializeOwned>(
        &mut self,
        path: &Path,
        canonical_parent: &Path,
        canonical_root: &Path,
        expected_sha256: Option<&str>,
        kind: P7ArtifactReadKind,
        parse_stage: &'static str,
    ) -> Result<(T, String)> {
        let (parsed, digest, _) = self.read_with(
            path,
            canonical_parent,
            canonical_root,
            expected_sha256,
            kind,
            |reader, admitted_len| {
                if admitted_len > P7_MAX_CONTROL_JSON_BYTES {
                    return Err(p7_provenance_error(
                        "P7 JSON artifact exceeds its bounded parse limit",
                    ));
                }
                serde_json::from_reader(reader).map_err(|source| Error::Other {
                    source: Box::new(source),
                    stage: parse_stage,
                })
            },
        )?;
        Ok((parsed, digest))
    }

    pub(super) fn try_read_json<T: DeserializeOwned>(
        &mut self,
        path: &Path,
        canonical_parent: &Path,
        canonical_root: &Path,
        expected_sha256: Option<&str>,
        kind: P7ArtifactReadKind,
        parse_stage: &'static str,
    ) -> Result<Option<(T, String)>> {
        self.try_read_with(
            path,
            canonical_parent,
            canonical_root,
            expected_sha256,
            kind,
            |reader, admitted_len| {
                if admitted_len > P7_MAX_CONTROL_JSON_BYTES {
                    return Err(p7_provenance_error(
                        "P7 JSON artifact exceeds its bounded parse limit",
                    ));
                }
                serde_json::from_reader(reader).map_err(|source| Error::Other {
                    source: Box::new(source),
                    stage: parse_stage,
                })
            },
        )
        .map(|material| material.map(|(parsed, digest, _)| (parsed, digest)))
    }

    pub(super) fn read_raw(
        &mut self,
        path: &Path,
        canonical_parent: &Path,
        canonical_root: &Path,
        expected_sha256: Option<&str>,
        kind: P7ArtifactReadKind,
    ) -> Result<(String, u64)> {
        let (_, digest, bytes_read) = self.read_with(
            path,
            canonical_parent,
            canonical_root,
            expected_sha256,
            kind,
            |reader, _| {
                std::io::copy(reader, &mut std::io::sink()).map_err(|source| Error::Io {
                    source,
                    stage: "p7_stream_raw_artifact",
                })?;
                Ok(())
            },
        )?;
        Ok((digest, bytes_read))
    }

    pub(super) fn verify_retained(&self) -> Result<()> {
        for owner in self.owners.values() {
            owner.verify_unchanged().map_err(|source| Error::Io {
                source,
                stage: "p7_provenance_verify_retained_directory_set",
            })?;
        }
        for artifact in &self.retained {
            artifact.verify_unchanged()?;
        }
        Ok(())
    }

    pub(super) fn performance(&self, elapsed: Duration) -> P7VerifierPerformanceReport {
        self.ledger.performance(elapsed)
    }

    pub(super) fn lifecycle_receipt(&self, lifecycle: &str) -> P7ArtifactLifecycleReceipt {
        P7ArtifactLifecycleReceipt {
            schema_version: P7_ARTIFACT_LIFECYCLE_RECEIPT_SCHEMA_VERSION.to_string(),
            lifecycle: lifecycle.to_string(),
            unique_artifact_count: self.ledger.canonical_paths.len() as u64,
            full_read_pass_count: self.ledger.full_read_pass_count,
            admitted_artifact_bytes: self.ledger.admitted_artifact_bytes,
            artifact_bytes_read: self.ledger.artifact_bytes_read,
            detail_artifact_bytes_read: self.ledger.detail_artifact_bytes_read,
            duplicate_artifact_count: self.ledger.duplicate_artifact_count,
            max_artifact_bytes_read: P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES,
            passed: self.ledger.admitted_artifact_bytes <= P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES
                && self.ledger.artifact_bytes_read <= P7_VERIFIER_MAX_GLOBAL_ARTIFACT_BYTES
                && self.ledger.canonical_paths.len() as u64 == self.ledger.full_read_pass_count
                && self.ledger.duplicate_artifact_count == 0,
        }
    }
}
