mod staging;
mod transfer;

pub(crate) use staging::{hash_reader, RelayTemp, VerifiedTemp};
pub(crate) use transfer::{Source, Transfer, TransferTasks};

use crate::error::VitralError;
use crate::local;
use crate::sync::{StagedRelayFile, SyncEvents};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

const RECENT_RECEIPTS: usize = 1024;

#[derive(Clone, Serialize, Deserialize)]
struct Receipt {
    protocol_id: String,
    sha256: String,
    // The metadata names the encrypted body. Even if deleting the body succeeded
    // and deleting the metadata failed, we can finish without downloading again.
    webdav_sha256: Option<String>,
    #[serde(default = "pending_by_default")]
    pending_remote_cleanup: bool,
}

// Older ledgers cannot prove that both remote objects were removed.
fn pending_by_default() -> bool {
    true
}

fn trim_completed(receipts: &mut VecDeque<Receipt>) {
    let completed = receipts
        .iter()
        .filter(|r| !r.pending_remote_cleanup)
        .count();
    let mut excess = completed.saturating_sub(RECENT_RECEIPTS);
    receipts.retain(|r| {
        if r.pending_remote_cleanup || excess == 0 {
            return true;
        }
        excess -= 1;
        false
    });
}

pub(crate) struct Delivery<'a> {
    pub protocol_id: &'a str,
    pub file_name: &'a str,
    pub is_file: bool,
    pub sha256: &'a str,
    pub sender: &'a str,
    pub webdav_sha256: Option<&'a str>,
}

// Shared by the listener and the poller. The inbox lock covers only local
// commits, never network I/O or the core's sync / discovery locks.
#[derive(Default)]
pub(crate) struct RelayInbox {
    pub staged_relay_files: Vec<StagedRelayFile>,
    pub pending_lan: Vec<StagedRelayFile>,
    receipts: VecDeque<Receipt>,
    // A manual poll or a process restart makes these transfers eligible again.
    pub deferred_auto_downloads: HashSet<(String, String)>,
    pub events: Arc<SyncEvents>,
}

fn io(error: std::io::Error) -> VitralError {
    VitralError::Io(format!("relay inbox: {error}"))
}

impl RelayInbox {
    pub fn load(dir: &Path, files: Vec<StagedRelayFile>) -> Result<Self, VitralError> {
        let mut receipts: VecDeque<Receipt> =
            local::load(dir, "relay-receipts.json")?.unwrap_or_default();
        trim_completed(&mut receipts);
        Ok(Self {
            staged_relay_files: files,
            receipts,
            ..Default::default()
        })
    }

    pub fn defer_download(&mut self, key: (String, String)) {
        let deferred = &mut self.deferred_auto_downloads;
        if deferred.len() >= 256 && !deferred.contains(&key) {
            if let Some(old) = deferred.iter().next().cloned() {
                deferred.remove(&old);
            }
        }
        deferred.insert(key);
    }

    pub fn received_webdav(&self, id: &str, encrypted_hash: &str) -> bool {
        self.receipts
            .iter()
            .any(|r| r.protocol_id == id && r.webdav_sha256.as_deref() == Some(encrypted_hash))
    }

    pub fn finish_cleanup(&mut self, dir: &Path, id: &str, hash: &str) -> Result<(), VitralError> {
        let mut receipts = self.receipts.clone();
        let Some(receipt) = receipts
            .iter_mut()
            .find(|r| r.protocol_id == id && r.webdav_sha256.as_deref() == Some(hash))
        else {
            return Err(VitralError::Integrity(
                "missing relay cleanup receipt".into(),
            ));
        };
        receipt.pending_remote_cleanup = false;
        trim_completed(&mut receipts);
        local::save(dir, "relay-receipts.json", &receipts).map_err(io)?;
        self.receipts = receipts;
        Ok(())
    }

    pub fn receive_staged_temp(
        &mut self,
        dir: &Path,
        temp: VerifiedTemp,
    ) -> Result<Option<StagedRelayFile>, VitralError> {
        let webdav_sha256 = temp.webdav_sha256.clone();
        let protocol_id = temp.file.protocol_id.clone();
        let sha256 = temp.file.sha256.clone();
        let previous = self
            .receipts
            .iter()
            .position(|r| r.protocol_id == protocol_id && r.sha256 == sha256);
        let lan = webdav_sha256.is_none();
        if lan && previous.is_some() {
            return Ok(None);
        }
        let indexed = self
            .staged_relay_files
            .iter()
            .any(|f| f.protocol_id == protocol_id && f.sha256 == sha256);
        let new_file = if previous.is_some() || indexed {
            None
        } else {
            if lan && self.pending_lan.len() >= 128 {
                return Err(VitralError::Io("LAN inbox full".into()));
            }
            Some(temp.commit(|file| {
                let mut files: Vec<_> = self.staged_relay_files.iter().collect();
                files.extend(file);
                local::save(dir, "relay-staged.json", &files).map_err(io)
            })?)
        };

        let mut receipts = self.receipts.clone();
        if let Some(index) = previous {
            receipts.remove(index);
        }
        receipts.push_back(Receipt {
            protocol_id,
            sha256,
            webdav_sha256,
            pending_remote_cleanup: true,
        });
        let commit = local::save(dir, "relay-receipts.json", &receipts);
        #[cfg(unix)]
        let commit = commit.and_then(|()| {
            if let Err(error) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
                local::save(dir, "relay-receipts.json", &self.receipts)?;
                return Err(error);
            }
            Ok(())
        });
        if let Err(error) = commit {
            if let Some(file) = &new_file {
                std::fs::remove_file(&file.local_path).map_err(io)?;
                local::save(dir, "relay-staged.json", &self.staged_relay_files).map_err(io)?;
            }
            return Err(io(error));
        }
        self.receipts = receipts;
        if let Some(file) = &new_file {
            self.staged_relay_files.push(file.clone());
            if lan {
                self.pending_lan.push(file.clone());
            }
        }
        Ok(new_file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_cleanup_survives_completed_receipt_eviction() {
        let old: Receipt = serde_json::from_str(
            r#"{"protocol_id":"old","sha256":"plain","webdav_sha256":"encrypted"}"#,
        )
        .unwrap();
        let mut receipts = VecDeque::from([old.clone()]);
        receipts.extend((0..=RECENT_RECEIPTS).map(|i| Receipt {
            protocol_id: i.to_string(),
            pending_remote_cleanup: false,
            ..old.clone()
        }));
        trim_completed(&mut receipts);
        assert_eq!(receipts.len(), RECENT_RECEIPTS + 1);
        assert_eq!(receipts[0].protocol_id, "old");
        assert_eq!(receipts[1].protocol_id, "1");
    }
}
