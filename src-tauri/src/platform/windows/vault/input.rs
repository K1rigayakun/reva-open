//! REVA-owned password dialog. The webview selects a provider, never receives input.
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    DialogBoxIndirectParamW, EndDialog, GetDlgItemTextW, WM_CLOSE, WM_COMMAND, WM_INITDIALOG,
};

const INPUT_ID: i32 = 101;
const MAX: usize = 2048;
const INVALID: &str = "Kunci harus 12–2.048 karakter tanpa spasi atau baris baru.";

pub struct Secret(Vec<u8>);

impl Secret {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

thread_local! {
    static SUBMISSION: RefCell<Option<Secret>> = const { RefCell::new(None) };
}

fn read(dialog: HWND) -> Option<Secret> {
    // Read one extra code unit so a long paste cannot become a truncated key.
    let mut buf = [0_u16; MAX + 2];
    // SAFETY: The callback owns this live HWND. The binding supplies the buffer length.
    let n = unsafe { GetDlgItemTextW(dialog, INPUT_ID, &mut buf) };
    let accepted = usize::try_from(n)
        .ok()
        .and_then(|count| buf.get(..count))
        .filter(|s| (12..=MAX).contains(&s.len()) && s.iter().all(|v| (33..=126).contains(v)))
        .map(|s| Secret(s.iter().filter_map(|&v| u8::try_from(v).ok()).collect()));
    buf.fill(0);
    std::hint::black_box(&mut buf);
    accepted
}

unsafe extern "system" fn handler(dialog: HWND, msg: u32, wparam: WPARAM, _: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        return 1;
    }
    let command = wparam.0 & 0xffff;
    let result = if msg == WM_COMMAND && command == 1 {
        read(dialog).map_or(3, |key| {
            SUBMISSION.with(|slot| slot.replace(Some(key)));
            1
        })
    } else if msg == WM_CLOSE || (msg == WM_COMMAND && command == 2) {
        2
    } else {
        return 0;
    };
    // SAFETY: Only handle the dialog currently dispatching this message.
    let _ = unsafe { EndDialog(dialog, result) };
    1
}

// Standard DLGTEMPLATE, encoded into DWORD-aligned storage. Only static text enters it.
struct Template(Vec<u16>);
impl Template {
    fn text(&mut self, s: &str) {
        self.0.extend(s.encode_utf16().chain(Some(0)));
    }

    fn item(&mut self, style: [u16; 2], rect: [u16; 4], id: u16, class: u16, label: &str) {
        if self.0.len() % 2 != 0 {
            self.0.push(0);
        }
        self.0.extend(style);
        self.0.extend([0, 0]);
        self.0.extend(rect);
        self.0.extend([id, 0xffff, class]);
        self.text(label);
        self.0.push(0);
    }

    fn build(provider: &str) -> Vec<u32> {
        // WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_SETFONT | DS_CENTER
        let mut dialog = Self(vec![0x08c0, 0x80c8, 0, 0, 4, 0, 0, 300, 112, 0, 0]);
        dialog.text(&format!("REVA · Kunci API {provider}"));
        dialog.0.push(10);
        dialog.text("Segoe UI");
        dialog.item([0, 0x5000], [12, 10, 276, 27], 100, 0x82,
            "Tempel kunci baru. Kunci yang tersimpan tidak ditampilkan. Periksa nama penyedia sebelum melanjutkan.");
        // Native, initially empty, single-line ES_PASSWORD | ES_AUTOHSCROLL.
        dialog.item([0x00a0, 0x5081], [12, 41, 276, 20], 101, 0x81, "");
        dialog.item([0, 0x5001], [151, 77, 64, 23], 2, 0x80, "Batal");
        dialog.item([1, 0x5001], [221, 77, 67, 23], 1, 0x80, "Lanjut");
        dialog.0.push(0);
        dialog
            .0
            .chunks_exact(2)
            .filter_map(|pair| {
                let [lo, hi] = pair else { return None };
                Some(u32::from(*lo) | (u32::from(*hi) << 16))
            })
            .collect()
    }
}

pub fn ask(parent: HWND, provider: &str) -> Result<Secret, &'static str> {
    let template = Template::build(provider);
    SUBMISSION.with(RefCell::take);
    // SAFETY: The immutable template and its aligned control entries remain alive for
    // the synchronous modal loop. No secret, process pointer or JS payload is passed.
    let code = unsafe {
        DialogBoxIndirectParamW(
            None,
            template.as_ptr().cast(),
            Some(parent),
            Some(handler),
            LPARAM(0),
        )
    };
    let submitted = SUBMISSION.with(RefCell::take);
    match code {
        1 => submitted.ok_or(INVALID),
        2 => Err("Dibatalkan. Kunci tidak diubah."),
        3 => Err(INVALID),
        _ => Err("Kolom rahasia Windows tidak dapat dibuka."),
    }
}
