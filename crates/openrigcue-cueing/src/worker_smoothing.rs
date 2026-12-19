//! The smoothing sequences run on independent threads in production.
//!
//! Each invocation owns its thread, so a blocked provider or sleeping helper cannot
//! prevent another invocation from reaching its own steps. Sleeps start
//! after the preceding step completes. Owner shutdown wakes and joins threads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::pyvalue::{Op, PyValue};
use crate::CueError;

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Live values read by the independent helper invocations.
pub trait SmoothingInputs: Send + Sync + 'static {
    fn soft_start_manufacturer(&self) -> String;
    fn soft_start_timer(&self, manufacturer: &str) -> Result<i128, CueError>;
    fn gear_smoothing_factor(&self) -> Result<i128, CueError>;
    fn soft_start_timer_value(&self, manufacturer: &str) -> Result<PyValue, CueError> {
        self.soft_start_timer(manufacturer).map(PyValue::Int)
    }
    fn gear_smoothing_factor_value(&self) -> Result<PyValue, CueError> {
        self.gear_smoothing_factor().map(PyValue::Int)
    }
}

struct Flags {
    soft_start: AtomicBool,
    gear_status: AtomicBool,
    gear_value: Mutex<PyValue>,
    gear_stop: AtomicBool,
}

impl Default for Flags {
    fn default() -> Self {
        Self {
            soft_start: AtomicBool::new(false),
            gear_status: AtomicBool::new(false),
            gear_value: Mutex::new(PyValue::Int(0)),
            gear_stop: AtomicBool::new(false),
        }
    }
}

#[derive(Default)]
struct Shutdown {
    stopping: Mutex<bool>,
    wake: Condvar,
}
impl Shutdown {
    fn wait_until(&self, deadline: Instant) -> bool {
        let mut stopped = lock(&self.stopping);
        loop {
            if *stopped {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            let result =
                self.wake.wait_timeout(stopped, deadline - now).unwrap_or_else(std::sync::PoisonError::into_inner);
            stopped = result.0;
        }
    }
    fn stop(&self) {
        *lock(&self.stopping) = true;
        self.wake.notify_all();
    }
}

struct Job {
    wake: Instant,
    /// Gear: completed sleeps. Soft start does not use this field.
    done: u32,
}

/// Owns the per-invocation helper threads and interrupts their sleeps on shutdown.
pub struct SmoothingWorkers {
    flags: Arc<Flags>,
    inputs: Arc<dyn SmoothingInputs>,
    shutdown: Arc<Shutdown>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl SmoothingWorkers {
    pub fn start(inputs: Arc<dyn SmoothingInputs>) -> std::io::Result<Self> {
        Ok(Self { flags: Arc::default(), inputs, shutdown: Arc::default(), handles: Mutex::default() })
    }

    pub fn soft_start_engaged(&self) -> bool {
        self.flags.soft_start.load(Ordering::SeqCst)
    }

    pub fn gear_smoothing_value(&self) -> Option<PyValue> {
        self.flags.gear_status.load(Ordering::SeqCst).then(|| lock(&self.flags.gear_value).clone())
    }

    fn launch(&self, gear: bool) -> std::io::Result<()> {
        let mut handles = lock(&self.handles);
        let mut i = 0;
        while i < handles.len() {
            if handles[i].is_finished() {
                let _ = handles.swap_remove(i).join();
            } else {
                i += 1;
            }
        }
        let flags = self.flags.clone();
        let inputs = self.inputs.clone();
        let shutdown = self.shutdown.clone();
        let name = if gear { "enable_gear_smoothing" } else { "enable_force_smoothing" };
        let handle = std::thread::Builder::new().name(name.into()).spawn(move || {
            let mut job = if gear { gear_start(&flags, inputs.as_ref()) } else { soft_start(&flags, inputs.as_ref()) };
            while let Some(next) = job {
                if !shutdown.wait_until(next.wake) {
                    break;
                }
                job = if gear {
                    gear_step(&flags, inputs.as_ref(), next)
                } else {
                    flags.soft_start.store(false, Ordering::SeqCst);
                    None
                };
            }
        })?;
        handles.push(handle);
        Ok(())
    }

    pub(crate) fn start_soft_start(&self) -> Result<(), CueError> {
        self.launch(false).map_err(thread_error)
    }

    pub(crate) fn start_gear_smoothing(&self) -> Result<(), CueError> {
        // Keep the caller's stop write separate from the new thread's first step.
        self.flags.gear_stop.store(self.flags.gear_status.load(Ordering::SeqCst), Ordering::SeqCst);
        self.launch(true).map_err(thread_error)
    }
}

fn thread_error(error: std::io::Error) -> CueError {
    tracing::error!(%error, "Unable to start motion smoothing thread");
    CueError::new(crate::error::Exception::Named("RuntimeError"), "can't start new thread")
}

impl Drop for SmoothingWorkers {
    fn drop(&mut self) {
        self.shutdown.stop();
        for handle in lock(&self.handles).drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_result<T>(result: Result<T, CueError>, name: &'static str, line: u32) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!("Exception in thread {name}:\n{}", error.at(crate::error::mh(name, line)).traceback().trim_end());
            None
        }
    }
}

fn soft_start(flags: &Flags, inputs: &dyn SmoothingInputs) -> Option<Job> {
    let manufacturer = inputs.soft_start_manufacturer();
    flags.soft_start.store(true, Ordering::SeqCst);
    let duration = inputs.soft_start_timer_value(&manufacturer).and_then(|value| {
        let integer = value.to_native().py_integer().map_err(crate::pyvalue::native_error)?;
        let nanos = integer * 1_000_000_000i64;
        let nanos: i64 =
            nanos.try_into().map_err(|_| CueError::overflow("timestamp out of range for platform time_t"))?;
        if nanos < 0 {
            return Err(CueError::value_error("sleep length must be non-negative"));
        }
        Ok(Duration::from_nanos(nanos as u64))
    });
    let duration = worker_result(duration, "enable_force_smoothing", 719)?;
    Some(Job { wake: Instant::now().checked_add(duration)?, done: 0 })
}

fn gear_start(flags: &Flags, inputs: &dyn SmoothingInputs) -> Option<Job> {
    flags.gear_status.store(true, Ordering::SeqCst);
    let factor = worker_result(inputs.gear_smoothing_factor_value(), "enable_gear_smoothing", 687)?;
    *lock(&flags.gear_value) = factor;
    if flags.gear_stop.load(Ordering::SeqCst) {
        flags.gear_stop.store(false, Ordering::SeqCst);
        return None;
    }
    Some(Job { wake: Instant::now() + Duration::from_millis(40), done: 1 })
}

fn gear_step(flags: &Flags, inputs: &dyn SmoothingInputs, job: Job) -> Option<Job> {
    if job.done == 40 {
        flags.gear_status.store(false, Ordering::SeqCst);
        return None;
    }
    let sleep = if job.done < 20 {
        Duration::from_millis(40)
    } else {
        let factor = worker_result(inputs.gear_smoothing_factor_value(), "enable_gear_smoothing", 698)?;
        let value = worker_result(
            factor
                .binop(Op::Div, &PyValue::Float(20.0))
                .and_then(|v| v.binop(Op::Mul, &PyValue::Int(i128::from(40 - job.done))))
                .and_then(|v| v.to_integer_value()),
            "enable_gear_smoothing",
            698,
        )?;
        *lock(&flags.gear_value) = value;
        Duration::from_millis(50)
    };
    if flags.gear_stop.load(Ordering::SeqCst) {
        flags.gear_stop.store(false, Ordering::SeqCst);
        return None;
    }
    Some(Job { wake: Instant::now() + sleep, done: job.done + 1 })
}
