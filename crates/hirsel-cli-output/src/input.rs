//! Bounded CLI document and terminal input.
use crate::Failure;
use hirsel_config_schema::{Config, host_v1 as h};
use std::io::{BufRead, Read, Write};

pub fn decode<T: Config>(reader: impl Read) -> Result<T, Failure> {
    let limits = hirsel_config_schema::Limits::default();
    let mut bytes = Vec::new();
    // The schema reader enforces its input limit before lexing. Bound the read too.
    let max = limits.input_bytes;
    reader
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(Failure::io)?;
    T::read(&bytes, limits)
        .map_err(|report| Failure::input("document", report.render(None, &bytes)))
}

pub fn line(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
    prompt: &str,
) -> Result<String, Failure> {
    write!(writer, "{prompt} ")
        .and_then(|()| writer.flush())
        .map_err(Failure::io)?;
    let mut s = String::new();
    reader.read_line(&mut s).map_err(Failure::io)?;
    Ok(s.trim().to_owned())
}
pub fn read_verdict(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> Result<h::Verdict, Failure> {
    Ok(
        match line(reader, writer, "Verdict (approve/refuse)?")?.as_str() {
            "approve" => h::Verdict::Approve,
            "refuse" => h::Verdict::Refuse,
            _ => {
                return Err(Failure::input(
                    "verdict",
                    "an explicit approve or refuse is required",
                ));
            }
        },
    )
}
