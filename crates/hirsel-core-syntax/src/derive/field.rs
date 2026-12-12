//! Wire operations for the fields of a derived codec.
use super::{Body, Entry, Gen, Ty};
use std::fmt::Write;

impl<'a> Gen<'a> {
    pub(super) fn record_encode(&mut self, entries: &'a [Entry<'a>]) -> String {
        let steps: Vec<_> = entries
            .iter()
            .filter(|e| !e.removed)
            .map(|e| {
                let code = self.put(&e.ty, &format!("x$.{}", e.name));
                self.mapped.mark(e.source, code)
            })
            .collect();
        let mut body = String::new();
        if let Some(size) = self.record_reserve_hint().filter(|&n| n > 0) {
            // A refused reservation leaves the usual incremental prefix available.
            writeln!(
                body,
                "    {}reserve_hint({size}u64, out$)",
                self.sink_module()
            )
            .unwrap();
        }
        body + &Self::sequence(&steps, "    ")
    }
    pub(super) fn sink_module(&self) -> String {
        let package = self.c.strip_suffix("codec.").unwrap_or("");
        format!("{package}codec_sink.")
    }

    /// Static lower bound on encoded bytes for any derived record, used as a single
    /// upfront `reserve_hint` so encoding into a fresh `Bytes` avoids repeated growth.
    pub(super) fn record_reserve_hint(&self) -> Option<u64> {
        let Body::Record(fields) = &self.decl.body else {
            return None;
        };
        if self.decl.via.is_some() {
            return None;
        }
        let size = fields.iter().filter(|f| !f.removed).fold(0u64, |sum, f| {
            sum.saturating_add(super::direct::ty_static_min(&f.ty, &self.direct.fixed_mins))
        });
        (size > 0).then_some(size)
    }

    pub(super) fn can_validate_fields(&self) -> bool {
        let Body::Record(fields) = &self.decl.body else {
            return false;
        };
        self.decl.via.is_none()
            && fields.iter().filter(|f| !f.removed).all(|f| {
                matches!(f.ty, Ty::List("u8", ..))
                    || matches!(f.ty, Ty::Scalar(name, _) if name != "string")
            })
    }

    pub(super) fn validator(&mut self, out: &mut String) {
        let Body::Record(fields) = &self.decl.body else {
            return;
        };
        let mut body = String::new();
        for field in fields.iter().filter(|f| !f.removed) {
            let read = match field.ty {
                Ty::List("u8", ..) => format!("{}take_bytes_view(b$, mut at$)?", self.c),
                _ => self.take(&field.ty),
            };
            writeln!(body, "    let _ = {read}").unwrap();
        }
        body.push_str("    Ok(())\n");
        let header = format!(
            "fn {}$validate(b$: Bytes, mut at$: u64) -> Result[(), {}DecodeError]",
            self.decl.name, self.c
        );
        self.function(out, &header, &body);
    }

    /// For the same records as the validator, LEAST includes every scalar and
    /// count prefix. Only the byte payloads vary. Check them in wire order.
    pub(super) fn leaf_size(&mut self, out: &mut String, least: &str) {
        let Body::Record(fields) = &self.decl.body else {
            return;
        };
        let mut body = format!("    let mut size$ = {least}u64\n");
        for field in fields.iter().filter(|f| !f.removed) {
            if matches!(field.ty, Ty::List("u8", ..)) {
                writeln!(
                    body,
                    "    size$ += int.widen({}checked_count(list.len(x$.{}))?)",
                    self.sink_module(),
                    field.name
                )
                .unwrap();
            }
        }
        body.push_str("    Ok(size$)\n");
        let header = format!(
            "fn {}$size{}(x$: {}) -> Result[u64, {}EncodeError]",
            self.decl.name, self.generics, self.ty, self.c
        );
        self.function(out, &header, &body);
    }

    pub(super) fn put(&mut self, ty: &Ty<'a>, v: &str) -> String {
        let c = self.c;
        let mut stmt = match *ty {
            Ty::Scalar("string", _) => format!("{}write_string({v}, out$)", self.sink_module()),
            Ty::Scalar("unit", _) => format!("{}unit({v}, out$)", self.sink_module()),
            Ty::Scalar(x, _) => format!("{}write_{x}({v}, out$)", self.sink_module()),
            Ty::List("u8", ..) => format!("{}write_bytes({v}, out$)", self.sink_module()),
            Ty::List(e, source, _) => format!("{c}emit_list({v}, {}, out$)", self.of_at(e, source)),
            Ty::Option(e) => format!("{c}emit_option({v}, {}, out$)", self.of(e)),
            Ty::Map(k, w) => format!("{c}emit_map({v}, {}, {}, out$)", self.of(k), self.of(w)),
            Ty::Result(t, e) => {
                format!("{c}emit_result({v}, {}, {}, out$)", self.of(t), self.of(e))
            }
            Ty::With(t) if self.direct.encode.contains(t) => format!("{t}$encode({v}, out$)"),
            Ty::With(t) => format!("{c}emit_with({v}, {}, out$)", self.of(t)),
        };
        if !matches!(*ty, Ty::Scalar(name, _) if name != "string") {
            stmt.push('?');
        }
        stmt
    }
    pub(super) fn take(&mut self, ty: &Ty<'a>) -> String {
        let c = self.c;
        match *ty {
            Ty::Scalar(x, _) => format!("{c}take_{x}(b$, mut at$)?"),
            Ty::List("u8", ..) => format!("{c}take_bytes(b$, mut at$)?"),
            Ty::List(e, source, _) => {
                format!("{c}take_list(b$, mut at$, {})?", self.of_at(e, source))
            }
            Ty::Option(e) => format!("{c}take_option(b$, mut at$, {})?", self.of(e)),
            Ty::Map(k, w) => format!("{c}take_map(b$, mut at$, {}, {})?", self.of(k), self.of(w)),
            Ty::Result(t, e) => format!(
                "{c}take_result(b$, mut at$, {}, {})?",
                self.of(t),
                self.of(e)
            ),
            Ty::With(t) if self.direct.decode.contains(t) => format!("{t}$decode(b$, mut at$)?"),
            Ty::With(t) => format!("{c}take_with(b$, mut at$, {})?", self.of(t)),
        }
    }
}
