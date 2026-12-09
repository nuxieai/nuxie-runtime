//! A bounded, owned file lease for decoders that require seekable files.
//! SDK content-addressed caches remain the normal external-source owner. This
//! helper covers embedded stream bytes without retaining a borrowed buffer or
//! repeatedly extracting the clip for each decoded frame.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

pub struct EmbeddedFile {
    path: PathBuf,
}
impl EmbeddedFile {
    /// `directory` must be an existing app-owned private cache directory.
    /// Keep the lease alive until all players using its path have closed.
    /// Files use exclusive creation and owner-only permissions on Unix hosts.
    pub fn materialize(directory: &Path, bytes: &[u8], max_bytes: usize) -> io::Result<Self> {
        if bytes.is_empty() || bytes.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "embedded video exceeds source budget or is empty",
            ));
        }
        for _ in 0..64 {
            let id = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
            let path = directory.join(format!("nux-video-{}-{id}.mp4", std::process::id()));
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = match options.open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            };
            let lease = Self { path };
            if let Err(error) = file.write_all(bytes) {
                drop(file);
                drop(lease);
                return Err(error);
            }
            // Close before handing the source to the decoder. On an error the
            // lease drops and removes only the file created by this call.
            drop(file);
            return Ok(lease);
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "embedded video cache filename collision limit",
        ))
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}
impl Drop for EmbeddedFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    target_os = "visionos",
    test
))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefreshError {
    InvalidSource,
    MaterializationFailed,
}

#[cfg(any(
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    target_os = "visionos",
    test
))]
fn same_bytes(a: &std::sync::Arc<[u8]>, b: &std::sync::Arc<[u8]>) -> bool {
    std::sync::Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref()
}

/// Validated, atomically committed media source for file-backed platform
/// adapters (`AppleScenePlayer` and `AndroidScenePlayer`).
#[cfg(any(
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    target_os = "visionos",
    test
))]
pub(crate) enum CommittedFileSource {
    /// Embedded bytes materialized by this adapter into an owned file lease.
    MaterializedEmbedded {
        path: String,
        bytes: std::sync::Arc<[u8]>,
        _lease: EmbeddedFile,
    },
    /// Host-provided path or URL opened while the asset carried embedded bytes.
    HostProvidedWithEmbedded {
        path: String,
        bytes: std::sync::Arc<[u8]>,
        source_key: String,
        host_resolved: bool,
    },
    /// External URL or local file path (no embedded bytes on the committed asset).
    External {
        path: String,
        source_key: String,
        host_resolved: bool,
    },
}

#[cfg(any(
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    target_os = "visionos",
    test
))]
impl CommittedFileSource {
    pub(crate) fn from_embedded(
        bytes: std::sync::Arc<[u8]>,
        lease: EmbeddedFile,
    ) -> Result<Self, RefreshError> {
        let path = lease
            .path()
            .to_str()
            .ok_or(RefreshError::InvalidSource)?
            .to_owned();
        Ok(Self::MaterializedEmbedded {
            path,
            bytes,
            _lease: lease,
        })
    }

    pub(crate) fn from_external(
        path: String,
        asset: Option<crate::scene::VideoAssetSource>,
    ) -> Self {
        match asset {
            Some(asset) if asset.encoded.is_some() => {
                let bytes = asset.encoded.expect("checked is_some");
                let host_resolved = !path.is_empty() && asset.source_key != path;
                Self::HostProvidedWithEmbedded {
                    path,
                    bytes,
                    source_key: asset.source_key,
                    host_resolved,
                }
            }
            Some(asset) => {
                let host_resolved = !path.is_empty() && asset.source_key != path;
                Self::External {
                    path,
                    source_key: asset.source_key,
                    host_resolved,
                }
            }
            None => {
                let host_resolved = !path.is_empty();
                Self::External {
                    path,
                    source_key: String::new(),
                    host_resolved,
                }
            }
        }
    }

    pub(crate) fn path(&self) -> &str {
        match self {
            Self::MaterializedEmbedded { path, .. }
            | Self::HostProvidedWithEmbedded { path, .. }
            | Self::External { path, .. } => path.as_str(),
        }
    }

    #[cfg(test)]
    pub(crate) fn has_lease(&self) -> bool {
        matches!(self, Self::MaterializedEmbedded { .. })
    }

    /// Purely resolve a replacement source for `video`'s current `VideoAsset`,
    /// running `validate_path` before returning the replacement. Never mutates
    /// `self`; callers commit the returned value atomically.
    ///
    /// Returns `Ok(None)` when `self` already matches the incoming asset.
    pub(crate) fn resolve_replacement(
        &self,
        video: &nuxie_runtime::source::core::CoreHandle,
        embedded_cache: Option<(&Path, usize)>,
        resolver: Option<&mut crate::scene::SourceResolver>,
        validate_path: impl Fn(&str) -> bool,
    ) -> Result<Option<Self>, RefreshError> {
        let Some(asset) = crate::scene::read_video_asset_source(video) else {
            return Err(RefreshError::InvalidSource);
        };

        // 1. Incoming asset carries embedded bytes.
        if let Some(new_bytes) = asset.encoded {
            // If our committed source already matches the incoming bytes/key,
            // keep it before touching `embedded_cache` (so metadata/MIME-only
            // re-registrations never re-materialize or fail a tight budget).
            match self {
                Self::MaterializedEmbedded { bytes, .. } if same_bytes(bytes, &new_bytes) => {
                    return Ok(None);
                }
                Self::HostProvidedWithEmbedded {
                    path,
                    bytes,
                    source_key,
                    ..
                } if !path.is_empty()
                    && same_bytes(bytes, &new_bytes)
                    && *source_key == asset.source_key =>
                {
                    return Ok(None);
                }
                _ => {}
            }

            if let Some((directory, max_source_bytes)) = embedded_cache {
                let lease = EmbeddedFile::materialize(directory, &new_bytes, max_source_bytes)
                    .map_err(|_| RefreshError::MaterializationFailed)?;
                let path = lease
                    .path()
                    .to_str()
                    .ok_or(RefreshError::InvalidSource)?
                    .to_owned();
                if !validate_path(&path) {
                    return Err(RefreshError::InvalidSource);
                }
                return Ok(Some(Self::MaterializedEmbedded {
                    path,
                    bytes: new_bytes,
                    _lease: lease,
                }));
            }

            if !asset.source_key.is_empty() {
                if let Some(resolve) = resolver {
                    let resolved = resolve(&asset.source_key)
                        .filter(|p| !p.is_empty())
                        .ok_or(RefreshError::MaterializationFailed)?;
                    if !validate_path(&resolved) {
                        return Err(RefreshError::InvalidSource);
                    }
                    let host_resolved = resolved != asset.source_key;
                    return Ok(Some(Self::HostProvidedWithEmbedded {
                        path: resolved,
                        bytes: new_bytes,
                        source_key: asset.source_key,
                        host_resolved,
                    }));
                }
                if matches!(
                    self,
                    Self::External {
                        host_resolved: false,
                        ..
                    } | Self::HostProvidedWithEmbedded {
                        host_resolved: false,
                        ..
                    }
                ) {
                    if !validate_path(&asset.source_key) {
                        return Err(RefreshError::InvalidSource);
                    }
                    return Ok(Some(Self::HostProvidedWithEmbedded {
                        path: asset.source_key.clone(),
                        bytes: new_bytes,
                        source_key: asset.source_key,
                        host_resolved: false,
                    }));
                }
            }

            return Err(RefreshError::MaterializationFailed);
        }

        // 2. Incoming asset is external (`encoded == None`).
        match self {
            Self::External {
                path, source_key, ..
            } if !path.is_empty()
                && (*source_key == asset.source_key || asset.source_key.is_empty()) =>
            {
                return Ok(None);
            }
            Self::HostProvidedWithEmbedded {
                path,
                source_key,
                host_resolved,
                ..
            } if !path.is_empty()
                && (*source_key == asset.source_key || asset.source_key.is_empty()) =>
            {
                return Ok(Some(Self::External {
                    path: path.clone(),
                    source_key: source_key.clone(),
                    host_resolved: *host_resolved,
                }));
            }
            _ => {}
        }

        if asset.source_key.is_empty() {
            return Err(RefreshError::InvalidSource);
        }

        if let Some(resolve) = resolver {
            let resolved = resolve(&asset.source_key)
                .filter(|p| !p.is_empty())
                .ok_or(RefreshError::InvalidSource)?;
            if !validate_path(&resolved) {
                return Err(RefreshError::InvalidSource);
            }
            let host_resolved = resolved != asset.source_key;
            return Ok(Some(Self::External {
                path: resolved,
                source_key: asset.source_key,
                host_resolved,
            }));
        }

        if matches!(
            self,
            Self::External {
                host_resolved: true,
                ..
            } | Self::HostProvidedWithEmbedded {
                host_resolved: true,
                ..
            }
        ) {
            return Err(RefreshError::InvalidSource);
        }

        if !validate_path(&asset.source_key) {
            return Err(RefreshError::InvalidSource);
        }
        Ok(Some(Self::External {
            path: asset.source_key.clone(),
            source_key: asset.source_key,
            host_resolved: false,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracted_sources_are_independent_bounded_and_removed_on_release() {
        let directory = std::env::temp_dir();
        let first = EmbeddedFile::materialize(&directory, b"clip-one", 8).unwrap();
        let second = EmbeddedFile::materialize(&directory, b"clip-two", 8).unwrap();
        assert_ne!(first.path(), second.path());
        assert_eq!(fs::read(first.path()).unwrap(), b"clip-one");
        assert!(EmbeddedFile::materialize(&directory, b"too large", 1).is_err());
        let first_path = first.path().to_owned();
        drop(first);
        assert!(!first_path.exists());
        assert_eq!(fs::read(second.path()).unwrap(), b"clip-two");
    }
}
