//! Tests of the kernel module of the same name that run against the whole runtime.

use hirsel_rt_kernel::tasks::*;

use hirsel_rt_kernel::tasks::clock::TimerSample;

use hirsel_rt_kernel::{Context, fiber::Stack};

use std::{
    alloc::Layout,
    ptr::{self, NonNull},
};

use hirsel_rt_kernel::tasks::continuations::Continuations;

use hirsel_rt_kernel::tasks::continuations::{MountedDirectory, TaskKey};

use hirsel_rt_kernel::tasks::timers::TimerHeap;

use hirsel_rt_kernel::readiness::Readies;

use hirsel_rt_kernel::tasks::transfer::Moved;

use hirsel_rt_kernel::tasks::layout::{TaskLayout, ValueLayout};

use hirsel_rt_kernel::tasks::SchedulerProvider;

use hirsel_rt_kernel::readiness::arms::WaitArms;

use hirsel_rt_kernel::tasks::queue::ReadyQueues;

use hirsel_rt_kernel::provider::operation::{Operation, OperationState};

use hirsel_rt_kernel::provider::port::ProviderPort;

use hirsel_rt_kernel::provider::Step;

mod frame;

#[path = "../tasks_ready.rs"]
mod ready;

mod root_run;

#[cfg(test)]
mod ready_routing_laws;
