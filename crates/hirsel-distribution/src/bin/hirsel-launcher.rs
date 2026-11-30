hirsel_guard::install!();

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
