//! Compiler context printed alongside the process's usual panic report.
use crate::{DefPath, dev_diag::DevDiag};
use std::cell::RefCell;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;

static FORCED: OnceLock<Option<Phase>> = OnceLock::new();

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Parse,
    Resolve,
    Front,
    Ir,
    Layout,
    Cranelift,
    Llvm,
    Link,
}

impl Phase {
    const ALL: [Self; 8] = [
        Self::Parse,
        Self::Resolve,
        Self::Front,
        Self::Ir,
        Self::Layout,
        Self::Cranelift,
        Self::Llvm,
        Self::Link,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Parse => "parse",
            Self::Resolve => "resolve",
            Self::Front => "front",
            Self::Ir => "ir",
            Self::Layout => "layout",
            Self::Cranelift => "cranelift",
            Self::Llvm => "llvm",
            Self::Link => "link",
        }
    }

    fn force(self) {
        if DevDiag::ForceIce.key().is_some() && FORCED.get() == Some(&Some(self)) {
            panic!("forced compiler panic at {}", self.name());
        }
    }
}

#[derive(Clone)]
enum Frame {
    Command(&'static str),
    Phase(Phase, Option<DefPath>),
}

const CAPACITY: usize = 16;

struct Stack {
    depth: usize,
    frames: [Option<Frame>; CAPACITY],
}

thread_local! {
    // Scope owns removal of its frame. Skipping TLS destructor registration
    // also keeps the first push allocation-free on platforms that allocate it.
    static STACK: RefCell<ManuallyDrop<Stack>> = const {
        RefCell::new(ManuallyDrop::new(Stack { depth: 0, frames: [const { None }; CAPACITY] }))
    };
}

/// A frame's lifetime is bound to the thread that pushed it.
#[must_use]
pub struct Scope {
    index: usize,
    thread: PhantomData<*mut ()>,
}

impl Drop for Scope {
    fn drop(&mut self) {
        let _ = STACK.try_with(|stack| {
            let mut stack = stack.borrow_mut();
            stack.depth -= 1;
            if self.index < CAPACITY {
                stack.frames[self.index] = None;
            }
        });
    }
}

fn push(frame: Frame) -> Scope {
    let index = STACK.with_borrow_mut(|stack| {
        let index = stack.depth;
        stack.depth += 1;
        if let Some(slot) = stack.frames.get_mut(index) {
            *slot = Some(frame);
        }
        index
    });
    Scope {
        index,
        thread: PhantomData,
    }
}

/// Record the validated command name. Arguments can carry secrets.
pub fn command(name: &'static str) -> Scope {
    push(Frame::Command(name))
}

/// Enter a compiler phase. Copying an existing definition path only clones its Arc.
pub fn enter(phase: Phase, definition: Option<&DefPath>) -> Scope {
    let scope = push(Frame::Phase(phase, definition.cloned()));
    phase.force();
    scope
}

/// The command and innermost active frame needed by a compiler worker.
pub struct Parent {
    command: Option<&'static str>,
    phase: Option<Frame>,
}

#[must_use]
pub struct Inherited {
    // Rust drops the fields in declaration order.
    _phase: Option<Scope>,
    _command: Option<Scope>,
}

impl Parent {
    pub fn capture() -> Self {
        STACK.with_borrow(|stack| {
            let mut command = None;
            let mut phase = None;
            for frame in stack.frames.iter().flatten().rev() {
                match frame {
                    Frame::Command(name) => {
                        command = Some(*name);
                        break;
                    }
                    Frame::Phase(..) if phase.is_none() => phase = Some(frame.clone()),
                    Frame::Phase(..) => {}
                }
            }
            Self { command, phase }
        })
    }

    pub fn enter(&self) -> Inherited {
        let empty = STACK.with_borrow(|stack| stack.depth == 0);
        let command = empty.then(|| self.command.map(command)).flatten();
        let phase = empty.then(|| self.phase.clone().map(push)).flatten();
        Inherited {
            _phase: phase,
            _command: command,
        }
    }
}

/// Install once in the CLI and its compiler workers (modes of the same binary).
pub fn install() {
    FORCED.get_or_init(|| {
        let name = DevDiag::ForceIce.get()?;
        Phase::ALL.into_iter().find(|phase| name == phase.name())
    });
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = STACK.try_with(|stack| {
            let Ok(stack) = stack.try_borrow() else {
                return;
            };
            let phases = stack.frames.iter().flatten();
            if !phases
                .clone()
                .any(|frame| matches!(frame, Frame::Phase(..)))
            {
                return;
            }
            let mut err = io::stderr().lock();
            let command = phases.clone().rev().find_map(|frame| match frame {
                Frame::Command(name) => Some(name),
                Frame::Phase(..) => None,
            });
            if let Some(command) = command {
                let _ = writeln!(err, "internal compiler error during `hirsel {command}`");
            } else {
                let _ = writeln!(err, "internal compiler error");
            }
            for frame in phases {
                if let Frame::Phase(phase, definition) = frame {
                    let _ = match definition {
                        Some(path) => writeln!(err, "  {}: {path}", phase.name()),
                        None => writeln!(err, "  {}", phase.name()),
                    };
                }
            }
        });
        previous(info);
    }));
}
