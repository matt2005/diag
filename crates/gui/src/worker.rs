// SPDX-License-Identifier: GPL-3.0-only
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::error::GuiError;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Runs the operations that touch the adapter, one at a time, on one dedicated thread.
///
/// The Tauri command threads never block on a driver: they hand a job here and wait for its
/// result. A job builds its transport inside the thread and drops it before it returns, so no
/// driver or serial handle is shared or moved between threads, and nothing is held between
/// calls. While a job runs, a second call fails at once with `Busy` instead of queueing, so two
/// clicks cannot interleave on the bus.
pub struct Worker {
    sender: Mutex<Option<Sender<Job>>>,
    busy: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// Marks the adapter busy until dropped, including when the job panics.
struct BusyGuard(Arc<AtomicBool>);

impl BusyGuard {
    fn acquire(flag: &Arc<AtomicBool>) -> Result<Self, GuiError> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self(Arc::clone(flag)))
            .map_err(|_| GuiError::busy())
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Worker {
    pub fn start() -> Self {
        let (sender, receiver): (Sender<Job>, Receiver<Job>) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("opendiag-adapter-worker".to_owned())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    job();
                }
            })
            .expect("the operating system refused to start the adapter worker thread");
        Self {
            sender: Mutex::new(Some(sender)),
            busy: Arc::new(AtomicBool::new(false)),
            thread: Mutex::new(Some(thread)),
        }
    }

    /// Runs `job` on the worker thread and waits for its result. `Busy` if another job is in
    /// flight. A job that panics is reported as a failed operation and the worker survives.
    pub fn run<T, F>(&self, job: F) -> Result<T, GuiError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, GuiError> + Send + 'static,
    {
        let guard = BusyGuard::acquire(&self.busy)?;
        let (result_sender, result_receiver) = mpsc::channel();
        let wrapped: Job = Box::new(move || {
            let outcome = catch_unwind(AssertUnwindSafe(job))
                .unwrap_or_else(|_| Err(GuiError::job_panicked()));
            // The caller may have gone away; the result then has nowhere to go.
            let _ = result_sender.send(outcome);
        });
        let sent = self
            .sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|sender| sender.send(wrapped).is_ok())
            .unwrap_or(false);
        if !sent {
            return Err(GuiError::job_panicked());
        }
        let outcome = result_receiver
            .recv()
            .unwrap_or_else(|_| Err(GuiError::job_panicked()));
        drop(guard);
        outcome
    }

    /// Whether a job is in flight.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }
}

impl Drop for Worker {
    /// Closing the backend ends the thread after the job in flight, which drops its transport.
    fn drop(&mut self) {
        self.sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(thread) = self
            .thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::error::ErrorKind;

    #[test]
    fn a_job_runs_on_the_worker_thread_and_returns_its_value() {
        let worker = Worker::start();
        let caller = thread::current().id();

        let (value, ran_on) = worker.run(|| Ok((7, thread::current().id()))).expect("job");

        assert_eq!(value, 7);
        assert_ne!(ran_on, caller);
        assert!(!worker.is_busy());
    }

    #[test]
    fn a_second_call_while_one_runs_fails_at_once_with_busy() {
        let worker = Arc::new(Worker::start());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let first = {
            let worker = Arc::clone(&worker);
            thread::spawn(move || {
                worker.run(move || {
                    started_tx.send(()).expect("started");
                    release_rx.recv().expect("release");
                    Ok(1)
                })
            })
        };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first job started");

        let second = worker.run(|| Ok(2));

        assert_eq!(second.unwrap_err().kind, ErrorKind::Busy);
        assert!(worker.is_busy());
        release_tx.send(()).expect("release");
        assert_eq!(first.join().expect("join"), Ok(1));
        assert!(!worker.is_busy());
        assert_eq!(worker.run(|| Ok(3)), Ok(3));
    }

    #[test]
    fn a_panicking_job_is_a_failed_operation_and_the_worker_survives() {
        let worker = Worker::start();

        let error = worker
            .run::<(), _>(|| panic!("driver exploded"))
            .unwrap_err();

        assert_eq!(error.kind, ErrorKind::Operation);
        assert!(!worker.is_busy());
        assert_eq!(worker.run(|| Ok("still here")), Ok("still here"));
    }

    #[test]
    fn a_failing_job_hands_its_typed_error_back() {
        let worker = Worker::start();

        let error = worker
            .run::<(), _>(|| Err(GuiError::new(ErrorKind::Unsupported, "no")))
            .unwrap_err();

        assert_eq!(
            (error.kind, error.text.as_str()),
            (ErrorKind::Unsupported, "no")
        );
    }

    #[test]
    fn dropping_the_backend_waits_for_the_job_in_flight() {
        let worker = Arc::new(Worker::start());
        let (started_tx, started_rx) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let handle = {
            let worker = Arc::clone(&worker);
            let finished = Arc::clone(&finished);
            thread::spawn(move || {
                let _ = worker.run(move || {
                    started_tx.send(()).expect("started");
                    thread::sleep(Duration::from_millis(50));
                    finished.store(true, Ordering::SeqCst);
                    Ok(())
                });
            })
        };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("job started");
        handle.join().expect("join");

        drop(Arc::try_unwrap(worker).ok().expect("sole owner"));

        assert!(finished.load(Ordering::SeqCst));
    }
}
