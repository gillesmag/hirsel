//! Admission for compiler workers. A waiting request retains its input charge
//! until its worker finishes and releases the seat.
use crate::{Limit, Refusal};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct Seats {
    running: usize,
    waiting: usize,
    input_bytes: u64,
}

pub struct Grant {
    workers: usize,
    queue: usize,
    input_allowance: u64,
    gate: Arc<Gate>,
}

#[derive(Default)]
struct Gate {
    seats: Mutex<Seats>,
    freed: Condvar,
}

#[derive(Clone)]
pub struct Seat {
    _charge: Arc<Charge>,
}

struct Charge(Arc<Gate>, u64);

impl Drop for Charge {
    fn drop(&mut self) {
        let mut seats = self.0.seats.lock().unwrap();
        seats.running -= 1;
        seats.input_bytes -= self.1;
        self.0.freed.notify_one();
    }
}

impl Grant {
    pub fn new(workers: usize, queue: usize, input_allowance: u64) -> Self {
        Self {
            workers,
            queue,
            input_allowance,
            gate: Arc::default(),
        }
    }

    /// Keep admission and worker departures locked while inspecting the count
    /// (the service may evict shared images only when its worker is alone).
    pub(crate) fn with_running<T>(&self, work: impl FnOnce(usize) -> T) -> T {
        let seats = self.gate.seats.lock().unwrap();
        work(seats.running)
    }

    pub fn take(&self, input_bytes: u64) -> Result<Seat, Refusal> {
        let mut seats = self.gate.seats.lock().unwrap();
        if seats.running >= self.workers && seats.waiting >= self.queue {
            return Err(Refusal::Busy);
        }
        if input_bytes > self.input_allowance - seats.input_bytes {
            return Err(Refusal::Limit(Limit::Memory));
        }
        seats.input_bytes += input_bytes;
        if seats.running >= self.workers {
            seats.waiting += 1;
            seats = self
                .gate
                .freed
                .wait_while(seats, |seats| seats.running >= self.workers)
                .unwrap();
            seats.waiting -= 1;
        }
        seats.running += 1;
        Ok(Seat {
            _charge: Arc::new(Charge(Arc::clone(&self.gate), input_bytes)),
        })
    }
}
