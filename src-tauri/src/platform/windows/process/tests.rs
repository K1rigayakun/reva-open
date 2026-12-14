//! SAFE-001: the process inventory is name-only, statically and on this host.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context as _, ensure};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

use super::executable_names;

fn injected_inventory(
    items: Vec<windows::core::Result<String>>,
    close_ok: bool,
) -> (Option<Vec<String>>, usize) {
    let mut items = items.into_iter();
    let mut closed = 0;
    let result = super::read_inventory(
        || {
            items
                .next()
                .unwrap_or_else(|| Err(windows::Win32::Foundation::ERROR_NO_MORE_FILES.into()))
        },
        || {
            closed += 1;
            close_ok
        },
    );
    (result, closed)
}

#[test]
fn r1_b5_normal_eof_returns_complete_names_and_closes() -> anyhow::Result<()> {
    let (names, closed) = injected_inventory(
        vec![Ok("explorer.exe".to_owned()), Ok("probe.exe".to_owned())],
        true,
    );
    ensure!(names == Some(vec!["explorer.exe".to_owned(), "probe.exe".to_owned()]) && closed == 1);
    Ok(())
}

#[test]
fn r1_b5_first_read_failure_is_unavailable_and_closes() -> anyhow::Result<()> {
    let (names, closed) = injected_inventory(
        vec![Err(windows::Win32::Foundation::ERROR_ACCESS_DENIED.into())],
        true,
    );
    ensure!(names.is_none() && closed == 1);
    Ok(())
}

#[test]
fn r1_b5_partial_read_failure_discards_names_and_closes() -> anyhow::Result<()> {
    let (names, closed) = injected_inventory(
        vec![
            Ok("explorer.exe".to_owned()),
            Err(windows::Win32::Foundation::ERROR_ACCESS_DENIED.into()),
        ],
        true,
    );
    ensure!(names.is_none() && closed == 1);
    Ok(())
}

#[test]
fn r1_b5_empty_inventory_or_close_failure_is_unavailable() -> anyhow::Result<()> {
    for (items, close_ok) in [(vec![], true), (vec![Ok("explorer.exe".to_owned())], false)] {
        let (names, closed) = injected_inventory(items, close_ok);
        ensure!(names.is_none() && closed == 1);
    }
    Ok(())
}

/// Win32 entry points for opening, reading, writing or hooking another process. None may
/// appear anywhere in production source. A later slice that needs one of them for a
/// confirmed, non-game target must narrow this list to the detection modules, not drop it.
const FORBIDDEN: &[&str] = &[
    "OpenProcess",
    "ReadProcessMemory",
    "WriteProcessMemory",
    "NtReadVirtualMemory",
    "VirtualAllocEx",
    "VirtualProtectEx",
    "CreateRemoteThread",
    "Module32First",
    "Module32Next",
    "EnumProcessModules",
    "TH32CS_SNAPMODULE",
    "SetWindowsHookEx",
    "DebugActiveProcess",
];
/// `windows` crate features that would only be needed for the calls above.
const FORBIDDEN_FEATURES: &[&str] = &[
    "Win32_System_Diagnostics_Debug",
    "Win32_System_Memory",
    "Win32_System_ProcessStatus",
    "Win32_System_LibraryLoader",
];

fn production_sources(dir: &Path, found: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "tests") {
                production_sources(&path, found)?;
            }
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            found.push(path);
        }
    }
    Ok(())
}

/// Source text without `//` comments, so prose about what the code does not do is ignored.
fn code_of(path: &Path) -> anyhow::Result<String> {
    Ok(fs::read_to_string(path)?
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n"))
}

#[test]
fn safe_mode_name_only_no_source_can_open_or_read_another_process() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sources = Vec::new();
    production_sources(&root.join("src"), &mut sources)?;
    ensure!(
        sources.len() >= 20,
        "the scan found {} files",
        sources.len()
    );
    for path in &sources {
        let code = code_of(path)?;
        for name in FORBIDDEN {
            ensure!(!code.contains(name), "{} uses {name}", path.display());
        }
    }

    let manifest = fs::read_to_string(root.join("Cargo.toml"))?;
    for feature in FORBIDDEN_FEATURES {
        ensure!(!manifest.contains(feature), "Cargo.toml enables {feature}");
    }

    // The inventory imports the Toolhelp process walk and CloseHandle, nothing else. The
    // detector and the state machine make no OS call at all.
    let source = |relative: &str| code_of(&root.join("src").join(relative));
    let inventory = source("platform/windows/process.rs")?;
    let imports: Vec<&str> = inventory
        .lines()
        .filter(|line| line.contains("windows::Win32::"))
        .collect();
    ensure!(
        imports
            == [
                "use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_FILES};",
                "use windows::Win32::System::Diagnostics::ToolHelp::{"
            ],
        "{imports:?}"
    );
    ensure!(inventory.matches("unsafe {").count() == 4);
    for pure in [
        "services/system_hardware/game_detection.rs",
        "policy/safe_mode.rs",
        "policy/leases.rs",
        "events/bus.rs",
    ] {
        let code = source(pure)?;
        ensure!(
            !code.contains("windows::") && !code.contains("unsafe"),
            "{pure}"
        );
    }
    Ok(())
}

fn own_executable() -> anyhow::Result<String> {
    std::env::current_exe()?
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .context("the test executable has a name")
}

#[test]
fn safe_mode_name_only_inventory_lists_bare_file_names() -> anyhow::Result<()> {
    let own = own_executable()?;
    let names = executable_names().context("the process list must be readable")?;
    ensure!(names.iter().any(|name| name.eq_ignore_ascii_case(&own)));
    // Names only: no directory part, so nothing here identifies an install location.
    ensure!(
        names
            .iter()
            .all(|name| !name.is_empty() && !name.contains(['\\', '/']))
    );
    Ok(())
}

fn handle_count() -> anyhow::Result<u32> {
    let mut count = 0_u32;
    // SAFETY: `GetCurrentProcess` returns the pseudo-handle of this very process, which
    // needs no closing, and `count` is a valid out pointer for the duration of the call.
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &raw mut count) }?;
    Ok(count)
}

/// Native measurement for the Windows runbook. Run alone:
/// `cargo test safe_native -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "native measurement; run through tools/run_safe_mode_native.ps1"]
fn safe_native_inventory_cost_and_handle_balance() -> anyhow::Result<()> {
    const SCANS: u32 = 500;
    let own = own_executable()?;
    // Warm up once so lazily created runtime handles are not counted as a leak.
    executable_names().context("the process list must be readable")?;
    let before = handle_count()?;
    let (mut slowest, mut processes) = (0_u128, 0_usize);
    let started = Instant::now();
    for _ in 0..SCANS {
        let scan = Instant::now();
        let names = executable_names().context("the process list must be readable")?;
        slowest = slowest.max(scan.elapsed().as_micros());
        processes = names.len();
        ensure!(names.iter().any(|name| name.eq_ignore_ascii_case(&own)));
    }
    let total = started.elapsed();
    let after = handle_count()?;
    println!(
        "SAFE-NATIVE {}",
        serde_json::json!({
            "test": "inventory",
            "scans": SCANS,
            "processes": processes,
            "meanMicros": total.as_micros() / u128::from(SCANS),
            "maxMicros": slowest,
            "handlesBefore": before,
            "handlesAfter": after,
        })
    );
    ensure!(
        after <= before,
        "every snapshot handle must be closed: {before} handles before, {after} after"
    );
    Ok(())
}
