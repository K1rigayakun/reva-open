//! PLT-003: one thread owns the COM apartment, from entering to leaving.
//!
//! These tests call the real COM runtime of this host. They create no COM object and no
//! window; the only OS state is the apartment of the owner thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, ThreadId};

use anyhow::ensure;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    APTTYPE, APTTYPE_MTA, APTTYPEQUALIFIER, APTTYPEQUALIFIER_NONE, COINIT_APARTMENTTHREADED,
    CoGetApartmentType, CoInitializeEx, CoUninitialize,
};

use super::{ComGuard, ComThread};
use crate::platform::windows::PlatformError;

/// Apartment of the calling thread as COM reports it; `None` when COM is not initialized.
fn apartment() -> Option<(APTTYPE, APTTYPEQUALIFIER)> {
    let (mut kind, mut qualifier) = (APTTYPE(-1), APTTYPEQUALIFIER(-1));
    // SAFETY: both out pointers are live locals.
    unsafe { CoGetApartmentType(&raw mut kind, &raw mut qualifier) }
        .ok()
        .map(|()| (kind, qualifier))
}

fn observe() -> (ThreadId, Option<(APTTYPE, APTTYPEQUALIFIER)>) {
    (thread::current().id(), apartment())
}

/// Sets a flag when the thread that owns it ends.
struct OnThreadExit(Arc<AtomicBool>);

impl Drop for OnThreadExit {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

thread_local! {
    static EXIT_FLAG: std::cell::RefCell<Option<OnThreadExit>> =
        const { std::cell::RefCell::new(None) };
}

#[test]
fn plt_003_every_job_runs_on_the_one_owner_thread_in_its_own_mta() -> anyhow::Result<()> {
    let owner = ComThread::spawn("reva-test-com")?;
    let (first_thread, first_apartment) = owner.run(observe)?;
    let (second_thread, second_apartment) = owner.run(observe)?;

    ensure!(first_thread == second_thread && first_thread != thread::current().id());
    // An explicit multithreaded apartment: entered by this thread itself, not inherited.
    let explicit_mta = Some((APTTYPE_MTA, APTTYPEQUALIFIER_NONE));
    ensure!(
        first_apartment == explicit_mta && second_apartment == explicit_mta,
        "{first_apartment:?} {second_apartment:?}"
    );
    Ok(())
}

#[test]
fn plt_003_dropping_the_owner_finishes_its_jobs_and_ends_the_thread() -> anyhow::Result<()> {
    let ended = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicUsize::new(0));
    let owner = ComThread::spawn("reva-test-com")?;
    let flag = Arc::clone(&ended);
    owner.run(move || {
        EXIT_FLAG.with(|slot| *slot.borrow_mut() = Some(OnThreadExit(flag)));
    })?;
    let counter = Arc::clone(&done);
    owner.run(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })?;
    ensure!(!ended.load(Ordering::SeqCst));

    // Cleanup is synchronous: when `drop` returns, the thread has left COM and ended.
    drop(owner);
    ensure!(ended.load(Ordering::SeqCst) && done.load(Ordering::SeqCst) == 1);
    Ok(())
}

#[test]
fn plt_003_a_refused_apartment_is_an_error_and_the_thread_ends() -> anyhow::Result<()> {
    // The thread is already in a single-threaded apartment, so COM itself refuses the
    // multithreaded one. This is the OS's own error, not an injected one.
    let result = ComThread::spawn_with("reva-test-com", || {
        // SAFETY: no pointers; balanced by the `CoUninitialize` below on this thread.
        let single = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let refused = ComGuard::enter();
        if single.is_ok() {
            // SAFETY: pairs with the successful initialization above.
            unsafe { CoUninitialize() };
        }
        refused
    });
    ensure!(
        result.as_ref().err()
            == Some(&PlatformError::Os {
                api: "CoInitializeEx",
                code: RPC_E_CHANGED_MODE.0,
            }),
        "{result:?}"
    );
    Ok(())
}

#[test]
fn plt_003_a_dead_owner_reports_stopped() -> anyhow::Result<()> {
    let owner = ComThread::spawn("reva-test-com")?;
    // The job unwinds without the panic hook; the owner thread ends and leaves COM.
    let crashed: Result<(), _> = owner.run(|| std::panic::resume_unwind(Box::new("job failed")));
    ensure!(crashed == Err(PlatformError::Stopped));
    ensure!(owner.run(|| 1) == Err(PlatformError::Stopped));
    Ok(())
}
