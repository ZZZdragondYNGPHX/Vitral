use crate::error::VitralError;
use parking_lot::{Mutex, RwLock, RwLockReadGuard};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Centralized physical egress gate checked before any WAN/AI/WebDAV/relay network action.
#[derive(Debug, Clone)]
pub struct OfflineGuard {
    state: Arc<EgressState>,
    // Terminal cancellation is shared with every detached task and cannot
    // be undone by a concurrent change to the user's offline preference.
    shutdown: Arc<AtomicBool>,
    operation: Option<(u64, Arc<AtomicBool>)>,
}

#[derive(Debug)]
struct EgressState {
    pure_offline: AtomicBool,
    epoch: AtomicU64,
    transition: Mutex<()>,
    online_gate: RwLock<()>,
}

impl OfflineGuard {
    pub fn new(initial: bool) -> Self {
        Self {
            shutdown: Arc::default(),
            operation: None,
            state: Arc::new(EgressState {
                pure_offline: AtomicBool::new(initial),
                epoch: AtomicU64::new(0),
                transition: Mutex::new(()),
                online_gate: RwLock::new(()),
            }),
        }
    }

    pub fn set_pure_offline(&self, enabled: bool) {
        self.set_pure_offline_with(enabled, |_| {});
    }

    pub(crate) fn set_pure_offline_with(&self, enabled: bool, on_enable: impl FnOnce(bool)) {
        let _transition = self.state.transition.lock();
        let was_offline = self.state.pure_offline.swap(enabled, Ordering::SeqCst);
        if enabled {
            self.state.epoch.fetch_add(1, Ordering::SeqCst);
            on_enable(was_offline);
            // Existing requests observe the flag and drop their futures before releasing the gate.
            let _drained = self.state.online_gate.write();
        }
    }

    #[cfg(test)]
    pub(crate) fn has_online_operation(&self) -> bool {
        self.state.online_gate.is_locked()
    }

    pub(crate) fn begin_shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
    }

    pub fn is_pure_offline(&self) -> bool {
        self.shutdown.load(Ordering::Acquire) || self.state.pure_offline.load(Ordering::SeqCst)
    }

    pub(crate) fn enter_online(
        &self,
        operation: &str,
    ) -> Result<RwLockReadGuard<'_, ()>, VitralError> {
        self.require_online(operation)?;
        let online = self.state.online_gate.read();
        self.require_online(operation)?;
        Ok(online)
    }

    /// Poll an in-flight operation while its caller holds the online gate.
    pub(crate) async fn wait_online<T>(
        &self,
        operation: &str,
        future: impl Future<Output = Result<T, VitralError>>,
        check_cancel: impl Fn() -> Result<(), VitralError>,
    ) -> Result<T, VitralError> {
        let mut pending = std::pin::pin!(future);
        loop {
            self.require_online(operation)?;
            check_cancel()?;
            // Keep polling the same future and drop it before the caller releases the gate.
            if let Ok(result) = tokio::time::timeout(Duration::from_millis(25), &mut pending).await
            {
                self.require_online(operation)?;
                return result;
            }
        }
    }

    // A transfer stays interrupted across a fast offline/online toggle, even
    // when it was hashing a file and held no network gate at the time.
    pub(crate) fn scoped(&self, cancelled: Arc<AtomicBool>) -> Self {
        Self {
            operation: Some((self.state.epoch.load(Ordering::SeqCst), cancelled)),
            ..self.clone()
        }
    }

    pub fn require_online(&self, operation: &str) -> Result<(), VitralError> {
        if self.is_pure_offline()
            || self
                .operation
                .as_ref()
                .is_some_and(|(epoch, _)| self.state.epoch.load(Ordering::SeqCst) != *epoch)
        {
            return Err(VitralError::PureOfflineViolation(format!(
                "blocked outbound operation '{operation}' while pure_offline=true"
            )));
        }
        if self
            .operation
            .as_ref()
            .is_some_and(|(_, flag)| flag.load(Ordering::Acquire))
        {
            // Keep the existing FFI/JNI error codes. Task state is derived from
            // the flag, never by parsing this diagnostic.
            return Err(VitralError::Io("Cancelled".into()));
        }
        Ok(())
    }
}
