//! Dedicated COM MTA (`COINIT_MULTITHREADED`) UIA Worker Thread with bounded timeouts,
//! `IsHungAppWindow` pre-checks, `IUIAutomation2` connection/transaction timeouts,
//! and automatic worker respawn if a third-party UIA provider ever hangs.

use crate::uia_patterns::{execute_pattern_on_element, extract_ui_element, read_runtime_id};
use crate::window_enum::{u64_to_hwnd, verify_window_identity};
use acu_core::{ActionKind, AcuError, ErrorCode, UiElement, WindowIdentity};
use std::collections::VecDeque;
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::Duration;
use tokio::sync::oneshot;
use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement,
};
use windows::Win32::UI::WindowsAndMessaging::IsHungAppWindow;

const MAX_UIA_ELEMENTS: usize = 400;
const UIA_CONNECTION_TIMEOUT_MS: u32 = 1500;
const UIA_TRANSACTION_TIMEOUT_MS: u32 = 4000;
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_millis(6000);

enum UiaCommand {
    InspectTree {
        hwnd: u64,
        max_depth: usize,
        reply: oneshot::Sender<Result<Vec<UiElement>, AcuError>>,
    },
    ExecuteAction {
        hwnd: u64,
        element: Box<UiElement>,
        action: Box<ActionKind>,
        reply: oneshot::Sender<Result<String, AcuError>>,
    },
    Shutdown,
}

/// Manages a restartable dedicated COM MTA UIA worker thread.
pub struct UiaWorkerPool {
    tx: Mutex<Option<mpsc::Sender<UiaCommand>>>,
    rpc_timeout: Duration,
}

impl Default for UiaWorkerPool {
    fn default() -> Self {
        Self::new(DEFAULT_RPC_TIMEOUT)
    }
}

impl UiaWorkerPool {
    pub fn new(rpc_timeout: Duration) -> Self {
        let sender = spawn_uia_mta_worker().ok();
        Self {
            tx: Mutex::new(sender),
            rpc_timeout,
        }
    }

    fn get_or_spawn_sender(&self) -> Result<mpsc::Sender<UiaCommand>, AcuError> {
        let mut guard = self
            .tx
            .lock()
            .map_err(|_| AcuError::new(ErrorCode::InternalError, "UIA worker mutex poisoned"))?;
        if let Some(ref tx) = *guard {
            return Ok(tx.clone());
        }
        let fresh = spawn_uia_mta_worker()?;
        *guard = Some(fresh.clone());
        Ok(fresh)
    }

    /// Abandon a hung worker thread (never blocks on its join) and immediately respawn a fresh one.
    fn respawn_worker(&self) {
        if let Ok(mut guard) = self.tx.lock() {
            // Dropping the old sender lets the hung thread exit whenever COM eventually unblocks.
            *guard = spawn_uia_mta_worker().ok();
        }
    }

    /// Inspect UIA subtree for `identity` on the dedicated COM MTA worker thread.
    pub async fn inspect_tree(
        &self,
        identity: &WindowIdentity,
        max_depth: usize,
    ) -> Result<Vec<UiElement>, AcuError> {
        verify_window_identity(identity)?;
        let hwnd = u64_to_hwnd(identity.hwnd);
        if unsafe { IsHungAppWindow(hwnd).as_bool() } {
            return Err(AcuError::new(
                ErrorCode::UiaTimeout,
                format!(
                    "Target window 0x{:X} is unresponsive (IsHungAppWindow)",
                    identity.hwnd
                ),
            ));
        }

        let (reply_tx, reply_rx) = oneshot::channel();
        let cmd = UiaCommand::InspectTree {
            hwnd: identity.hwnd,
            max_depth: max_depth.clamp(1, 12),
            reply: reply_tx,
        };

        let tx = self.get_or_spawn_sender()?;
        if tx.send(cmd).is_err() {
            self.respawn_worker();
            return Err(AcuError::new(
                ErrorCode::UiaTimeout,
                "UIA worker channel disconnected; respawned worker",
            ));
        }

        match tokio::time::timeout(self.rpc_timeout, reply_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                self.respawn_worker();
                Err(AcuError::new(
                    ErrorCode::UiaTimeout,
                    "UIA worker dropped response; respawned worker",
                ))
            }
            Err(_) => {
                tracing::warn!(
                    hwnd = format_args!("0x{:X}", identity.hwnd),
                    timeout_ms = self.rpc_timeout.as_millis() as u64,
                    "UIA inspect_tree timed out; abandoning hung COM MTA thread and respawning"
                );
                self.respawn_worker();
                Err(AcuError::new(
                    ErrorCode::UiaTimeout,
                    "UIA inspection timed out; worker thread respawned",
                ))
            }
        }
    }

    /// Execute a verified non-focus-stealing UIA pattern on the dedicated COM MTA worker thread.
    pub async fn execute_action(
        &self,
        identity: &WindowIdentity,
        element: &UiElement,
        action: &ActionKind,
    ) -> Result<String, AcuError> {
        verify_window_identity(identity)?;
        if element.is_password {
            return Err(AcuError::new(
                ErrorCode::PasswordFieldBlocked,
                "Refused to execute UIA action on a password element",
            ));
        }
        let hwnd = u64_to_hwnd(identity.hwnd);
        if unsafe { IsHungAppWindow(hwnd).as_bool() } {
            return Err(AcuError::new(
                ErrorCode::UiaTimeout,
                format!(
                    "Target window 0x{:X} is unresponsive (IsHungAppWindow)",
                    identity.hwnd
                ),
            ));
        }

        let (reply_tx, reply_rx) = oneshot::channel();
        let cmd = UiaCommand::ExecuteAction {
            hwnd: identity.hwnd,
            element: Box::new(element.clone()),
            action: Box::new(action.clone()),
            reply: reply_tx,
        };

        let tx = self.get_or_spawn_sender()?;
        if tx.send(cmd).is_err() {
            self.respawn_worker();
            return Err(AcuError::new(
                ErrorCode::UiaTimeout,
                "UIA worker channel disconnected; respawned worker",
            ));
        }

        match tokio::time::timeout(self.rpc_timeout, reply_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                self.respawn_worker();
                Err(AcuError::new(
                    ErrorCode::UiaTimeout,
                    "UIA worker dropped response; respawned worker",
                ))
            }
            Err(_) => {
                tracing::warn!(
                    hwnd = format_args!("0x{:X}", identity.hwnd),
                    "UIA execute_action timed out; abandoning hung COM MTA thread and respawning"
                );
                self.respawn_worker();
                Err(AcuError::new(
                    ErrorCode::UiaTimeout,
                    "UIA pattern execution timed out; worker thread respawned",
                ))
            }
        }
    }
}

impl Drop for UiaWorkerPool {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(UiaCommand::Shutdown);
            }
        }
    }
}

fn spawn_uia_mta_worker() -> Result<mpsc::Sender<UiaCommand>, AcuError> {
    let (tx, rx) = mpsc::channel::<UiaCommand>();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    thread::Builder::new()
        .name("acu-uia-mta".into())
        .spawn(move || unsafe {
            // Dedicated windowless COM MTA thread (COINIT_MULTITHREADED).
            let co_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let should_uninit = co_hr.is_ok();

            let automation_res: windows::core::Result<IUIAutomation> =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                    .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER));

            let automation = match automation_res {
                Ok(a) => a,
                Err(e) => {
                    let _ = init_tx.send(Err(format!("Failed to create IUIAutomation: {e}")));
                    if should_uninit {
                        CoUninitialize();
                    }
                    return;
                }
            };

            // Configure IUIAutomation2 connection and transaction timeouts to avoid hangs.
            if let Ok(uia2) = automation.cast::<IUIAutomation2>() {
                let _ = uia2.SetConnectionTimeout(UIA_CONNECTION_TIMEOUT_MS);
                let _ = uia2.SetTransactionTimeout(UIA_TRANSACTION_TIMEOUT_MS);
            }

            let _ = init_tx.send(Ok(()));

            while let Ok(cmd) = rx.recv() {
                match cmd {
                    UiaCommand::InspectTree {
                        hwnd,
                        max_depth,
                        reply,
                    } => {
                        let res = inspect_tree_on_mta(&automation, u64_to_hwnd(hwnd), max_depth);
                        let _ = reply.send(res);
                    }
                    UiaCommand::ExecuteAction {
                        hwnd,
                        element,
                        action,
                        reply,
                    } => {
                        let res = execute_action_on_mta(
                            &automation,
                            u64_to_hwnd(hwnd),
                            &element,
                            &action,
                        );
                        let _ = reply.send(res);
                    }
                    UiaCommand::Shutdown => break,
                }
            }

            drop(automation);
            if should_uninit {
                CoUninitialize();
            }
        })
        .map_err(|e| {
            AcuError::new(
                ErrorCode::InternalError,
                format!("Failed to spawn COM MTA UIA thread: {e}"),
            )
        })?;

    match init_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => Ok(tx),
        Ok(Err(msg)) => Err(AcuError::new(ErrorCode::InternalError, msg)),
        Err(_) => Err(AcuError::new(
            ErrorCode::UiaTimeout,
            "Timed out initializing COM MTA UIA worker thread",
        )),
    }
}

unsafe fn inspect_tree_on_mta(
    automation: &IUIAutomation,
    hwnd: HWND,
    max_depth: usize,
) -> Result<Vec<UiElement>, AcuError> {
    if IsHungAppWindow(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UiaTimeout,
            "Target window became unresponsive before UIA tree walk",
        ));
    }

    let root = automation.ElementFromHandle(hwnd).map_err(|e| {
        AcuError::new(
            ErrorCode::WindowNotFound,
            format!("IUIAutomation::ElementFromHandle failed: {e}"),
        )
    })?;

    let walker = automation.ControlViewWalker().map_err(|e| {
        AcuError::new(
            ErrorCode::InternalError,
            format!("ControlViewWalker failed: {e}"),
        )
    })?;

    let mut elements = Vec::new();
    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root, 0));
    let mut next_som_id = 1u32;

    while let Some((cur, depth)) = queue.pop_front() {
        if elements.len() >= MAX_UIA_ELEMENTS {
            break;
        }
        let ui_el = extract_ui_element(&cur, elements.len(), &mut next_som_id);
        elements.push(ui_el);

        if depth < max_depth {
            if let Ok(mut child) = walker.GetFirstChildElement(&cur) {
                loop {
                    queue.push_back((child.clone(), depth + 1));
                    if elements.len() + queue.len() >= MAX_UIA_ELEMENTS * 2 {
                        break;
                    }
                    match walker.GetNextSiblingElement(&child) {
                        Ok(next) => child = next,
                        Err(_) => break,
                    }
                }
            }
        }
    }

    Ok(elements)
}

unsafe fn execute_action_on_mta(
    automation: &IUIAutomation,
    hwnd: HWND,
    target: &UiElement,
    action: &ActionKind,
) -> Result<String, AcuError> {
    if IsHungAppWindow(hwnd).as_bool() {
        return Err(AcuError::new(
            ErrorCode::UiaTimeout,
            "Target window became unresponsive before UIA pattern execution",
        ));
    }

    let root = automation.ElementFromHandle(hwnd).map_err(|e| {
        AcuError::new(
            ErrorCode::WindowNotFound,
            format!("IUIAutomation::ElementFromHandle failed: {e}"),
        )
    })?;

    let live_el = resolve_live_uia_element(automation, &root, target).ok_or_else(|| {
        AcuError::new(
            ErrorCode::ElementNotFound,
            format!(
                "Could not re-locate live UIA element '{}' (role={:?}, automation_id={:?})",
                target.name, target.role, target.automation_id
            ),
        )
    })?;

    execute_pattern_on_element(automation, &live_el, action)
}

/// Re-locate a live `IUIAutomationElement` inside `root` by exact `RuntimeId` first,
/// falling back to `(AutomationId, ControlType, Name, bounds proximity)`.
unsafe fn resolve_live_uia_element(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
    target: &UiElement,
) -> Option<IUIAutomationElement> {
    let walker = automation.ControlViewWalker().ok()?;
    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root.clone(), 0));

    let mut visited = 0usize;
    let mut best_fallback: Option<(i64, IUIAutomationElement)> = None;
    let target_center = target.bounds.center();

    while let Some((cur, depth)) = queue.pop_front() {
        if visited >= MAX_UIA_ELEMENTS * 2 {
            break;
        }
        visited += 1;

        // 1. Exact RuntimeId match (strongest, unambiguous identity).
        if let Some(ref want_rid) = target.uia_runtime_id {
            if let Some(cur_rid) = read_runtime_id(&cur) {
                if &cur_rid == want_rid {
                    return Some(cur);
                }
            }
        }

        // 2. Fallback scoring by AutomationId + ControlType + Name + center distance.
        let cur_role = cur
            .CurrentControlType()
            .map(crate::uia_patterns::map_control_type)
            .unwrap_or(acu_core::UiRole::Unknown);
        if cur_role == target.role {
            let mut score: i64 = 0;
            let cur_auto = cur
                .CurrentAutomationId()
                .ok()
                .map(|b| crate::uia_patterns::bstr_to_string(&b));
            let cur_name = cur
                .CurrentName()
                .ok()
                .map(|b| crate::uia_patterns::bstr_to_string(&b))
                .unwrap_or_default();

            let auto_matches = matches!(
                (&target.automation_id, &cur_auto),
                (Some(w), Some(c)) if !w.is_empty() && w == c
            );
            let name_matches = !target.name.is_empty() && cur_name == target.name;

            if auto_matches {
                score += 1000;
            }
            if name_matches {
                score += 500;
            }

            if auto_matches || name_matches {
                if let Ok(r) = cur.CurrentBoundingRectangle() {
                    let phys = acu_core::PhysicalRect::new(r.left, r.top, r.right, r.bottom);
                    let dist = phys.center().manhattan_distance(target_center);
                    score -= dist.min(400);
                }
                match &best_fallback {
                    Some((best_score, _)) if score <= *best_score => {}
                    _ => best_fallback = Some((score, cur.clone())),
                }
            }
        }

        if depth < 10 {
            if let Ok(mut child) = walker.GetFirstChildElement(&cur) {
                loop {
                    queue.push_back((child.clone(), depth + 1));
                    match walker.GetNextSiblingElement(&child) {
                        Ok(next) => child = next,
                        Err(_) => break,
                    }
                }
            }
        }
    }

    best_fallback.map(|(_, el)| el)
}
