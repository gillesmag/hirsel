hirsel_guard::install!();

mod archive;
mod debug;

fn host_target() -> hirsel_core_layout::Target {
    hirsel_core_layout::Target::from_triple(hirsel_driver_fixtures::host_triple())
        .expect("supported test host")
}
