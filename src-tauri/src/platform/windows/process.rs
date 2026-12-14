//! Passive process inventory: executable file names and process ids from one Toolhelp
//! snapshot.
//!
//! This is the only code that looks at other processes, and it reads their names and ids
//! only. It never takes a handle to a process, so it cannot read or write another process's
//! memory, list its modules or change it.

use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_FILES};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// Executable file names of the running processes. `None` when the list could not be read;
/// an empty list counts as unreadable, because a running system always has processes.
pub fn executable_names() -> Option<Vec<String>> {
    processes().map(|list| list.into_iter().map(|(_, name)| name).collect())
}

/// Process ids with their executable file names, from the same snapshot walk and with the
/// same "unreadable" rule. The window adapter uses it to name the owner of a window (F-06).
pub fn processes() -> Option<Vec<(u32, String)>> {
    let mut ids = Vec::with_capacity(256);
    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).ok()?,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: the call takes no pointers. The snapshot handle it returns is owned by this
    // function and closed below on every path.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    let mut first = true;
    let names = read_inventory(
        || {
            let read = if std::mem::take(&mut first) {
                // SAFETY: live snapshot and correctly sized writable entry.
                unsafe { Process32FirstW(snapshot, &raw mut entry) }
            } else {
                // SAFETY: same live handle and entry as the first call.
                unsafe { Process32NextW(snapshot, &raw mut entry) }
            };
            read?;
            ids.push(entry.th32ProcessID);
            let name = &entry.szExeFile;
            let length = name
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(name.len());
            Ok(String::from_utf16_lossy(
                name.get(..length).unwrap_or_default(),
            ))
        },
        // SAFETY: owned snapshot; read_inventory calls close once on success and failure.
        || unsafe { CloseHandle(snapshot) }.is_ok(),
    )?;
    // A complete walk yields one id per name; anything else is not a usable inventory.
    (ids.len() == names.len()).then(|| ids.into_iter().zip(names).collect())
}

/// Shared walk/close path for native enumeration and deterministic error injection.
fn read_inventory(
    mut next: impl FnMut() -> windows::core::Result<String>,
    close: impl FnOnce() -> bool,
) -> Option<Vec<String>> {
    let mut names = Vec::with_capacity(256);
    let complete = loop {
        match next() {
            Ok(name) if !name.is_empty() => names.push(name),
            Err(error) => break error.code() == ERROR_NO_MORE_FILES.to_hresult(),
            Ok(_) => break false,
        }
    };
    let closed = close();
    (complete && closed && !names.is_empty()).then_some(names)
}

#[cfg(test)]
mod tests;
