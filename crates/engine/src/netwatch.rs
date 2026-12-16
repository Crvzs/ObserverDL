//! Win32 local network-change watcher with debounced broadcast notifications.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(500);
const BROADCAST_CAPACITY: usize = 32;
const NEVER_EMITTED: u64 = u64::MAX;

struct CallbackContext {
    tx: broadcast::Sender<()>,
    started_at: Instant,
    last_emitted_ms: AtomicU64,
    debounce_ms: u64,
}

impl CallbackContext {
    fn new(tx: broadcast::Sender<()>, debounce: Duration) -> Self {
        let debounce_ms = u64::try_from(debounce.as_millis()).unwrap_or(u64::MAX - 1);
        Self {
            tx,
            started_at: Instant::now(),
            last_emitted_ms: AtomicU64::new(NEVER_EMITTED),
            debounce_ms,
        }
    }

    fn maybe_emit(&self) {
        let now_ms = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX - 1);
        loop {
            let prev = self.last_emitted_ms.load(Ordering::Acquire);
            if prev != NEVER_EMITTED && now_ms.saturating_sub(prev) < self.debounce_ms {
                return;
            }
            if self
                .last_emitted_ms
                .compare_exchange_weak(prev, now_ms, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let _ = self.tx.send(());
                return;
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::ptr::{self, NonNull};
    use std::time::Duration;

    use anyhow::Context;
    use tokio::sync::broadcast;
    use windows_sys::Win32::Foundation::{HANDLE, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
        NotifyIpInterfaceChange, NotifyRouteChange2,
    };
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    use super::CallbackContext;

    struct NotifyHandle(HANDLE);

    // SAFETY: Win32 MIB notification handles from NotifyIpInterfaceChange / NotifyRouteChange2
    // are opaque kernel handles safe to cancel from any thread via CancelMibChangeNotify2.
    unsafe impl Send for NotifyHandle {}
    unsafe impl Sync for NotifyHandle {}

    impl Drop for NotifyHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was obtained from NotifyIpInterfaceChange or NotifyRouteChange2
                // and has not been cancelled yet. MSDN guarantees CancelMibChangeNotify2 blocks
                // until any currently running callback finishes before returning.
                unsafe {
                    CancelMibChangeNotify2(self.0);
                }
                self.0 = ptr::null_mut();
            }
        }
    }

    struct ContextOwner(NonNull<CallbackContext>);

    // SAFETY: `CallbackContext` only contains Send + Sync fields (`broadcast::Sender<()>`,
    // `Instant`, `AtomicU64`, `u64`) and is accessed via shared reference until `Drop`.
    unsafe impl Send for ContextOwner {}
    unsafe impl Sync for ContextOwner {}

    impl ContextOwner {
        fn new(ctx: CallbackContext) -> Self {
            let raw = Box::into_raw(Box::new(ctx));
            // SAFETY: `Box::into_raw` never returns null.
            Self(unsafe { NonNull::new_unchecked(raw) })
        }

        fn as_ptr(&self) -> *const c_void {
            self.0.as_ptr().cast::<c_void>()
        }
    }

    impl Drop for ContextOwner {
        fn drop(&mut self) {
            // SAFETY: `ContextOwner` is only dropped after all registered notification handles
            // have been cancelled via `CancelMibChangeNotify2`, so no OS callbacks remain active.
            unsafe {
                drop(Box::from_raw(self.0.as_ptr()));
            }
        }
    }

    pub(super) struct WatcherInner {
        iface_handle: Option<NotifyHandle>,
        route_handle: Option<NotifyHandle>,
        context: Option<ContextOwner>,
    }

    impl Drop for WatcherInner {
        fn drop(&mut self) {
            // Cancel both OS notification handles BEFORE freeing `CallbackContext`.
            drop(self.iface_handle.take());
            drop(self.route_handle.take());
            drop(self.context.take());
        }
    }

    unsafe extern "system" fn ip_interface_change_callback(
        caller_context: *const c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        _notification_type: MIB_NOTIFICATION_TYPE,
    ) {
        if caller_context.is_null() {
            return;
        }
        // SAFETY: `caller_context` is kept alive by `WatcherInner` until
        // `CancelMibChangeNotify2` completes in `Drop`.
        let ctx = unsafe { &*caller_context.cast::<CallbackContext>() };
        ctx.maybe_emit();
    }

    unsafe extern "system" fn route_change_callback(
        caller_context: *const c_void,
        _row: *const MIB_IPFORWARD_ROW2,
        _notification_type: MIB_NOTIFICATION_TYPE,
    ) {
        if caller_context.is_null() {
            return;
        }
        // SAFETY: `caller_context` is kept alive by `WatcherInner` until
        // `CancelMibChangeNotify2` completes in `Drop`.
        let ctx = unsafe { &*caller_context.cast::<CallbackContext>() };
        ctx.maybe_emit();
    }

    pub(super) fn register(
        tx: broadcast::Sender<()>,
        debounce: Duration,
    ) -> anyhow::Result<WatcherInner> {
        let context = ContextOwner::new(CallbackContext::new(tx, debounce));
        let mut inner = WatcherInner {
            iface_handle: None,
            route_handle: None,
            context: Some(context),
        };
        let ctx_ptr = inner.context.as_ref().expect("just initialized").as_ptr();

        let mut iface_raw: HANDLE = ptr::null_mut();
        // SAFETY: `ctx_ptr` points to the heap-allocated `CallbackContext` owned by `inner`,
        // which outlives `iface_handle` on both error and normal drop paths.
        let iface_err = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(ip_interface_change_callback),
                ctx_ptr,
                0,
                &mut iface_raw,
            )
        };
        if iface_err != NO_ERROR {
            return Err(std::io::Error::from_raw_os_error(iface_err as i32))
                .context("NotifyIpInterfaceChange failed");
        }
        inner.iface_handle = Some(NotifyHandle(iface_raw));

        let mut route_raw: HANDLE = ptr::null_mut();
        // SAFETY: `ctx_ptr` points to the heap-allocated `CallbackContext` owned by `inner`,
        // and `WatcherInner::drop` cancels `iface_handle` and `route_handle` before freeing it.
        let route_err = unsafe {
            NotifyRouteChange2(
                AF_UNSPEC,
                Some(route_change_callback),
                ctx_ptr,
                0,
                &mut route_raw,
            )
        };
        if route_err != NO_ERROR {
            return Err(std::io::Error::from_raw_os_error(route_err as i32))
                .context("NotifyRouteChange2 failed");
        }
        inner.route_handle = Some(NotifyHandle(route_raw));

        Ok(inner)
    }
}

#[cfg(not(windows))]
mod platform {
    use std::time::Duration;

    use tokio::sync::broadcast;

    use super::CallbackContext;

    pub(super) struct WatcherInner {
        _context: CallbackContext,
    }

    pub(super) fn register(
        tx: broadcast::Sender<()>,
        debounce: Duration,
    ) -> anyhow::Result<WatcherInner> {
        Ok(WatcherInner {
            _context: CallbackContext::new(tx, debounce),
        })
    }
}

/// Watches local network interface and routing table changes, notifying subscribers.
pub struct NetworkChangeWatcher {
    tx: broadcast::Sender<()>,
    _inner: platform::WatcherInner,
}

impl std::fmt::Debug for NetworkChangeWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkChangeWatcher")
            .field("receivers", &self.tx.receiver_count())
            .finish()
    }
}

impl NetworkChangeWatcher {
    /// Starts watching OS network interface and route changes with a 500ms debounce window.
    pub fn start() -> anyhow::Result<Arc<Self>> {
        Self::start_with_debounce(DEFAULT_DEBOUNCE)
    }

    /// Starts watching OS network interface and route changes with a custom debounce window.
    pub fn start_with_debounce(debounce: Duration) -> anyhow::Result<Arc<Self>> {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let inner = platform::register(tx.clone(), debounce)?;
        Ok(Arc::new(Self { tx, _inner: inner }))
    }

    /// Subscribes to debounced network-change notifications.
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.tx.subscribe()
    }

    /// Emits an immediate deterministic notification for tests without debouncing.
    pub fn notify_for_test(&self) {
        let _ = self.tx.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn watcher_is_send_and_sync() {
        assert_send_sync::<NetworkChangeWatcher>();
    }

    #[test]
    fn callback_context_debounces_bursts() {
        let (tx, mut rx) = broadcast::channel(16);
        let ctx = CallbackContext::new(tx, Duration::from_millis(80));

        // First callback emits immediately, even right after construction.
        ctx.maybe_emit();
        assert!(rx.try_recv().is_ok());

        // Subsequent callbacks within the debounce window are suppressed.
        ctx.maybe_emit();
        ctx.maybe_emit();
        assert!(rx.try_recv().is_err());

        // After the debounce window elapses, the next callback emits again.
        std::thread::sleep(Duration::from_millis(100));
        ctx.maybe_emit();
        assert!(rx.try_recv().is_ok());
    }
}
