//! Measure top-edge control bounds off the microphone and UI threads. Never request
//! titles, URLs, document text or values. Keep only the overlap result.
use std::{
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, RECT},
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::{
        Accessibility::{
            CUIAutomation, IUIAutomation, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
            UIA_ComboBoxControlTypeId, UIA_EditControlTypeId, UIA_HyperlinkControlTypeId,
            UIA_MenuItemControlTypeId, UIA_RadioButtonControlTypeId, UIA_TabItemControlTypeId,
        },
        WindowsAndMessaging::{
            GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
        },
    },
};

#[derive(Clone, Copy)]
struct Probe {
    center: i32,
    top: i32,
    radius: i32,
    height: i32,
}

pub(super) struct Tabs {
    tx: SyncSender<Probe>,
    covered: Arc<AtomicI32>,
    next: Instant,
}

impl Tabs {
    pub(super) fn new() -> Self {
        let (tx, rx) = sync_channel::<Probe>(0);
        let covered = Arc::new(AtomicI32::new(0));
        let output = covered.clone();
        let _worker = thread::Builder::new()
            .name("reva-tab-bounds".into())
            .spawn(move || {
                // SAFETY: initialize a private MTA thread, balance on the same thread
                // after all automation objects have gone out of scope.
                if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                    return;
                }
                {
                    // SAFETY: CUIAutomation implements IUIAutomation. No aggregation.
                    let client: windows::core::Result<IUIAutomation> =
                        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) };
                    for probe in rx {
                        if let Some(value) = probe.inspect(client.as_ref().ok()) {
                            output.store(value, Ordering::Relaxed);
                        }
                    }
                }
                // SAFETY: the matching initialization above succeeded.
                unsafe { CoUninitialize() };
            });
        Self {
            tx,
            covered,
            next: Instant::now(),
        }
    }

    pub(super) fn sample(&mut self, center: i32, top: i32, radius: i32, height: i32) -> i32 {
        if Instant::now() >= self.next {
            self.next = Instant::now() + Duration::from_millis(600);
            let _ = self.tx.try_send(Probe {
                center,
                top,
                radius,
                height,
            });
        }
        self.covered.load(Ordering::Relaxed)
    }
}

impl Probe {
    const fn intersects(self, r: RECT) -> bool {
        r.left < self.center.saturating_add(self.radius)
            && r.right > self.center.saturating_sub(self.radius)
            && r.top < self.top.saturating_add(self.height)
            && r.bottom > self.top
    }
    fn inspect(self, client: Option<&IUIAutomation>) -> Option<i32> {
        let mut bounds = RECT::default();
        let mut class = [0u16; 96];
        let mut pid = 0;
        // SAFETY: use only a borrowed foreground HWND and bounded local buffers.
        let (window, n) = unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_invalid() || GetWindowRect(hwnd, &raw mut bounds).is_err() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
            (hwnd, GetClassNameW(hwnd, &mut class))
        };
        if pid == std::process::id() {
            return None;
        }
        let name = String::from_utf16_lossy(class.get(..usize::try_from(n).ok()?)?);
        if !self.intersects(bounds)
            || matches!(name.as_str(), "WorkerW" | "Progman" | "Shell_TrayWnd")
        {
            return Some(0);
        }
        let fallback = if matches!(name.as_str(), "Chrome_WidgetWin_1" | "MozillaWindowClass")
            && bounds.top >= self.top.saturating_sub(self.height)
        {
            self.height
        } else {
            0
        };
        let overlap = client
            .and_then(|c| self.tab_hit(c, window))
            .unwrap_or(fallback);
        // SAFETY: the old foreground window may have changed during the query.
        (unsafe { GetForegroundWindow() } == window).then_some(overlap)
    }

    #[allow(non_upper_case_globals)]
    fn tab_hit(self, client: &IUIAutomation, window: HWND) -> Option<i32> {
        // SAFETY: all COM calls stay on the creating MTA. The walker and its
        // elements are owned references and a stale browser is a normal error.
        unsafe {
            let walker = client.RawViewWalker().ok()?;
            let root = client.ElementFromHandle(window).ok()?;
            let mut todo = vec![walker.GetFirstChildElement(&root).ok()?];
            let mut seen = false;
            let mut hit = 0;
            let mut obstacles = Vec::new();
            let end = self.top.saturating_add(self.height.saturating_mul(4));
            for _ in 0..160 {
                let Some(node) = todo.pop() else { break };
                if let Ok(next) = walker.GetNextSiblingElement(&node) {
                    todo.push(next);
                }
                let kind = node.CurrentControlType().ok()?;
                let rect = node.CurrentBoundingRectangle().ok()?;
                if rect.bottom > rect.top && (rect.top >= end || rect.bottom <= self.top) {
                    continue;
                }
                if matches!(
                    kind,
                    UIA_TabItemControlTypeId
                        | UIA_EditControlTypeId
                        | UIA_ButtonControlTypeId
                        | UIA_ComboBoxControlTypeId
                        | UIA_HyperlinkControlTypeId
                        | UIA_MenuItemControlTypeId
                        | UIA_CheckBoxControlTypeId
                        | UIA_RadioButtonControlTypeId
                ) {
                    if !node.CurrentIsOffscreen().ok()?.as_bool()
                        && rect.right > rect.left
                        && rect.bottom.saturating_sub(rect.top) <= self.height.saturating_mul(3)
                    {
                        seen |= kind == UIA_TabItemControlTypeId;
                        if self.intersects(rect) {
                            hit = hit.max(rect.bottom.saturating_sub(self.top));
                        }
                        if rect.left < self.center.saturating_add(self.radius * 3)
                            && rect.right > self.center.saturating_sub(self.radius * 3)
                        {
                            obstacles.push((
                                rect.top.saturating_sub(self.top),
                                rect.bottom.saturating_sub(self.top),
                            ));
                        }
                    }
                    continue;
                }
                if let Ok(first) = walker.GetFirstChildElement(&node) {
                    todo.push(first);
                }
            }
            if hit == 0 {
                return seen.then_some(0);
            }
            obstacles.sort_unstable();
            for (a, b) in obstacles {
                if a < hit.saturating_add(self.height * 3 / 2) {
                    hit = hit.max(b);
                }
            }
            Some(hit.min(self.height * 4))
        }
    }
}
