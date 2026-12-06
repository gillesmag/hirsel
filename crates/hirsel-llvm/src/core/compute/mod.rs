//! The Wasm32 compute path of V2: CoreIR lowered through LLVM to Wasm, reachable
//! only from the gate harnesses until it replaces the C path.

pub mod classify;
