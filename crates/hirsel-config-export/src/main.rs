//! Host bootstrap exporter. The caller pins the accepted root before opening the document.
hirsel_guard::install!();
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let usage = "usage: hirsel-config-export MODULE.ROOT FILE";
    let root = args.next().ok_or(usage)?;
    let path = args.next().ok_or(usage)?;
    if args.next().is_some() {
        return Err(usage.into());
    }
    if root == "--auto" {
        return hirsel_config_schema::export_structure(
            std::path::Path::new(&path),
            &hirsel_config_schema::catalog(),
            std::io::stdout().lock(),
        );
    }
    let schema =
        hirsel_config_schema::schema(root.to_str().ok_or(usage)?).ok_or("unknown schema root")?;
    hirsel_config_schema::export_structure(
        std::path::Path::new(&path),
        &[schema],
        std::io::stdout().lock(),
    )
}
