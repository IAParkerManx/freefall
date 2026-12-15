//! UI Automation on the bound target's windows only: one cache request per
//! top-level window, mapped through `uia::to_ax`, and actions through UIA
//! patterns (Invoke, Toggle, SelectionItem, ExpandCollapse, Value, focus),
//! never the pointer.

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::*;
use windows::core::{BSTR, Interface};

use freefall_client_core::backend::{Accessibility, AxAction};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;

use super::proc;
use crate::image;
use crate::uia::{self, UiaElement};

/// Elements read per tree, at most: big web pages hold tens of thousands.
const MAX_NODES: usize = 4000;
const MAX_DEPTH: usize = 40;

pub struct UiaBackend {
    automation: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// The last tree's nodes with their live UIA elements, to act on the one
    /// the brain picked after the core re-read and matched it.
    last: Vec<(AxNode, IUIAutomationElement)>,
}

fn s(b: windows::core::Result<BSTR>) -> String {
    b.map(|b| b.to_string()).unwrap_or_default()
}

impl UiaBackend {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("UI Automation: {e}"))?;
            let cache = automation.CreateCacheRequest().map_err(|e| e.to_string())?;
            for p in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_HelpTextPropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_ProcessIdPropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_ValueValuePropertyId,
            ] {
                cache.AddProperty(p).map_err(|e| e.to_string())?;
            }
            cache.AddPattern(UIA_ValuePatternId).map_err(|e| e.to_string())?;
            cache.SetTreeScope(TreeScope_Subtree).map_err(|e| e.to_string())?;
            cache.SetTreeFilter(&automation.ControlViewCondition().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            Ok(UiaBackend { automation, cache, last: Vec::new() })
        }
    }

    /// Read one cached element and its cached children. Password fields keep
    /// no value and no children; `to_ax` and the core drop them entirely.
    fn read(
        &self,
        el: &IUIAutomationElement,
        depth: usize,
        count: &mut usize,
        map: &dyn Fn([f64; 4]) -> [i64; 4],
        out: &mut Vec<IUIAutomationElement>,
    ) -> UiaElement {
        *count += 1;
        out.push(el.clone());
        unsafe {
            let is_password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
            let r = el.CachedBoundingRectangle().unwrap_or_default();
            let rect = map([r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64]);
            let value = if is_password {
                None
            } else {
                el.GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|v| v.CachedValue())
                    .ok()
                    .map(|b| b.to_string())
                    .filter(|v| !v.is_empty())
            };
            let mut children = Vec::new();
            if !is_password
                && depth < MAX_DEPTH
                && let Ok(kids) = el.GetCachedChildren()
            {
                let n = kids.Length().unwrap_or(0);
                for i in 0..n {
                    if *count >= MAX_NODES {
                        break;
                    }
                    if let Ok(kid) = kids.GetElement(i) {
                        children.push(self.read(&kid, depth + 1, count, map, out));
                    }
                }
            }
            UiaElement {
                control_type: el.CachedControlType().map(|c| c.0).unwrap_or(0),
                name: s(el.CachedName()),
                automation_id: s(el.CachedAutomationId()),
                help_text: s(el.CachedHelpText()),
                value,
                is_enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: el.CachedProcessId().unwrap_or(0) as u32,
                rect,
                children,
            }
        }
    }

    /// The live element behind a table entry, checked to still be the
    /// target's and not a password field.
    fn live(&self, target: TargetBinding, element: &AxElement) -> Result<IUIAutomationElement, String> {
        let el = self.last.iter().find(|(n, _)| uia::same_element(n, element)).map(|(_, e)| e.clone()).ok_or("stale_target")?;
        unsafe {
            let pid = el.CurrentProcessId().map_err(|_| "stale_target")? as u32;
            if pid != target.pid || proc::start_time(pid) != Some(target.start_time) {
                return Err("stale_target".into());
            }
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                return Err("bad_command: password fields are never typed into or read".into());
            }
        }
        Ok(el)
    }
}

fn pattern<T: Interface>(el: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Option<T> {
    unsafe { el.GetCurrentPatternAs::<T>(id).ok() }
}

impl Accessibility for UiaBackend {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        if proc::start_time(target.pid) != Some(target.start_time) {
            return Err("target exited".into());
        }
        let map = |r: [f64; 4]| image::to_image_rect(r, region, frame);
        let start = |pid: u32| proc::start_time(pid);
        let mut roots = Vec::new();
        let mut last = Vec::new();
        let mut count = 0usize;
        for w in proc::top_windows().iter().filter(|w| w.on_screen && w.pid == target.pid) {
            if count >= MAX_NODES {
                break;
            }
            let Ok(root) = (unsafe { self.automation.ElementFromHandleBuildCache(w.hwnd, &self.cache) }) else { continue };
            let mut els = Vec::new();
            let tree = self.read(&root, 0, &mut count, &map, &mut els);
            // Pair every node with its element in the same pre-order walk.
            let node = uia::to_ax(&tree, &start);
            fn flatten(n: &AxNode, out: &mut Vec<AxNode>) {
                out.push(n.clone());
                for c in &n.children {
                    flatten(c, out);
                }
            }
            let mut flat = Vec::new();
            flatten(&node, &mut flat);
            last.extend(flat.into_iter().zip(els).filter(|(n, _)| !n.secure));
            roots.push(node);
        }
        self.last = last;
        Ok(roots)
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let el = self.live(target, element)?;
        unsafe {
            match action {
                AxAction::Focus => {
                    el.SetFocus().map_err(|e| format!("focus failed: {e}"))?;
                    Ok("ax-focus")
                }
                AxAction::Press => {
                    if let Some(p) = pattern::<IUIAutomationInvokePattern>(&el, UIA_InvokePatternId) {
                        p.Invoke().map_err(|e| format!("invoke failed: {e}"))?;
                    } else if let Some(p) = pattern::<IUIAutomationTogglePattern>(&el, UIA_TogglePatternId) {
                        p.Toggle().map_err(|e| format!("toggle failed: {e}"))?;
                    } else if let Some(p) = pattern::<IUIAutomationSelectionItemPattern>(&el, UIA_SelectionItemPatternId) {
                        p.Select().map_err(|e| format!("select failed: {e}"))?;
                    } else if let Some(p) = pattern::<IUIAutomationExpandCollapsePattern>(&el, UIA_ExpandCollapsePatternId) {
                        let state = p.CurrentExpandCollapseState().unwrap_or(ExpandCollapseState_Collapsed);
                        if state == ExpandCollapseState_Expanded { p.Collapse() } else { p.Expand() }
                            .map_err(|e| format!("expand failed: {e}"))?;
                    } else if let Some(p) = pattern::<IUIAutomationLegacyIAccessiblePattern>(&el, UIA_LegacyIAccessiblePatternId) {
                        p.DoDefaultAction().map_err(|e| format!("default action failed: {e}"))?;
                    } else {
                        return Err("bad_command: this element cannot be pressed without the pointer".into());
                    }
                    Ok("ax-press")
                }
                AxAction::Insert(text) => {
                    let p = pattern::<IUIAutomationValuePattern>(&el, UIA_ValuePatternId)
                        .ok_or("bad_command: this element takes no text without the keyboard")?;
                    if p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true) {
                        return Err("element_disabled".into());
                    }
                    // Like typing at the end: what is there stays, the text is added.
                    let before = p.CurrentValue().map(|b| b.to_string()).unwrap_or_default();
                    let _ = el.SetFocus();
                    p.SetValue(&BSTR::from(format!("{before}{text}"))).map_err(|e| format!("set value failed: {e}"))?;
                    Ok("ax-value")
                }
            }
        }
    }
}
