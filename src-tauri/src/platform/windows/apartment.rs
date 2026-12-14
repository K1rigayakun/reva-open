//! A thread that owns a COM apartment (F-06).
//!
//! COM and `WinRT` objects belong to the apartment that created them. [`ComThread`] is the one
//! owner: it enters the multithreaded apartment on its own thread, runs every job there and
//! leaves the apartment on that same thread when it is dropped. An adapter keeps a
//! `ComThread` inside its session resource, so dropping the resource (policy stop or close)
//! joins the thread before the cancel callback returns.
//!
//! shortcut: multithreaded apartment only, which has no message loop to run. A
//! single-threaded apartment needs a message pump (OLE drag and drop, slice 2-04) and is
//! not offered here.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "first callers are the WinRT adapter slices")
)]

use std::marker::PhantomData;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use super::PlatformError;
use super::compat::{self, Capability};

type Job = Box<dyn FnOnce() + Send>;

/// Proof that the current thread entered an apartment; leaving happens on the same thread
/// because the guard cannot be sent to another one.
struct ComGuard(PhantomData<*const ()>);

impl ComGuard {
    fn enter() -> Result<Self, PlatformError> {
        // SAFETY: no pointers are passed. Success, including "already initialized", is
        // balanced by the `CoUninitialize` in `Drop` on this same thread.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result.is_ok() {
            Ok(Self(PhantomData))
        } else {
            Err(PlatformError::Os {
                api: "CoInitializeEx",
                code: result.0,
            })
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful `CoInitializeEx` of `enter` on this thread.
        unsafe { CoUninitialize() };
    }
}

/// The owner thread of one multithreaded COM apartment.
#[derive(Debug)]
pub struct ComThread {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl ComThread {
    /// Starts the owner thread and waits until it has entered its apartment.
    ///
    /// # Errors
    /// Returns [`PlatformError::Unsupported`] when the binding is gated off, and
    /// [`PlatformError::Os`] when the thread cannot start or COM refuses the apartment. The
    /// thread has ended in both cases.
    pub fn spawn(name: &str) -> Result<Self, PlatformError> {
        compat::require(Capability::ComApartment)?;
        Self::spawn_with(name, ComGuard::enter)
    }

    fn spawn_with(
        name: &str,
        enter: impl FnOnce() -> Result<ComGuard, PlatformError> + Send + 'static,
    ) -> Result<Self, PlatformError> {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (ready, entered) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let _apartment = match enter() {
                    Ok(guard) => {
                        let _ = ready.send(Ok(()));
                        guard
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                // Ends when the `ComThread` drops its sender; the guard then leaves COM.
                for job in inbox {
                    job();
                }
            })
            .map_err(|error| PlatformError::Os {
                api: "thread spawn",
                code: error.raw_os_error().unwrap_or(0),
            })?;
        let mut owner = Self {
            jobs: Some(jobs),
            thread: Some(thread),
        };
        match entered.recv() {
            Ok(Ok(())) => Ok(owner),
            Ok(Err(error)) => {
                owner.stop();
                Err(error)
            }
            Err(_) => {
                owner.stop();
                Err(PlatformError::Stopped)
            }
        }
    }

    /// Runs `job` on the owner thread and returns its result. COM objects are created, used
    /// and dropped inside jobs; only plain values come back.
    ///
    /// # Errors
    /// Returns [`PlatformError::Stopped`] when the owner thread has ended.
    pub fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, PlatformError> {
        let (reply, result) = mpsc::channel();
        self.jobs
            .as_ref()
            .ok_or(PlatformError::Stopped)?
            .send(Box::new(move || {
                let _ = reply.send(job());
            }))
            .map_err(|_| PlatformError::Stopped)?;
        result.recv().map_err(|_| PlatformError::Stopped)
    }

    fn stop(&mut self) {
        self.jobs = None;
        if self
            .thread
            .take()
            .is_some_and(|thread| thread.join().is_err())
        {
            eprintln!("a COM owner thread panicked");
        }
    }
}

impl Drop for ComThread {
    /// Joins the owner thread: queued jobs finish, then the apartment is left.
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests;
