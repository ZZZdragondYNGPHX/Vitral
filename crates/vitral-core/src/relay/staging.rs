use super::{io, Delivery};
use crate::error::VitralError;
use crate::ret::RetentionEngine;
use crate::sync::{StagedRelayFile, MAX_RELAY_FILE_BYTES};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(crate) fn hash_reader(
    mut reader: impl Read,
    check: impl Fn() -> Result<(), VitralError>,
) -> Result<(u64, String), VitralError> {
    let mut hash = Sha256::new();
    let mut buf = [0; 64 * 1024];
    let mut size = 0;
    loop {
        check()?;
        let n = reader.read(&mut buf).map_err(io)?;
        if n == 0 {
            return Ok((size, format!("{:x}", hash.finalize())));
        }
        size += n as u64;
        if size > MAX_RELAY_FILE_BYTES {
            return Err(VitralError::InvalidArgument(
                "relay file exceeds 8 GiB".into(),
            ));
        }
        hash.update(&buf[..n]);
    }
}

/// Own the temporary path from exclusive creation through the final rename.
pub(crate) struct RelayTemp {
    writer: Option<File>,
    path: PathBuf,
    name: String,
}

impl Drop for RelayTemp {
    fn drop(&mut self) {
        self.writer.take();
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(crate) struct VerifiedTemp {
    temp: RelayTemp,
    pub(super) file: StagedRelayFile,
    pub(super) webdav_sha256: Option<String>,
}

impl RelayTemp {
    pub fn create(dir: &Path) -> Result<Self, VitralError> {
        let mut random = [0u8; 16];
        getrandom::getrandom(&mut random)
            .map_err(|e| VitralError::Internal(format!("relay staging CSPRNG: {e}")))?;
        let name = format!("{:032x}", u128::from_be_bytes(random));
        let path = dir.join(format!(".{name}.tmp"));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            options.mode(0o600);
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir).map_err(io)?;
        if !fs::symlink_metadata(dir).map_err(io)?.is_dir() {
            return Err(VitralError::InvalidArgument(
                "invalid relay staging directory".into(),
            ));
        }
        let writer = Some(options.open(&path).map_err(io)?);
        Ok(Self { writer, path, name })
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<(), VitralError> {
        self.writer
            .as_mut()
            .expect("unverified temp")
            .write_all(bytes)
            .map_err(io)
    }

    pub fn from_bytes(
        dir: &Path,
        data: &[u8],
        delivery: Delivery<'_>,
        check: impl Fn() -> Result<(), VitralError>,
    ) -> Result<VerifiedTemp, VitralError> {
        if data.len() as u64 > MAX_RELAY_FILE_BYTES {
            return Err(VitralError::InvalidArgument(
                "relay file exceeds 8 GiB".into(),
            ));
        }
        let mut temp = Self::create(dir)?;
        for chunk in data.chunks(64 * 1024) {
            check()?;
            temp.write(chunk)?;
        }
        temp.verify(data.len() as u64, delivery, check)
    }

    // Reopen and rehash outside the shared inbox lock, including for legacy payloads.
    pub fn verify(
        mut self,
        size: u64,
        delivery: Delivery<'_>,
        check: impl Fn() -> Result<(), VitralError>,
    ) -> Result<VerifiedTemp, VitralError> {
        check()?;
        self.writer
            .take()
            .expect("unverified temp")
            .sync_all()
            .map_err(io)?;
        let (stored, sha) = hash_reader(File::open(&self.path).map_err(io)?, check)?;
        if stored != size || sha != delivery.sha256 {
            return Err(VitralError::Integrity(
                "staged relay verification failed".into(),
            ));
        }
        let path = self.path.with_file_name(&self.name);
        let file = StagedRelayFile {
            transfer_id: self.name.clone(),
            protocol_id: delivery.protocol_id.into(),
            is_file: delivery.is_file,
            file_name: delivery
                .file_name
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !matches!(*s, "" | "." | "..") && !s.contains('\0'))
                .unwrap_or("payload.bin")
                .into(),
            local_path: path
                .to_str()
                .ok_or_else(|| VitralError::InvalidArgument("staging path must be UTF-8".into()))?
                .into(),
            size_bytes: size,
            sha256: sha,
            sender_device: delivery.sender.into(),
            received_at_ms: RetentionEngine::now_epoch_ms(),
            source: if delivery.webdav_sha256.is_some() {
                "webdav"
            } else {
                "lan"
            }
            .into(),
        };
        Ok(VerifiedTemp {
            temp: self,
            file,
            webdav_sha256: delivery.webdav_sha256.map(str::to_owned),
        })
    }
}

impl VerifiedTemp {
    pub fn commit(
        mut self,
        mut index: impl FnMut(Option<&StagedRelayFile>) -> Result<(), VitralError>,
    ) -> Result<StagedRelayFile, VitralError> {
        // A stale index entry is recoverable. A published file without a protocol ID isn't.
        index(Some(&self.file))?;
        let path = Path::new(&self.file.local_path);
        if let Err(e) = fs::rename(&self.temp.path, path) {
            index(None)?;
            return Err(io(e));
        }
        self.temp.path.clear();
        #[cfg(unix)]
        if let Err(e) = File::open(path.parent().unwrap()).and_then(|d| d.sync_all()) {
            fs::remove_file(path).map_err(io)?;
            index(None)?;
            return Err(io(e));
        }
        Ok(self.file)
    }
}
