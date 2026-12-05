hirsel_guard::install!();

// Prints wait while a standard stream is full (`hirsel_guard::output`).
macro_rules! eprintln {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

fn main() {
    let code = match hirsel_distribution::launcher::run() {
        Ok(code) => code,
        Err(failure) => {
            eprintln!("hirsel: {}: {}", failure.code.name(), failure.detail);
            for next in &failure.next {
                eprintln!("{next}");
            }
            failure.code.exit()
        }
    };
    std::process::exit(code);
}
