use super::{win_exclude_from_capture, win_input, PrivacyMode, PrivacyModeState, PRIVACY_MODE};
use crate::{
    ipc::Data,
    platform::windows as platform,
    server::{AuthConnType, AUTHED_CONNS},
};
use base::config::keys;
use hbb_common::{config::Config, log};
use std::{
    io::Error,
    mem, ptr,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use winapi::{
    shared::{
        minwindef::{BOOL, DWORD, FALSE, LPARAM, LRESULT, UINT, WPARAM},
        windef::HWND,
        winerror::ERROR_CLASS_ALREADY_EXISTS,
    },
    um::{libloaderapi::GetModuleHandleW, winuser::*},
};

const CONFIRMATION_TIMEOUT: Duration = Duration::from_millis(1500);
const NOTIFY_FOR_THIS_SESSION: DWORD = 0;
static PENDING_EXIT: AtomicU64 = AtomicU64::new(0);

#[link(name = "wtsapi32")]
extern "system" {
    fn WTSRegisterSessionNotification(window: HWND, flags: DWORD) -> BOOL;
    fn WTSUnRegisterSessionNotification(window: HWND) -> BOOL;
}

pub(super) fn is_enabled() -> bool {
    enhanced_enabled() && Config::get_option(keys::OPTION_LOCK_ON_LOCAL_PRIVACY_EXIT) == "Y"
}

pub(super) fn handles_local_exit() -> bool {
    enhanced_enabled()
        && (is_enabled()
            || notify_enabled()
            || Config::get_option(keys::OPTION_ENABLE_PRIVACY_EVENT_LOGGING) == "Y")
}

pub(super) fn is_pending() -> bool {
    if win_input::is_local_exit_queued() {
        return true;
    }
    let generation = PENDING_EXIT.load(Ordering::Acquire);
    generation != 0 && win_input::is_current_generation(generation)
}

fn enhanced_enabled() -> bool {
    Config::get_option(keys::OPTION_ENHANCED_PRIVACY_PROTECTION) == "Y"
}

fn notify_enabled() -> bool {
    Config::get_option(keys::OPTION_NOTIFY_ON_LOCAL_PRIVACY_EXIT) != "N"
}

#[derive(Clone, Copy)]
pub(crate) enum RemoteSessionEnd {
    Disconnected,
    ConnectionLost,
}

impl RemoteSessionEnd {
    fn option(self) -> &'static str {
        match self {
            Self::Disconnected => keys::OPTION_LOCK_ON_REMOTE_SESSION_END,
            Self::ConnectionLost => keys::OPTION_LOCK_ON_REMOTE_CONNECTION_LOSS,
        }
    }

    fn event(self) -> &'static str {
        match self {
            Self::Disconnected => "remote_session_disconnected",
            Self::ConnectionLost => "unexpected_connection_loss",
        }
    }
}

/// Returns whether the enhanced path took responsibility for a Windows lock request.
pub(crate) async fn on_remote_session_end(owner: i32, end: RemoteSessionEnd) -> bool {
    audit_event(owner, end.event(), "system", "closed", None);
    let last_controller = {
        let mut connections = AUTHED_CONNS.lock().unwrap();
        for connection in connections.iter_mut().filter(|c| c.conn_id == owner) {
            connection.closing = true;
        }
        !connections.iter().any(active_controller)
    };
    if !last_controller || !enhanced_enabled() || Config::get_option(end.option()) != "Y" {
        return false;
    }
    match hbb_common::tokio::task::spawn_blocking(move || {
        let session = platform::get_current_process_session_id().filter(|&id| id != 0);
        let observer = session.and_then(observe_session_lock);
        let outcome = {
            let connections = AUTHED_CONNS.lock().unwrap();
            // A surviving or replacement controller still owns its interactive session.
            if connections.iter().any(active_controller) {
                return false;
            }
            audit_event(owner, "windows_lock_requested", "system", "requested", None);
            request_lock(session)
        };
        let outcome = match outcome {
            LockOutcome::Requested => wait_for_lock(observer.as_ref()),
            outcome => outcome,
        };
        let (event, result, error) = outcome.audit_fields();
        audit_event(owner, event, "system", result, error);
        true
    })
    .await
    {
        Ok(handled) => handled,
        Err(error) => {
            log::warn!("Remote session lock task failed: {error}");
            audit_event(owner, "windows_lock_failed", "system", "task_failed", None);
            false
        }
    }
}

fn active_controller(connection: &crate::server::AuthedConn) -> bool {
    connection.conn_type == AuthConnType::Remote && !connection.closing
}

fn observe_session_lock(session: u32) -> Option<LockObserver> {
    match LockObserver::new(session) {
        Ok(observer) => Some(observer),
        Err(error) => {
            log::debug!("Cannot subscribe to workstation lock events: {error}");
            None
        }
    }
}

pub(super) fn start(generation: u64) {
    if PENDING_EXIT.swap(generation, Ordering::AcqRel) == generation {
        return;
    }
    let request = PendingExit(generation);
    if let Err(error) = std::thread::Builder::new()
        .name("privacy-local-exit".to_owned())
        .spawn(move || request.run())
    {
        log::error!("Failed to start local privacy exit: {error}");
        with_current_mode(generation, |mode| {
            if let Err(error) = mode.turn_off_privacy(
                super::INVALID_PRIVACY_MODE_CONN_ID,
                Some(PrivacyModeState::OffByPeer),
            ) {
                log::error!("Failed to release privacy mode: {error}");
            }
        });
    }
}

struct PendingExit(u64);

impl Drop for PendingExit {
    fn drop(&mut self) {
        let _ = PENDING_EXIT.compare_exchange(self.0, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

impl PendingExit {
    fn run(self) {
        let Some((owner, uses_enhanced_exit)) = with_current_mode(self.0, |mode| {
            let owner = mode.pre_conn_id();
            let enhanced = mode.get_impl_key() == win_exclude_from_capture::PRIVACY_MODE_IMPL
                && enhanced_enabled();
            if owner != super::INVALID_PRIVACY_MODE_CONN_ID && !enhanced {
                if let Err(error) = mode.turn_off_privacy(
                    super::INVALID_PRIVACY_MODE_CONN_ID,
                    Some(PrivacyModeState::OffByPeer),
                ) {
                    log::error!("Failed to release privacy mode: {error}");
                }
            }
            (owner, enhanced)
        }) else {
            return;
        };
        if owner == super::INVALID_PRIVACY_MODE_CONN_ID || !uses_enhanced_exit {
            return;
        }
        audit(owner, "local_privacy_exit_requested", "requested", None);
        if notify_enabled() {
            notify(owner, PrivacyModeState::LocalExitRequested);
        }
        if !is_enabled() {
            self.finish(owner, None);
            return;
        }

        let session = platform::get_current_process_session_id().filter(|&id| id != 0);
        let observer = session.and_then(observe_session_lock);
        let Some(outcome) = with_current_mode(self.0, |mode| {
            if mode.pre_conn_id() != owner {
                return None;
            }
            audit(owner, "windows_lock_requested", "requested", None);
            Some(request_lock(session))
        })
        .flatten() else {
            return;
        };
        let outcome = match outcome {
            LockOutcome::Requested => wait_for_lock(observer.as_ref()),
            outcome => outcome,
        };
        let (event, result, error) = outcome.audit_fields();
        audit(owner, event, result, error);
        self.finish(owner, Some(outcome));
    }

    fn finish(&self, owner: i32, outcome: Option<LockOutcome>) {
        if let Some(Some(released)) = with_current_mode(self.0, |mode| {
            if mode.pre_conn_id() != owner {
                return None;
            }
            // Ownership and hook generation were checked above. Use the local
            // recovery route so the connection's ordinary teardown cannot
            // release the overlay ahead of this transition.
            let result = mode.turn_off_privacy(super::INVALID_PRIVACY_MODE_CONN_ID, None);
            let inactive = mode.pre_conn_id() == super::INVALID_PRIVACY_MODE_CONN_ID;
            let state = if inactive {
                completion_state(outcome)
            } else {
                PrivacyModeState::LocalExitReleaseFailed
            };
            // Queue the outcome before another activation can acquire privacy ownership.
            notify(owner, state);
            Some((result, inactive))
        }) {
            match released {
                (Ok(()), _) => {
                    audit(owner, "local_emergency_exit_activated", "released", None);
                    audit(owner, "privacy_mode_disabled", "released", None);
                }
                (Err(error), inactive) => {
                    log::warn!("Failed to release privacy mode after local exit: {error}");
                    audit(
                        owner,
                        "local_emergency_exit_activated",
                        "release_failed",
                        None,
                    );
                    if inactive {
                        audit(owner, "privacy_mode_disabled", "released", None);
                    }
                }
            }
        }
    }
}

fn completion_state(outcome: Option<LockOutcome>) -> PrivacyModeState {
    outcome.map_or(PrivacyModeState::OffByPeer, |outcome| {
        PrivacyModeState::LocalExitFinished(outcome.message().to_owned())
    })
}

fn with_current_mode<T>(generation: u64, run: impl FnOnce(&mut dyn PrivacyMode) -> T) -> Option<T> {
    let mut privacy = PRIVACY_MODE.lock().unwrap();
    if !win_input::is_current_generation(generation) {
        return None;
    }
    Some(run(privacy.as_mut()?.as_mut()))
}

fn notify(owner: i32, state: PrivacyModeState) {
    let connections = AUTHED_CONNS.lock().unwrap();
    if let Some(connection) = connections.iter().find(|connection| {
        connection.conn_id == owner && connection.conn_type == AuthConnType::Remote
    }) {
        if let Err(error) = connection.sender.send(Data::PrivacyModeState((
            owner,
            state,
            win_exclude_from_capture::PRIVACY_MODE_IMPL.to_owned(),
        ))) {
            log::debug!(
                "Could not queue privacy exit notification for connection {owner}: {error}"
            );
        }
    }
}

fn audit(owner: i32, event: &str, result: &str, error: Option<i32>) {
    audit_event(owner, event, "local", result, error);
}

pub(crate) fn audit_event(owner: i32, event: &str, source: &str, result: &str, error: Option<i32>) {
    if Config::get_option(keys::OPTION_ENABLE_PRIVACY_EVENT_LOGGING) != "Y" {
        return;
    }
    log::info!(
        "privacy_event {}",
        serde_json::json!({
            "timestamp": hbb_common::chrono::Utc::now().to_rfc3339(),
            "type": event,
            "connection_id": owner,
            "source": source,
            "result": result,
            "windows_error": error,
        })
    );
}

#[derive(Debug, PartialEq, Eq)]
enum LockOutcome {
    Requested,
    Confirmed,
    Failed(Option<i32>),
    Unconfirmed,
}

impl LockOutcome {
    fn audit_fields(&self) -> (&'static str, &'static str, Option<i32>) {
        match self {
            Self::Confirmed => ("windows_lock_confirmed", "confirmed", None),
            Self::Failed(error) => ("windows_lock_failed", "request_failed", *error),
            Self::Requested | Self::Unconfirmed => ("windows_lock_failed", "unconfirmed", None),
        }
    }

    fn message(&self) -> &'static str {
        match self {
            Self::Confirmed => "Windows confirmed the workstation lock",
            Self::Failed(_) => "Windows could not lock the workstation",
            Self::Requested | Self::Unconfirmed => {
                "Windows workstation lock could not be confirmed"
            }
        }
    }
}

fn request_lock(session: Option<u32>) -> LockOutcome {
    if session.is_none() {
        return LockOutcome::Failed(None);
    }
    if platform::is_locked() {
        return LockOutcome::Confirmed;
    }
    if unsafe { LockWorkStation() } == FALSE {
        return LockOutcome::Failed(Error::last_os_error().raw_os_error());
    }
    LockOutcome::Requested
}

fn wait_for_lock(observer: Option<&LockObserver>) -> LockOutcome {
    let deadline = Instant::now() + CONFIRMATION_TIMEOUT;
    // Window messages wake the observer. Query Windows for confirmation because another local
    // process can send a window message.
    while Instant::now() < deadline {
        if platform::is_locked() {
            return LockOutcome::Confirmed;
        }
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        let interval = remaining.min(Duration::from_millis(50));
        if let Some(observer) = observer {
            observer.wait_until(now + interval);
        } else {
            std::thread::sleep(interval);
        }
    }
    if platform::is_locked() {
        LockOutcome::Confirmed
    } else {
        LockOutcome::Unconfirmed
    }
}

struct LockObserver {
    window: HWND,
    observation: Box<Observation>,
}

struct Observation {
    session: u32,
    locked: std::cell::Cell<bool>,
}

impl LockObserver {
    fn new(session: u32) -> Result<Self, Error> {
        let name: Vec<_> = "RustDeskWorkstationLockObserver"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe {
            let instance = GetModuleHandleW(ptr::null());
            let mut class: WNDCLASSW = mem::zeroed();
            class.lpfnWndProc = Some(lock_window_proc);
            class.hInstance = instance;
            class.lpszClassName = name.as_ptr();
            if RegisterClassW(&class) == 0 {
                let error = Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS as i32) {
                    return Err(error);
                }
            }
            let window = CreateWindowExW(
                0,
                name.as_ptr(),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null_mut(),
            );
            if window.is_null() {
                return Err(Error::last_os_error());
            }
            let mut observation = Box::new(Observation {
                session,
                locked: std::cell::Cell::new(false),
            });
            SetWindowLongPtrW(
                window,
                GWLP_USERDATA,
                &mut *observation as *mut Observation as isize,
            );
            if WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) == FALSE {
                let error = Error::last_os_error();
                DestroyWindow(window);
                return Err(error);
            }
            Ok(Self {
                window,
                observation,
            })
        }
    }

    fn wait_until(&self, deadline: Instant) {
        unsafe {
            let mut message: MSG = mem::zeroed();
            while Instant::now() < deadline {
                while PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) != FALSE {
                    DispatchMessageW(&message);
                    if self.observation.locked.replace(false) {
                        return;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                MsgWaitForMultipleObjects(
                    0,
                    ptr::null(),
                    FALSE,
                    remaining.as_millis() as DWORD,
                    QS_ALLINPUT,
                );
            }
        }
    }
}

impl Drop for LockObserver {
    fn drop(&mut self) {
        unsafe {
            WTSUnRegisterSessionNotification(self.window);
            DestroyWindow(self.window);
        }
    }
}

unsafe extern "system" fn lock_window_proc(
    window: HWND,
    message: UINT,
    reason: WPARAM,
    session: LPARAM,
) -> LRESULT {
    if message == WM_WTSSESSION_CHANGE && reason == WTS_SESSION_LOCK {
        let observation = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Observation;
        if let Some(observation) = observation.as_ref() {
            if observation.session == session as u32 {
                observation.locked.set(true);
            }
        }
        return 0;
    }
    DefWindowProcW(window, message, reason, session)
}

#[cfg(test)]
mod tests {
    use super::{completion_state, LockOutcome, PrivacyModeState};

    #[test]
    fn accepted_lock_request_is_not_confirmation() {
        assert_eq!(
            LockOutcome::Requested.audit_fields(),
            ("windows_lock_failed", "unconfirmed", None)
        );
        assert_eq!(
            LockOutcome::Confirmed.audit_fields(),
            ("windows_lock_confirmed", "confirmed", None)
        );
    }

    #[test]
    fn local_exit_completes_with_the_legacy_off_state_or_a_lock_result() {
        assert!(matches!(
            completion_state(None),
            PrivacyModeState::OffByPeer
        ));
        assert!(matches!(
            completion_state(Some(LockOutcome::Unconfirmed)),
            PrivacyModeState::LocalExitFinished(message)
                if message == "Windows workstation lock could not be confirmed"
        ));
    }
}
