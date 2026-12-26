use crate::action::ActionResult;
use crate::element::UiElement;
use crate::error::{AcuError, ErrorCode};
use crate::mode::ControlMode;
use crate::window::{WindowIdentity, WindowInfo};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Active,
    Paused,
    EmergencyStopped,
    Stopped,
}

/// Optional user-authorized dedicated browser CDP binding (loopback only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CdpBinding {
    pub ws_url: String,
    pub target_id: String,
}

impl CdpBinding {
    /// Validate that CDP URL strictly targets local loopback (`127.0.0.1` or `localhost`)
    /// and carries a non-empty authorized target ID.
    pub fn validate(&self) -> Result<(), AcuError> {
        let url_lc = self.ws_url.to_ascii_lowercase();
        let is_loopback =
            url_lc.starts_with("ws://127.0.0.1:") || url_lc.starts_with("ws://localhost:");
        if !is_loopback {
            return Err(AcuError::new(
                ErrorCode::CdpNotAuthorized,
                "CDP WebSocket URL must be loopback ws://127.0.0.1:<port>/... or ws://localhost:<port>/...",
            ));
        }
        if self.target_id.trim().is_empty() {
            return Err(AcuError::new(
                ErrorCode::CdpNotAuthorized,
                "CDP binding requires an explicit user-authorized target_id.",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionConfig {
    pub target_identity: WindowIdentity,
    pub cdp: Option<CdpBinding>,
    pub show_cursor: bool,
}

/// Latest observed UI snapshot bound to a `state_id` for TOCTOU protection.
#[derive(Debug, Clone)]
pub struct ObservedState {
    pub state_id: String,
    pub window: WindowInfo,
    pub elements: Vec<UiElement>,
    pub last_frame_hash: Option<[u8; 32]>,
}

/// Server-owned session state machine.
/// Enforces:
/// - Always starts in `ControlMode::Independent`
/// - Mode upgrades only via explicit `set_mode_locally` (never from MCP parameters)
/// - Emergency stop locks session until locally cleared
/// - Target `(hwnd, pid, process_creation_time_100ns)` verified on every operation
#[derive(Debug, Clone)]
pub struct SessionState {
    pub session_id: String,
    pub target_identity: WindowIdentity,
    pub mode: ControlMode,
    pub status: SessionStatus,
    pub pause_reason: Option<String>,
    pub cdp: Option<CdpBinding>,
    pub show_cursor: bool,
    pub latest_observation: Option<ObservedState>,
}

impl SessionState {
    pub fn start(config: SessionConfig) -> Result<Self, AcuError> {
        if !config.target_identity.is_valid() {
            return Err(AcuError::new(
                ErrorCode::WindowIdentityMismatch,
                "WindowIdentity requires non-zero hwnd, pid, and process_creation_time_100ns.",
            ));
        }
        if let Some(ref cdp) = config.cdp {
            cdp.validate()?;
        }
        Ok(Self {
            session_id: Uuid::new_v4().to_string(),
            target_identity: config.target_identity,
            mode: ControlMode::Independent,
            status: SessionStatus::Active,
            pause_reason: None,
            cdp: config.cdp,
            show_cursor: config.show_cursor,
            latest_observation: None,
        })
    }

    /// Ensure the session is active (not paused, emergency-stopped, or stopped).
    pub fn ensure_runnable(&self) -> Result<(), AcuError> {
        match self.status {
            SessionStatus::Active => Ok(()),
            SessionStatus::Paused => Err(AcuError::new(
                ErrorCode::SessionPaused,
                format!(
                    "Session is paused ({}). Resume locally via tray/control panel.",
                    self.pause_reason.as_deref().unwrap_or("paused by user")
                ),
            )),
            SessionStatus::EmergencyStopped => Err(AcuError::new(
                ErrorCode::EmergencyStopped,
                "Emergency Stop is active. Clear locally before starting a new session.",
            )),
            SessionStatus::Stopped => Err(AcuError::new(
                ErrorCode::SessionNotFound,
                "Session has already been stopped.",
            )),
        }
    }

    /// Validate that a live inspected `WindowIdentity` still matches the pinned session identity.
    pub fn validate_target_identity(&self, observed: &WindowIdentity) -> Result<(), AcuError> {
        if &self.target_identity != observed {
            return Err(AcuError::new(
                ErrorCode::WindowIdentityMismatch,
                format!(
                    "Target window identity mismatch: pinned (hwnd=0x{:X}, pid={}, ct={}) != observed (hwnd=0x{:X}, pid={}, ct={})",
                    self.target_identity.hwnd,
                    self.target_identity.pid,
                    self.target_identity.process_creation_time_100ns,
                    observed.hwnd,
                    observed.pid,
                    observed.process_creation_time_100ns
                ),
            ));
        }
        Ok(())
    }

    /// Validate that caller's `state_id` matches the latest observation.
    pub fn validate_state_id(&self, expected_state_id: &str) -> Result<&ObservedState, AcuError> {
        let obs = self.latest_observation.as_ref().ok_or_else(|| {
            AcuError::new(
                ErrorCode::StaleState,
                "No observation recorded yet; call `observe` before acting.",
            )
        })?;
        if obs.state_id != expected_state_id {
            return Err(AcuError::new(
                ErrorCode::StaleState,
                format!(
                    "Stale state_id: caller passed '{}', current is '{}'. Call `observe` to refresh.",
                    expected_state_id, obs.state_id
                ),
            ));
        }
        Ok(obs)
    }

    /// Record a freshly observed snapshot and return the new `state_id`.
    pub fn record_observation(
        &mut self,
        window: WindowInfo,
        elements: Vec<UiElement>,
        last_frame_hash: Option<[u8; 32]>,
    ) -> Result<String, AcuError> {
        self.validate_target_identity(&window.identity)?;
        let state_id = Uuid::new_v4().to_string();
        self.latest_observation = Some(ObservedState {
            state_id: state_id.clone(),
            window,
            elements,
            last_frame_hash,
        });
        Ok(state_id)
    }

    /// ONLY called from local tray/control-panel event handler (never from MCP tool parameters).
    pub fn set_mode_locally(&mut self, new_mode: ControlMode) -> Result<(), AcuError> {
        if !new_mode.is_supported_v1() {
            return Err(AcuError::new(
                ErrorCode::UnsupportedInV1,
                "ControlMode::Isolation is not supported in v1.",
            ));
        }
        if self.status == SessionStatus::EmergencyStopped {
            return Err(AcuError::new(
                ErrorCode::EmergencyStopped,
                "Cannot change mode while Emergency Stop is latched.",
            ));
        }
        self.mode = new_mode;
        Ok(())
    }

    pub fn pause(&mut self, reason: impl Into<String>) {
        if self.status == SessionStatus::Active {
            self.status = SessionStatus::Paused;
            self.pause_reason = Some(reason.into());
        }
    }

    pub fn resume_locally(&mut self) -> Result<(), AcuError> {
        match self.status {
            SessionStatus::Paused => {
                self.status = SessionStatus::Active;
                self.pause_reason = None;
                Ok(())
            }
            SessionStatus::EmergencyStopped => Err(AcuError::new(
                ErrorCode::EmergencyStopped,
                "Cannot resume from Emergency Stop without clearing emergency latch locally.",
            )),
            _ => Ok(()),
        }
    }

    pub fn emergency_stop(&mut self, reason: impl Into<String>) {
        self.status = SessionStatus::EmergencyStopped;
        self.mode = ControlMode::Independent;
        self.pause_reason = Some(reason.into());
        self.latest_observation = None;
    }

    pub fn stop_and_wipe(&mut self) {
        self.status = SessionStatus::Stopped;
        self.mode = ControlMode::Independent;
        self.pause_reason = None;
        self.latest_observation = None;
        self.cdp = None;
    }
}

/// Bounded in-memory idempotency ledger keyed by `(session_id, action_id)`.
/// Prevents duplicate execution of retried `act` requests; cleared on `stop_session`.
#[derive(Debug, Clone)]
pub struct IdempotencyStore {
    max_entries: usize,
    order: VecDeque<(String, String)>,
    entries: HashMap<(String, String), ActionResult>,
}

impl Default for IdempotencyStore {
    fn default() -> Self {
        Self::new(512)
    }
}

impl IdempotencyStore {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    pub fn get(&self, session_id: &str, action_id: &str) -> Option<ActionResult> {
        self.entries
            .get(&(session_id.to_string(), action_id.to_string()))
            .map(|r| {
                let mut cloned = r.clone();
                cloned.replayed_from_idempotency_cache = true;
                cloned
            })
    }

    pub fn insert(
        &mut self,
        session_id: impl Into<String>,
        action_id: impl Into<String>,
        result: ActionResult,
    ) {
        let key = (session_id.into(), action_id.into());
        if !self.entries.contains_key(&key) {
            while self.order.len() >= self.max_entries {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, result);
    }

    pub fn clear_session(&mut self, session_id: &str) {
        self.order.retain(|(sid, _)| sid != session_id);
        self.entries.retain(|(sid, _), _| sid != session_id);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{HighImpactKind, OutcomeStatus};

    #[test]
    fn session_lifecycle_identity_and_emergency_stop() {
        let id = WindowIdentity::new(0x1000, 1234, 999_888);
        let mut session = SessionState::start(SessionConfig {
            target_identity: id.clone(),
            cdp: None,
            show_cursor: true,
        })
        .unwrap();

        assert_eq!(session.mode, ControlMode::Independent);
        assert!(session.ensure_runnable().is_ok());

        // Recycled PID with different creation time MUST fail
        let recycled = WindowIdentity::new(0x1000, 1234, 999_889);
        assert_eq!(
            session
                .validate_target_identity(&recycled)
                .unwrap_err()
                .code(),
            ErrorCode::WindowIdentityMismatch
        );

        // Local pause/resume
        session.pause("user clicked");
        assert_eq!(
            session.ensure_runnable().unwrap_err().code(),
            ErrorCode::SessionPaused
        );
        session.resume_locally().unwrap();
        assert!(session.ensure_runnable().is_ok());

        // Local Foreground upgrade then Emergency Stop immediately resets mode to Independent & latches
        session
            .set_mode_locally(ControlMode::ForegroundCollaboration)
            .unwrap();
        assert_eq!(session.mode, ControlMode::ForegroundCollaboration);
        session.emergency_stop("hotkey pressed");
        assert_eq!(session.mode, ControlMode::Independent);
        assert_eq!(
            session.ensure_runnable().unwrap_err().code(),
            ErrorCode::EmergencyStopped
        );
        assert!(session.resume_locally().is_err());
    }

    #[test]
    fn idempotency_store_replays_and_clears_on_stop() {
        let mut store = IdempotencyStore::new(2);
        let res = ActionResult::blocked(
            "a1",
            ErrorCode::RequiresForeground,
            HighImpactKind::None,
            "blocked",
        );
        store.insert("s1", "a1", res);
        let replayed = store.get("s1", "a1").unwrap();
        assert!(replayed.replayed_from_idempotency_cache);
        assert_eq!(replayed.status, OutcomeStatus::Blocked);

        store.clear_session("s1");
        assert!(store.is_empty());
    }

    #[test]
    fn cdp_binding_rejects_remote_hosts() {
        let remote = CdpBinding {
            ws_url: "ws://192.168.1.50:9222/devtools/browser/abc".into(),
            target_id: "t1".into(),
        };
        assert_eq!(
            remote.validate().unwrap_err().code(),
            ErrorCode::CdpNotAuthorized
        );

        let local = CdpBinding {
            ws_url: "ws://127.0.0.1:9222/devtools/browser/abc".into(),
            target_id: "t1".into(),
        };
        assert!(local.validate().is_ok());
    }
}
