//! Custom SEM-10 ordered-key encoder/decoder emission for Hirsel slot keys outside `key_of()`.
use super::schema::{array, render_type, sanitize_field_ident, sanitize_variant_ident, text};
use crate::Error;
use crate::binding::schema_node_is_moving;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt::Write;

pub(super) fn emit_custom_ordered_key(
    root: &Value,
    definitions: &[Value],
    names: &[String],
    inline: &[Vec<bool>],
    type_name: &str,
    stem: &str,
) -> Result<String, Error> {
    let mut out = String::new();
    let mut ctx = CustomKeyEmitter {
        definitions,
        names,
        inline,
        stem,
        emitted_defs: BTreeSet::new(),
        helpers: String::new(),
    };
    let encode_root = ctx.emit_encode_expr(root, "k", "out", "inv", None)?;
    let decode_root = ctx.emit_decode_expr(root, "b", "at", "inv", None)?;
    let root_move = ctx.move_mark(root, "_val", None);
    out.push_str(&ctx.helpers);
    writeln!(
        out,
        "fn encode_key_{stem}(k: {type_name}) -> Bytes {{\n\
         \x20   let mut out: Bytes = list.new()\n\
         \x20   let inv = false\n\
         {encode_root}\
         \x20   take out\n\
         }}\n"
    )?;
    writeln!(
        out,
        "fn decode_key_{stem}(b: Bytes) -> Result[{type_name}, std.codec.DecodeError] {{\n\
         \x20   let mut at: u64 = 0u64\n\
         \x20   let inv = false\n\
         {decode_root}\
         \x20   runner.client.key_finish_decode(b, at)?\n\
         \x20   Ok({root_move})\n\
         }}\n"
    )?;
    Ok(out)
}

struct CustomKeyEmitter<'a> {
    definitions: &'a [Value],
    names: &'a [String],
    inline: &'a [Vec<bool>],
    stem: &'a str,
    emitted_defs: BTreeSet<usize>,
    helpers: String,
}

impl<'a> CustomKeyEmitter<'a> {
    fn is_moving(&self, expr: &Value, owner: Option<usize>) -> bool {
        if expr[0].as_u64() == Some(19)
            && let Some(target) = expr[1].as_u64().and_then(|i| usize::try_from(i).ok())
            && owner.is_some_and(|o| o == target || self.inline[target][o])
        {
            return true;
        }
        let mut active = vec![false; self.definitions.len()];
        schema_node_is_moving(expr, self.definitions, &mut active)
    }

    fn move_mark(&self, expr: &Value, ident: &str, owner: Option<usize>) -> String {
        if self.is_moving(expr, owner) {
            format!("take {ident}")
        } else {
            ident.to_owned()
        }
    }

    fn def_is_moving(&self, idx: usize) -> bool {
        let mut active = vec![false; self.definitions.len()];
        schema_node_is_moving(&serde_json::json!([19, idx]), self.definitions, &mut active)
    }

    fn ensure_def_helpers(&mut self, idx: usize) -> Result<(), Error> {
        if !self.emitted_defs.insert(idx) {
            return Ok(());
        }
        let def = &self.definitions[idx];
        let ty_name = &self.names[idx];
        let stem = self.stem;
        let enc_fn = format!("enc_key_{stem}_d{idx}");
        let dec_fn = format!("dec_key_{stem}_d{idx}");
        let (enc_body, dec_body) = match def["kind"].as_u64() {
            Some(0) => {
                let fields: Vec<(String, &Value)> = array(&def["body"])?
                    .iter()
                    .filter(|f| f["removed"] != true)
                    .map(|f| Ok((sanitize_field_ident(text(&f["name"])?), &f["type"])))
                    .collect::<Result<_, Error>>()?;
                if fields.is_empty() {
                    (String::new(), "    let _val = ()\n".to_owned())
                } else {
                    let mut eb = String::new();
                    let mut db = String::new();
                    let mut ctor_fields = Vec::new();
                    for (fi, (fname, fty)) in fields.iter().enumerate() {
                        let fexpr = format!("v.{fname}");
                        eb.push_str(&self.emit_encode_expr(
                            fty,
                            &fexpr,
                            "out",
                            "inv",
                            Some(idx),
                        )?);
                        let sub = self.emit_decode_expr(fty, "b", "at", "inv", Some(idx))?;
                        let local = format!("_f{fi}");
                        let inner_move = self.move_mark(fty, "_val", Some(idx));
                        writeln!(
                            db,
                            "    let {local} = {{\n{sub}        {inner_move}\n    }}"
                        )?;
                        let ctor_arg = self.move_mark(fty, &local, Some(idx));
                        ctor_fields.push(format!("{fname}: {ctor_arg}"));
                    }
                    writeln!(db, "    let _val = {ty_name}({})", ctor_fields.join(", "))?;
                    (eb, db)
                }
            }
            Some(1) => {
                let variants = array(&def["body"])?;
                let has_active = variants.iter().any(|v| v["removed"] != true);
                if !has_active {
                    (
                        "    match v {}\n".to_owned(),
                        "    return Error(Invalid(at))\n".to_owned(),
                    )
                } else {
                    let mut eb = String::from("    match v {\n");
                    let mut db = String::from(
                        "    let _tag_start = at\n    let _tag = runner.client.key_take_count(b, mut at, inv)?\n    let _val = match _tag {\n",
                    );
                    for (tag, variant) in variants.iter().enumerate() {
                        if variant["removed"] == true {
                            continue;
                        }
                        let case = sanitize_variant_ident(text(&variant["name"])?);
                        let fields = array(&variant["fields"])?;
                        if fields.is_empty() {
                            writeln!(
                                eb,
                                "        {case} => runner.client.key_put_count(mut out, {tag}u32, inv),"
                            )?;
                            writeln!(db, "        {tag}u32 => {case},")?;
                        } else {
                            let pat: Vec<String> =
                                (0..fields.len()).map(|i| format!("_p{i}")).collect();
                            writeln!(eb, "        {case}({}) => {{", pat.join(", "))?;
                            writeln!(
                                eb,
                                "            runner.client.key_put_count(mut out, {tag}u32, inv)"
                            )?;
                            for (fi, fty) in fields.iter().enumerate() {
                                let part = self.emit_encode_expr(
                                    fty,
                                    &format!("_p{fi}"),
                                    "out",
                                    "inv",
                                    Some(idx),
                                )?;
                                eb.push_str(&part);
                            }
                            eb.push_str("        },\n");
                            writeln!(db, "        {tag}u32 => {{")?;
                            let mut args = Vec::new();
                            for (fi, fty) in fields.iter().enumerate() {
                                let part =
                                    self.emit_decode_expr(fty, "b", "at", "inv", Some(idx))?;
                                let inner_move = self.move_mark(fty, "_val", Some(idx));
                                writeln!(
                                    db,
                                    "            let _p{fi} = {{\n{part}                {inner_move}\n            }}"
                                )?;
                                args.push(self.move_mark(fty, &format!("_p{fi}"), Some(idx)));
                            }
                            writeln!(db, "            {case}({})", args.join(", "))?;
                            db.push_str("        },\n");
                        }
                    }
                    eb.push_str("    }\n");
                    db.push_str("        _ => return Error(Invalid(_tag_start)),\n    }\n");
                    (eb, db)
                }
            }
            Some(2) => (
                self.emit_encode_expr(&def["body"], "v", "out", "inv", Some(idx))?,
                self.emit_decode_expr(&def["body"], "b", "at", "inv", Some(idx))?,
            ),
            _ => return Err("invalid codec definition kind".into()),
        };
        let ret_val = if self.def_is_moving(idx) {
            "take _val"
        } else {
            "_val"
        };
        writeln!(
            self.helpers,
            "fn {enc_fn}(v: {ty_name}, mut out: Bytes, inv: bool) {{\n{enc_body}}}\n"
        )?;
        writeln!(
            self.helpers,
            "fn {dec_fn}(b: Bytes, mut at: u64, inv: bool) -> Result[{ty_name}, std.codec.DecodeError] {{\n{dec_body}    Ok({ret_val})\n}}\n"
        )?;
        Ok(())
    }

    fn emit_encode_expr(
        &mut self,
        expr: &Value,
        val: &str,
        out: &str,
        inv: &str,
        owner: Option<usize>,
    ) -> Result<String, Error> {
        let mut s = String::new();
        match expr[0].as_u64() {
            Some(0) => {}
            Some(1) => writeln!(s, "    runner.client.key_put_bool(mut {out}, {val}, {inv})")?,
            Some(2) => writeln!(s, "    runner.client.key_put_char(mut {out}, {val}, {inv})")?,
            Some(3) => writeln!(s, "    runner.client.key_put_byte(mut {out}, {val}, {inv})")?,
            Some(4) => writeln!(s, "    runner.client.key_put_u16(mut {out}, {val}, {inv})")?,
            Some(5) => writeln!(s, "    runner.client.key_put_u32(mut {out}, {val}, {inv})")?,
            Some(6) => writeln!(s, "    runner.client.key_put_u64(mut {out}, {val}, {inv})")?,
            Some(7) => writeln!(s, "    runner.client.key_put_i8(mut {out}, {val}, {inv})")?,
            Some(8) => writeln!(s, "    runner.client.key_put_i16(mut {out}, {val}, {inv})")?,
            Some(9) => writeln!(s, "    runner.client.key_put_i32(mut {out}, {val}, {inv})")?,
            Some(10) => writeln!(s, "    runner.client.key_put_i64(mut {out}, {val}, {inv})")?,
            Some(11) => writeln!(s, "    runner.client.key_put_f32(mut {out}, {val}, {inv})")?,
            Some(12) => writeln!(s, "    runner.client.key_put_f64(mut {out}, {val}, {inv})")?,
            Some(13) => writeln!(
                s,
                "    runner.client.key_put_string(mut {out}, {val}, {inv})"
            )?,
            Some(14) if expr[1][0].as_u64() == Some(3) => {
                writeln!(
                    s,
                    "    runner.client.key_put_bytes(mut {out}, {val}, {inv})"
                )?;
            }
            Some(14) => {
                let inner = self.emit_encode_expr(&expr[1], "_item", out, inv, None)?;
                writeln!(
                    s,
                    "    runner.client.key_put_count(mut {out}, int.narrow(list.len({val})), {inv})\n\
                     \x20   for _item in {val} {{\n{inner}    }}"
                )?;
            }
            Some(15) => {
                let ke = self.emit_encode_expr(&expr[1], "_mk", out, inv, None)?;
                let ve = self.emit_encode_expr(&expr[2], "_mv", out, inv, None)?;
                writeln!(
                    s,
                    "    runner.client.key_put_count(mut {out}, int.narrow(map.len({val})), {inv})\n\
                     \x20   for (_mk, _mv) in {val} {{\n{ke}{ve}    }}"
                )?;
            }
            Some(16) => {
                let some = self.emit_encode_expr(&expr[1], "_some", out, inv, owner)?;
                writeln!(
                    s,
                    "    match {val} {{\n\
                     \x20       None => runner.client.key_put_count(mut {out}, 0u32, {inv}),\n\
                     \x20       Some(_some) => {{\n\
                     \x20           runner.client.key_put_count(mut {out}, 1u32, {inv})\n\
                     {some}\
                     \x20       }},\n\
                     \x20   }}"
                )?;
            }
            Some(17) => {
                let ok = self.emit_encode_expr(&expr[1], "_ok", out, inv, owner)?;
                let err = self.emit_encode_expr(&expr[2], "_err", out, inv, owner)?;
                writeln!(
                    s,
                    "    match {val} {{\n\
                     \x20       Ok(_ok) => {{\n\
                     \x20           runner.client.key_put_count(mut {out}, 0u32, {inv})\n\
                     {ok}\
                     \x20       }},\n\
                     \x20       Error(_err) => {{\n\
                     \x20           runner.client.key_put_count(mut {out}, 1u32, {inv})\n\
                     {err}\
                     \x20       }},\n\
                     \x20   }}"
                )?;
            }
            Some(18) => {
                let parts = array(&expr[1])?;
                if parts.len() == 1 {
                    return self.emit_encode_expr(&parts[0], val, out, inv, owner);
                }
                for (pi, part) in parts.iter().enumerate() {
                    let sub = format!("{val}.{pi}");
                    s.push_str(&self.emit_encode_expr(part, &sub, out, inv, owner)?);
                }
            }
            Some(19) => {
                let target = usize::try_from(expr[1].as_u64().ok_or("invalid codec reference")?)?;
                self.ensure_def_helpers(target)?;
                let stem = self.stem;
                writeln!(s, "    enc_key_{stem}_d{target}({val}, mut {out}, {inv})")?;
            }
            Some(20) => writeln!(s, "    match {val} {{}}")?,
            Some(21) => {
                let inner_val = format!("{val}.value");
                let inner_inv = format!("(!{inv})");
                s.push_str(&self.emit_encode_expr(&expr[1], &inner_val, out, &inner_inv, owner)?);
            }
            _ => return Err("invalid codec opcode".into()),
        }
        Ok(s)
    }

    fn emit_decode_expr(
        &mut self,
        expr: &Value,
        bytes: &str,
        at: &str,
        inv: &str,
        owner: Option<usize>,
    ) -> Result<String, Error> {
        let mut s = String::new();
        match expr[0].as_u64() {
            Some(0) => writeln!(s, "    let _val = ()")?,
            Some(1) => writeln!(
                s,
                "    let _val = runner.client.key_take_bool({bytes}, mut {at}, {inv})?"
            )?,
            Some(2) => writeln!(
                s,
                "    let _val = runner.client.key_take_char({bytes}, mut {at}, {inv})?"
            )?,
            Some(3) => writeln!(
                s,
                "    let _val = runner.client.key_take_byte({bytes}, mut {at}, {inv})?"
            )?,
            Some(4) => writeln!(
                s,
                "    let _val = runner.client.key_take_u16({bytes}, mut {at}, {inv})?"
            )?,
            Some(5) => writeln!(
                s,
                "    let _val = runner.client.key_take_u32({bytes}, mut {at}, {inv})?"
            )?,
            Some(6) => writeln!(
                s,
                "    let _val = runner.client.key_take_u64({bytes}, mut {at}, {inv})?"
            )?,
            Some(7) => writeln!(
                s,
                "    let _val = runner.client.key_take_i8({bytes}, mut {at}, {inv})?"
            )?,
            Some(8) => writeln!(
                s,
                "    let _val = runner.client.key_take_i16({bytes}, mut {at}, {inv})?"
            )?,
            Some(9) => writeln!(
                s,
                "    let _val = runner.client.key_take_i32({bytes}, mut {at}, {inv})?"
            )?,
            Some(10) => writeln!(
                s,
                "    let _val = runner.client.key_take_i64({bytes}, mut {at}, {inv})?"
            )?,
            Some(11) => writeln!(
                s,
                "    let _val = runner.client.key_take_f32({bytes}, mut {at}, {inv})?"
            )?,
            Some(12) => writeln!(
                s,
                "    let _val = runner.client.key_take_f64({bytes}, mut {at}, {inv})?"
            )?,
            Some(13) => writeln!(
                s,
                "    let _val = runner.client.key_take_string({bytes}, mut {at}, {inv})?"
            )?,
            Some(14) if expr[1][0].as_u64() == Some(3) => writeln!(
                s,
                "    let _val = runner.client.key_take_bytes({bytes}, mut {at}, {inv})?"
            )?,
            Some(14) => {
                let elem_ty = render_type(&expr[1], self.names, self.inline, None)?;
                let inner = self.emit_decode_expr(&expr[1], bytes, at, inv, None)?;
                let inner_move = self.move_mark(&expr[1], "_val", None);
                let item_move = self.move_mark(&expr[1], "_item", None);
                writeln!(
                    s,
                    "    let _n = runner.client.key_take_count({bytes}, mut {at}, {inv})?\n\
                     \x20   let mut _items: List[{elem_ty}] = list.with_capacity(int.widen(_n))\n\
                     \x20   for _ in 0u64 .. int.widen(_n) {{\n\
                     \x20       let _item = {{\n{inner}            {inner_move}\n        }}\n\
                     \x20       list.push(mut _items, {item_move})\n\
                     \x20   }}\n\
                     \x20   let _val = take _items"
                )?;
            }
            Some(15) => {
                let k_ty = render_type(&expr[1], self.names, self.inline, None)?;
                let v_ty = render_type(&expr[2], self.names, self.inline, None)?;
                let kd = self.emit_decode_expr(&expr[1], bytes, at, inv, None)?;
                let vd = self.emit_decode_expr(&expr[2], bytes, at, inv, None)?;
                let km = self.move_mark(&expr[1], "_val", None);
                let vm = self.move_mark(&expr[2], "_val", None);
                let mk_arg = self.move_mark(&expr[1], "_mk", None);
                let mv_arg = self.move_mark(&expr[2], "_mv", None);
                writeln!(
                    s,
                    "    let _n = runner.client.key_take_count({bytes}, mut {at}, {inv})?\n\
                     \x20   let mut _entries: Map[{k_ty}, {v_ty}] = map.new()\n\
                     \x20   for _ in 0u64 .. int.widen(_n) {{\n\
                     \x20       let _ks = {at}\n\
                     \x20       let _mk = {{\n{kd}            {km}\n        }}\n\
                     \x20       if map.contains(_entries, _mk) {{\n\
                     \x20           return Error(Duplicate(_ks))\n\
                     \x20       }}\n\
                     \x20       let _mv = {{\n{vd}            {vm}\n        }}\n\
                     \x20       map.insert(mut _entries, {mk_arg}, {mv_arg})\n\
                     \x20   }}\n\
                     \x20   let _val = take _entries"
                )?;
            }
            Some(16) => {
                let inner_ty = render_type(&expr[1], self.names, self.inline, owner)?;
                let inner = self.emit_decode_expr(&expr[1], bytes, at, inv, owner)?;
                let inner_move = self.move_mark(&expr[1], "_val", owner);
                writeln!(
                    s,
                    "    let _ts = {at}\n\
                     \x20   let _tag = runner.client.key_take_count({bytes}, mut {at}, {inv})?\n\
                     \x20   let _val: Option[{inner_ty}] = match _tag {{\n\
                     \x20       0u32 => None,\n\
                     \x20       1u32 => {{\n{inner}            Some({inner_move})\n        }},\n\
                     \x20       _ => return Error(Invalid(_ts)),\n\
                     \x20   }}"
                )?;
            }
            Some(17) => {
                let ok_ty = render_type(&expr[1], self.names, self.inline, owner)?;
                let err_ty = render_type(&expr[2], self.names, self.inline, owner)?;
                let ok = self.emit_decode_expr(&expr[1], bytes, at, inv, owner)?;
                let err = self.emit_decode_expr(&expr[2], bytes, at, inv, owner)?;
                let ok_move = self.move_mark(&expr[1], "_val", owner);
                let err_move = self.move_mark(&expr[2], "_val", owner);
                writeln!(
                    s,
                    "    let _ts = {at}\n\
                     \x20   let _tag = runner.client.key_take_count({bytes}, mut {at}, {inv})?\n\
                     \x20   let _val: Result[{ok_ty}, {err_ty}] = match _tag {{\n\
                     \x20       0u32 => {{\n{ok}            Ok({ok_move})\n        }},\n\
                     \x20       1u32 => {{\n{err}            Error({err_move})\n        }},\n\
                     \x20       _ => return Error(Invalid(_ts)),\n\
                     \x20   }}"
                )?;
            }
            Some(18) => {
                let parts = array(&expr[1])?;
                if parts.is_empty() {
                    writeln!(s, "    let _val = ()")?;
                } else if parts.len() == 1 {
                    return self.emit_decode_expr(&parts[0], bytes, at, inv, owner);
                } else {
                    let mut names = Vec::with_capacity(parts.len());
                    for (pi, part) in parts.iter().enumerate() {
                        let sub = self.emit_decode_expr(part, bytes, at, inv, owner)?;
                        let inner_move = self.move_mark(part, "_val", owner);
                        writeln!(s, "    let _t{pi} = {{\n{sub}        {inner_move}\n    }}")?;
                        names.push(self.move_mark(part, &format!("_t{pi}"), owner));
                    }
                    writeln!(s, "    let _val = ({})", names.join(", "))?;
                }
            }
            Some(19) => {
                let target = usize::try_from(expr[1].as_u64().ok_or("invalid codec reference")?)?;
                self.ensure_def_helpers(target)?;
                let stem = self.stem;
                let recursive = owner.is_some_and(|o| o == target || self.inline[target][o]);
                if recursive {
                    writeln!(
                        s,
                        "    let _val = box.new(dec_key_{stem}_d{target}({bytes}, mut {at}, {inv})?)"
                    )?;
                } else {
                    writeln!(
                        s,
                        "    let _val = dec_key_{stem}_d{target}({bytes}, mut {at}, {inv})?"
                    )?;
                }
            }
            Some(20) => writeln!(s, "    return Error(Invalid({at}))")?,
            Some(21) => {
                let inner_inv = format!("(!{inv})");
                let inner = self.emit_decode_expr(&expr[1], bytes, at, &inner_inv, owner)?;
                let inner_move = self.move_mark(&expr[1], "_val", owner);
                let field_move = self.move_mark(&expr[1], "_inner", owner);
                writeln!(
                    s,
                    "    let _inner = {{\n{inner}        {inner_move}\n    }}\n\
                     \x20   let _val = std.codec.Desc(value: {field_move})"
                )?;
            }
            _ => return Err("invalid codec opcode".into()),
        }
        Ok(s)
    }
}
