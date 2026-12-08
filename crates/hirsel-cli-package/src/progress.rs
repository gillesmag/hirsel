use hirsel_pkg::{package_lock::Mode, package_store::Transport};
use std::io::{self, IsTerminal};

pub fn transport(command: &'static str, mode: Mode, json: bool) -> Transport {
    if mode.offline || json || !io::stderr().is_terminal() {
        return mode.transport();
    }
    Transport::online_with_notice(move || {
        eprintln!("hirsel {command} is contacting package sources…");
    })
}
