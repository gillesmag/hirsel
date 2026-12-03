//! A closed type's row closure, built once per program and copied into each body.
//!
//! Bodies are lowered into modules of their own, so every body that first names a
//! closed row runs the row's layout and every hook layout gives it (its finalizer,
//! clone and codec makers, a tuple's codec), all again. A row's closure is the same in
//! every body (one name is one closure, FORM #109); only its numbering differs. This
//! cache keeps the closure as a fresh emitter builds it, from empty, and copies it into
//! a body whose module holds none of it, numbered after the body's own rows.
//!
//! A build's output is a function of its types alone: one interner numbers every
//! signature it makes, a found instance keeps the signature it was made with, a hook
//! maker fails or not by its type, and the pending recipes are extended before a copy,
//! so the build's own extensions cover its own rows. A module that already holds some
//! of the closure's rows, instances or signatures (each found by the key the build looks
//! it up by) holds everything the build would make for them, since it made or copied
//! them the same way; the build in that module finds each held item where the fresh
//! build made it and makes every other item in the fresh build's order. So the copy maps
//! each held item to the module's and adds the rest in closure order, naming the
//! module's items: a module holding none of them takes the closure numbered past its
//! own. A held item whose content is not the closure's, mapped (a signature a body
//! installed, say), or a module that refused a layout, takes the build instead.

use super::Emitter;
use super::scalar_abi::SignatureAbi;
use crate::Program;
use crate::types::*;
use hirsel_core_ir::{FuncId, InstanceKey, Param, PlaceTy, SigId, Signature, TypeId};
use hirsel_core_layout::{FuncRef, Recipe, Row, Shape, TypeRef};
use std::sync::Arc;

/// The program's closed row closures, by row name: the name the module interns the
/// row by, so one key is one closure.
#[derive(Default)]
pub(crate) struct RowClosures {
    built: std::sync::Mutex<rustc_hash::FxHashMap<String, Entry>>,
    /// Hook-free shapes built from the immutable program arena's rigid parameters.
    open: std::sync::Mutex<rustc_hash::FxHashMap<TyId, Arc<Closure>>>,
    /// Every body builds every row it names (`Program::build_rows_fresh`).
    fresh: bool,
}

enum Entry {
    /// Named once and built in place: a type most programs name in one body only is
    /// not built twice.
    Seen,
    /// The closure, or None when a fresh build is refused or reaches generic or body
    /// state.
    Built(Option<Arc<Closure>>),
}

/// What a module holds before a first naming builds a row in place.
struct Mark {
    rows: usize,
    signatures: usize,
    instances: usize,
    functions: usize,
    /// The sizes of the instance, definition-row, program-type-row and signature
    /// maps.
    maps: [usize; 4],
    body_state: [usize; 13],
}

/// What a fresh emitter holds after building one type's row, numbered from 0. Function
/// `i` is instance `i`, and every function and signature is interned by its key.
struct Closure {
    row: TypeRef,
    types: Vec<Row>,
    /// Precomputed [`Shape::numbered`] per entry in `types`.
    numbered: Vec<bool>,
    signatures: Vec<Signature>,
    /// Each signature's interner convention, by signature.
    conventions: Vec<SignatureAbi>,
    instances: Vec<InstanceKey>,
    functions: Vec<hirsel_core_ir::Function>,
    rows: Vec<(usize, FuncId)>,
    program_type_rows: Vec<(TyId, TypeId)>,
    source_signatures: Vec<SigId>,
    /// The recipes of the first rows of `types`, as the build ended with them.
    recipes: Vec<hirsel_core_layout::RecipeRow>,
    /// Precomputed [`Recipe::names_row`] per entry in `recipes`.
    recipe_names_row: Vec<bool>,
    /// The argument-free instances and row-free signatures, which a module may hold
    /// without holding a row of the closure.
    open_instances: Vec<usize>,
    open_signatures: Vec<usize>,
}

impl Emitter {
    /// The row of closed `ty`, which no row of the module is named for yet.
    pub(super) fn closed_row(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        mut ty: TyId,
    ) -> Option<TypeRef> {
        while let TyKind::Anchored(x, _) = *t.kind(ty) {
            ty = x;
        }
        if p.row_closures.fresh {
            return self.shaped(p, t, |s| s.shape(ty));
        }
        if has_param(t, ty) {
            return self.open_row(p, t, ty);
        }
        enum Lookup {
            Hit(TypeRef),
            Built(Option<Arc<Closure>>),
            First(String),
            Second(String),
        }
        let lookup = crate::decls::with_layout_name(&p.decls, &*t, ty, |name| {
            if let Some(&row) = self.types.get(name.as_ref()) {
                return Lookup::Hit(row);
            }
            let mut built = p.row_closures.built.lock().unwrap();
            if let Some(entry) = built.get(name.as_ref()) {
                return match entry {
                    Entry::Built(closure) => Lookup::Built(closure.clone()),
                    Entry::Seen => Lookup::Second(name.into_owned()),
                };
            }
            let key = name.into_owned();
            built.insert(key.clone(), Entry::Seen);
            Lookup::First(key)
        });
        let closure = match lookup {
            Lookup::Hit(row) => return Some(row),
            Lookup::First(key) => {
                // Built in place. When that build found nothing the module held, what it
                // added is the fresh build numbered past the module's own: the closure,
                // with no second build at the next naming.
                let mark = self.mark();
                let row = self.shaped(p, t, |s| s.shape(ty))?;
                if let Some(closure) = self.added_closure(&mark, row)
                    && let Some(entry @ Entry::Seen) =
                        p.row_closures.built.lock().unwrap().get_mut(&key)
                {
                    *entry = Entry::Built(Some(Arc::new(closure)));
                }
                return Some(row);
            }
            // Built outside the lock: the build names other rows, whose closures it may
            // look up. Two bodies building one closure at once build the same one. A
            // refused build stays refused, as the same types refuse it again.
            Lookup::Second(key) => {
                let closure = Closure::build(p, &mut *t, ty).map(Arc::new);
                p.row_closures
                    .built
                    .lock()
                    .unwrap()
                    .insert(key, Entry::Built(closure.clone()));
                closure
            }
            Lookup::Built(closure) => closure,
        };
        closure
            .and_then(|c| self.install_closure(p, &c))
            .or_else(|| self.shaped(p, t, |s| s.shape(ty)))
    }

    /// The physical shape of a rigid parameter is independent of the current
    /// function's bounds. Template and codec recipes are still collected by
    /// type_row in the caller's context. Only an isolated, hook-free shape
    /// build can be shared this way.
    fn open_row(&mut self, p: &Program, t: &mut impl TyRead, ty: TyId) -> Option<TypeRef> {
        if ty.0 as usize >= p.types.len() {
            return self.shaped(p, t, |s| s.shape(ty));
        }
        let held = crate::decls::with_layout_name(&p.decls, t, ty, |name| {
            self.types.get(name.as_ref()).copied()
        });
        if held.is_some() {
            return held;
        }
        let cached = p.row_closures.open.lock().unwrap().get(&ty).cloned();
        if let Some(closure) = cached {
            if let Some(row) = self.install_closure(p, &closure) {
                return Some(row);
            }
            return self.shaped(p, t, |s| s.shape(ty));
        }
        let mark = self.mark();
        let row = self.shaped(p, t, |s| s.shape(ty))?;
        if self.module.types[mark.rows..].iter().all(|s| {
            s.finalizer.is_none() && s.clone.is_none() && s.codec.is_none() && s.key_codec.is_none()
        }) && let Some(closure) = self.added_closure(&mark, row)
            && closure.functions.is_empty()
        {
            p.row_closures
                .open
                .lock()
                .unwrap()
                .entry(ty)
                .or_insert_with(|| Arc::new(closure));
        }
        Some(row)
    }

    fn install_closure(&mut self, p: &Program, c: &Closure) -> Option<TypeRef> {
        if self.holds_none_of(c) {
            self.recipes_ready(p, c).then(|| self.copy_closure(c))
        } else {
            self.copy_over(p, c)
        }
    }

    /// The module holds nothing the closure's fresh build would have found in it.
    fn holds_none_of(&self, c: &Closure) -> bool {
        if self.module.types.is_empty()
            && self.module.functions.is_empty()
            && self.module.signatures.is_empty()
        {
            return true;
        }
        (self.types.is_empty() || c.types.iter().all(|s| !self.types.contains_key(&s.name)))
            && (self.rows.is_empty() || c.rows.iter().all(|(f, _)| !self.rows.contains_key(f)))
            && (self.module.functions.is_empty()
                || c.open_instances
                    .iter()
                    .all(|&i| self.find_func(&c.instances[i]).is_none()))
            && (self.module.signatures.is_empty()
                || c.open_signatures.iter().all(|&i| {
                    self.source_signatures
                        .find(&self.module, &c.signatures[i], &c.conventions[i])
                        .is_none()
                }))
    }

    fn mark(&self) -> Mark {
        Mark {
            rows: self.module.types.len(),
            signatures: self.module.signatures.len(),
            instances: self.module.instances.len(),
            functions: self.module.functions.len(),
            maps: self.maps(),
            body_state: self.body_state(),
        }
    }

    fn maps(&self) -> [usize; 4] {
        [
            self.funcs.len(),
            self.rows.len(),
            self.program_type_rows.len(),
            self.source_signatures.signatures.len(),
        ]
    }

    /// The sizes of the state `Closure::build` refuses a closure for reaching.
    fn body_state(&self) -> [usize; 13] {
        [
            self.generic_rows.len(),
            self.generic_names.len(),
            self.generic_codecs.len(),
            self.generic_calls.len(),
            self.items.len(),
            self.statics.len(),
            self.constant_statics.len(),
            self.computed_statics.len(),
            self.callable_adapters.len(),
            self.module.items.len(),
            self.module.statics.len(),
            self.module.code_variants.len(),
            self.module.step_free.len(),
        ]
    }

    /// What the build in place of `row` added after `m`, numbered from 0: the closure
    /// a fresh build makes, as the module held none of it. None when an added item
    /// names one the module held before `m` (the module held part of the closure), or
    /// when `Closure::build` would refuse the closure.
    fn added_closure(&self, m: &Mark, row: TypeRef) -> Option<Closure> {
        let (rows, signatures) = (m.rows as u32, m.signatures as u32);
        let (instances, functions) = (m.instances as u32, m.functions as u32);
        let n = self.module.functions.len() - m.functions;
        if self.refused
            || (row.0 as usize) < m.rows
            || self.body_state() != m.body_state
            || self.module.instances.len() - m.instances != n
        {
            return None;
        }
        let held = std::cell::Cell::new(false);
        let below = |x: u32, base: u32| {
            held.set(held.get() || x < base);
            x.wrapping_sub(base)
        };
        let unbound = |f: &Option<FuncRef>| f.is_some_and(|f| f.0 == u32::MAX);
        let mut types = Vec::with_capacity(self.module.types.len() - m.rows);
        let mut numbered = Vec::with_capacity(self.module.types.len() - m.rows);
        for s in &self.module.types[m.rows..] {
            if unbound(&s.finalizer)
                || unbound(&s.clone)
                || unbound(&s.codec)
                || unbound(&s.key_codec)
            {
                return None;
            }
            let is_numbered = s.numbered();
            numbered.push(is_numbered);
            if !is_numbered {
                types.push(Row::clone(s));
                continue;
            }
            let mut s = Shape::clone(s);
            s.map_refs(&mut |r| TypeRef(below(r.0, rows)));
            for f in [
                &mut s.finalizer,
                &mut s.clone,
                &mut s.codec,
                &mut s.key_codec,
            ]
            .into_iter()
            .flatten()
            {
                f.0 = below(f.0, functions);
            }
            types.push(Row::new(s));
        }
        let signatures_added: Vec<Signature> = self.module.signatures[m.signatures..]
            .iter()
            .map(|s| map_rows(s, |r| TypeId(below(r.0, rows))))
            .collect();
        let instances_added: Vec<InstanceKey> = self.module.instances[m.instances..]
            .iter()
            .map(|k| InstanceKey {
                definition: k.definition.clone(),
                arguments: k
                    .arguments
                    .iter()
                    .map(|a| TypeId(below(a.0, rows)))
                    .collect(),
                dictionaries: k.dictionaries.clone(),
            })
            .collect();
        let mut functions_added = Vec::with_capacity(n);
        let mut source_signatures = Vec::with_capacity(n);
        for (i, f) in self.module.functions[m.functions..].iter().enumerate() {
            let id = FuncId(functions + i as u32);
            if f.body.is_some() || f.instance.0 != instances + i as u32 {
                return None;
            }
            source_signatures.push(SigId(below(self.source_signatures.get(id)?.0, signatures)));
            functions_added.push(hirsel_core_ir::Function {
                instance: hirsel_core_ir::InstanceId(i as u32),
                signature: SigId(below(f.signature.0, signatures)),
                body: None,
                versioned: f.versioned,
                cold: f.cold,
                pack_export: f.pack_export,
            });
        }
        // The maps only gain entries, each added function's under its instance: every
        // added function and signature is interned, as a fresh build leaves them. A
        // map that gained nothing is not searched.
        let [funcs, defined, typed, interned] = m.maps;
        let now = self.maps();
        if now[0] - funcs != n || now[3] - interned != signatures_added.len() {
            return None;
        }
        let conventions = if now[3] > interned {
            self.source_signatures
                .conventions
                .get(m.signatures..m.signatures + signatures_added.len())?
                .to_vec()
        } else {
            vec![]
        };
        // An added entry naming a row or function held before `m` is the module's.
        let rows_added: Vec<(usize, FuncId)> = if now[1] > defined {
            self.rows
                .iter()
                .filter(|(_, f)| f.0 >= functions)
                .map(|(&d, f)| (d, FuncId(f.0 - functions)))
                .collect()
        } else {
            vec![]
        };
        let program_type_rows: Vec<(TyId, TypeId)> = if now[2] > typed {
            self.program_type_rows
                .iter()
                .filter(|(_, r)| r.0 >= rows)
                .map(|(&ty, r)| (ty, TypeId(r.0 - rows)))
                .collect()
        } else {
            vec![]
        };
        if rows_added.len() != now[1] - defined || program_type_rows.len() != now[2] - typed {
            return None;
        }
        let raw_recipes = self.recipes.get(m.rows..).unwrap_or_default();
        let mut recipes = Vec::with_capacity(raw_recipes.len());
        let mut recipe_names_row = Vec::with_capacity(raw_recipes.len());
        for (i, r) in raw_recipes.iter().enumerate() {
            if r.drop.as_ref().and_then(|d| d.finalizer) != self.module.types[m.rows + i].finalizer
            {
                return None;
            }
            let has_fin = r.drop.as_ref().is_some_and(|d| d.finalizer.is_some());
            let names = r.names_row() || has_fin;
            recipe_names_row.push(names);
            if !names {
                recipes.push(Arc::clone(r));
                continue;
            }
            let mut r = Recipe::clone(r);
            r.map_refs(|x| TypeRef(below(x.0, rows)));
            if let Some(d) = &mut r.drop
                && let Some(f) = &mut d.finalizer
            {
                f.0 = below(f.0, functions);
            }
            recipes.push(Arc::new(r));
        }
        if held.get() {
            return None;
        }
        Some(Closure {
            row: TypeRef(row.0 - rows),
            types,
            numbered,
            open_signatures: (0..signatures_added.len())
                .filter(|&i| names_no_row(&signatures_added[i]))
                .collect(),
            signatures: signatures_added,
            conventions,
            open_instances: (0..instances_added.len())
                .filter(|&i| instances_added[i].arguments.is_empty())
                .collect(),
            instances: instances_added,
            functions: functions_added,
            rows: rows_added,
            program_type_rows,
            source_signatures,
            recipes,
            recipe_names_row,
        })
    }

    /// The closure in a module holding some of it: each held row, instance and
    /// signature is the module's, found by the key the build finds it by, and the rest
    /// are added in closure order. None, leaving the build to run, when a held item's
    /// content is not the closure's mapped onto the module, or the module refused a
    /// layout (whose rows it took back, leaving what named them).
    fn copy_over(&mut self, p: &Program, c: &Closure) -> Option<TypeRef> {
        crate::cost_scope!("phase", "row closure overlap copy");
        if self.refused || !self.recipes_ready(p, c) {
            return None;
        }
        let rows = self.module.types.len() as u32;
        let signatures = self.module.signatures.len() as u32;
        let functions = self.module.functions.len() as u32;
        let instances = self.module.instances.len() as u32;
        let (mut next, mut fresh_rows) = (rows, vec![]);
        let at: Vec<TypeRef> = c
            .types
            .iter()
            .enumerate()
            .map(|(i, s)| {
                self.types.get(&s.name).copied().unwrap_or_else(|| {
                    fresh_rows.push(i);
                    next += 1;
                    TypeRef(next - 1)
                })
            })
            .collect();
        let row = |r: TypeId| TypeId(at[r.index()].0);
        let held = |r: TypeId| at[r.index()].0 < rows;
        // An instance or signature naming an added row is not the module's: only one
        // naming held rows alone is looked up.
        let (mut next, mut fresh_signatures) = (signatures, vec![]);
        let sig_at: Vec<SigId> = c
            .signatures
            .iter()
            .zip(&c.conventions)
            .map(|(s, abi)| {
                let mapped = map_rows(s, row);
                let found = places(s)
                    .all(held)
                    .then(|| self.source_signatures.find(&self.module, &mapped, abi))
                    .flatten();
                match found {
                    Some(id) => id,
                    None => {
                        fresh_signatures.push((mapped, abi.clone()));
                        next += 1;
                        SigId(next - 1)
                    }
                }
            })
            .collect();
        let (mut next, mut fresh_functions) = (functions, vec![]);
        let mut arg_buf = Vec::new();
        let func_at: Vec<FuncId> = c
            .instances
            .iter()
            .enumerate()
            .map(|(i, k)| {
                arg_buf.clear();
                arg_buf.extend(k.arguments.iter().map(|&a| row(a)));
                let found = k
                    .arguments
                    .iter()
                    .all(|&a| held(a))
                    .then(|| self.find_func_parts(&k.definition, &arg_buf, &k.dictionaries))
                    .flatten();
                match found {
                    Some(f) => f,
                    None => {
                        let key = InstanceKey {
                            definition: k.definition.clone(),
                            arguments: arg_buf.clone(),
                            dictionaries: k.dictionaries.clone(),
                        };
                        fresh_functions.push((i, key));
                        next += 1;
                        FuncId(next - 1)
                    }
                }
            })
            .collect();
        let shape = |i: usize| {
            if !c.numbered[i] {
                return Row::clone(&c.types[i]);
            }
            let mut s = Shape::clone(&c.types[i]);
            s.map_refs(&mut |r| at[r.index()]);
            for hook in [
                &mut s.finalizer,
                &mut s.clone,
                &mut s.codec,
                &mut s.key_codec,
            ] {
                if let Some(f) = hook {
                    *f = FuncRef(func_at[f.0 as usize].0);
                }
            }
            Row::new(s)
        };
        // A held row is the closure's by its name: in a module that took no row back
        // (`refused`), the rows it names are held under the closure's names. Its hooks
        // are the functions the closure's map to.
        let hook = |f: Option<FuncRef>| f.map(|f| FuncRef(func_at[f.0 as usize].0));
        let held_rows_agree = (0..c.types.len()).filter(|&i| at[i].0 < rows).all(|i| {
            let (s, own) = (&c.types[i], &self.module.types[at[i].index()]);
            hook(s.finalizer) == own.finalizer
                && hook(s.clone) == own.clone
                && hook(s.codec) == own.codec
                && hook(s.key_codec) == own.key_codec
        });
        let held_functions_agree = (0..c.functions.len())
            .filter(|&i| func_at[i].0 < functions)
            .all(|i| {
                let (f, held) = (&c.functions[i], func_at[i]);
                let own = &self.module.functions[held.index()];
                own.signature == sig_at[f.signature.index()]
                    && own.versioned == f.versioned
                    && self.source_signatures.get(held)
                        == Some(sig_at[c.source_signatures[i].index()])
            });
        let held_rows_map_agrees = c
            .rows
            .iter()
            .all(|(f, func)| self.rows.get(f).is_none_or(|&g| g == func_at[func.index()]));
        if !(held_rows_agree && held_functions_agree && held_rows_map_agrees) {
            return None;
        }
        // The module's recipes reach its last row (`recipes_ready`); the fresh build's
        // covered its first rows, resolved by row name, and the added rows among them
        // come first in closure order.
        if !c.recipes.is_empty() {
            debug_assert_eq!(self.recipes.len(), rows as usize);
            for &i in fresh_rows.iter().take_while(|&&i| i < c.recipes.len()) {
                let r = &c.recipes[i];
                if !c.recipe_names_row[i] {
                    self.recipes.push(Arc::clone(r));
                    continue;
                }
                let mut r = Recipe::clone(r);
                r.map_refs(|x| at[x.index()]);
                if let Some(d) = &mut r.drop
                    && let Some(f) = &mut d.finalizer
                {
                    *f = FuncRef(func_at[f.0 as usize].0);
                }
                self.recipes.push(Arc::new(r));
            }
        }
        for ((sig, abi), id) in fresh_signatures.into_iter().zip(signatures..) {
            let id = SigId(id);
            self.source_signatures.insert_existing(id, &sig, abi);
            self.module.signatures.push(sig);
        }
        for ((i, key), n) in fresh_functions.into_iter().zip(0..) {
            let f = &c.functions[i];
            let id = FuncId(functions + n);
            self.module.instances.push(key);
            self.module.functions.push(hirsel_core_ir::Function {
                instance: hirsel_core_ir::InstanceId(instances + n),
                signature: sig_at[f.signature.index()],
                body: None,
                versioned: f.versioned,
                cold: f.cold,
                pack_export: f.pack_export,
            });
            self.source_signatures
                .remember(id, sig_at[c.source_signatures[i].index()]);
            self.insert_func(id);
        }
        for &i in &fresh_rows {
            let s = shape(i);
            self.types.insert(s.name.clone(), at[i]);
            self.module.types.push(s);
        }
        for &(f, func) in &c.rows {
            self.rows.entry(f).or_insert(func_at[func.index()]);
        }
        for &(ty, r) in &c.program_type_rows {
            self.program_type_rows.insert(ty, row(r));
        }
        Some(at[c.row.index()])
    }

    /// A build that reaches a recipe extends the module's pending recipes first, with
    /// the module's rows as they are: done here, once, before anything is copied. A
    /// refused extension leaves the build to run as before.
    fn recipes_ready(&mut self, p: &Program, c: &Closure) -> bool {
        let rows = self.module.types.len();
        if c.recipes.is_empty() || self.recipes.len() == rows {
            return true;
        }
        self.recipe(p, TypeId(rows as u32 - 1), rows).is_some()
    }

    fn copy_closure(&mut self, c: &Closure) -> TypeRef {
        let rows = self.module.types.len() as u32;
        let functions = self.module.functions.len() as u32;
        let instances = self.module.instances.len() as u32;
        let signatures = self.module.signatures.len() as u32;
        let row = |r: TypeId| TypeId(r.0 + rows);
        let function = |f: FuncId| FuncId(f.0 + functions);
        let signature = |s: SigId| SigId(s.0 + signatures);
        let key = |k: &InstanceKey| InstanceKey {
            definition: k.definition.clone(),
            arguments: k.arguments.iter().map(|&a| row(a)).collect(),
            dictionaries: k.dictionaries.clone(),
        };
        let shape_at = |i: usize| {
            if !c.numbered[i] || (rows == 0 && functions == 0) {
                return Row::clone(&c.types[i]);
            }
            let mut s = Shape::clone(&c.types[i]);
            s.map_refs(&mut |r| TypeRef(r.0 + rows));
            for f in [
                &mut s.finalizer,
                &mut s.clone,
                &mut s.codec,
                &mut s.key_codec,
            ]
            .into_iter()
            .flatten()
            {
                f.0 += functions;
            }
            Row::new(s)
        };
        self.module
            .signatures
            .extend(c.signatures.iter().map(|s| renumber(s, rows)));
        self.module.instances.extend(c.instances.iter().map(key));
        self.module
            .functions
            .extend(c.functions.iter().map(|f| hirsel_core_ir::Function {
                instance: hirsel_core_ir::InstanceId(f.instance.0 + instances),
                signature: signature(f.signature),
                body: None,
                versioned: f.versioned,
                cold: f.cold,
                pack_export: f.pack_export,
            }));
        // The fresh build's recipes covered its first rows, each made from those rows
        // alone and resolved by row name, as an extension over them here resolves
        // them: the module's recipes reach its last row (`recipes_ready`), so they are
        // the closure's, numbered past the module's.
        if !c.recipes.is_empty() {
            debug_assert_eq!(self.recipes.len(), rows as usize);
            self.recipes
                .extend(c.recipes.iter().enumerate().map(|(i, r)| {
                    if !c.recipe_names_row[i] || (rows == 0 && functions == 0) {
                        return Arc::clone(r);
                    }
                    let mut r = Recipe::clone(r);
                    r.map_refs(|x| TypeRef(x.0 + rows));
                    if let Some(d) = &mut r.drop
                        && let Some(f) = &mut d.finalizer
                    {
                        f.0 += functions;
                    }
                    Arc::new(r)
                }));
        }
        for i in 0..c.types.len() {
            let s = shape_at(i);
            self.types.insert(s.name.clone(), TypeRef(rows + i as u32));
            self.module.types.push(s);
        }
        for &(f, func) in &c.rows {
            self.rows.insert(f, function(func));
        }
        for &(ty, r) in &c.program_type_rows {
            self.program_type_rows.insert(ty, row(r));
        }
        for i in 0..c.instances.len() {
            let f = function(FuncId(i as u32));
            self.insert_func(f);
            self.source_signatures
                .remember(f, signature(c.source_signatures[i]));
        }
        for (i, abi) in c.conventions.iter().enumerate() {
            let id = signature(SigId(i as u32));
            self.source_signatures.insert_existing(
                id,
                &self.module.signatures[id.index()],
                abi.clone(),
            );
        }
        TypeRef(c.row.0 + rows)
    }
}

impl Closure {
    /// A fresh emitter's row of `ty`, or None when the copy would not be the build.
    fn build(p: &Program, t: &mut impl TyRead, ty: TyId) -> Option<Closure> {
        let mut e = Emitter::new();
        let row = e.shaped(p, t, |s| s.shape(ty))?;
        let reached_body_state = e.refused
            || !e.generic_rows.is_empty()
            || !e.generic_names.is_empty()
            || !e.generic_codecs.is_empty()
            || !e.generic_calls.is_empty()
            || !e.items.is_empty()
            || !e.statics.is_empty()
            || !e.constant_statics.is_empty()
            || !e.computed_statics.is_empty()
            || !e.callable_adapters.is_empty()
            || !e.module.items.is_empty()
            || !e.module.statics.is_empty()
            || !e.module.code_variants.is_empty()
            || !e.module.step_free.is_empty()
            || e.module.functions.iter().any(|f| f.body.is_some());
        let unbound = |f: &Option<FuncRef>| f.is_some_and(|f| f.0 == u32::MAX);
        if reached_body_state
            || e.module.types.iter().any(|s| {
                unbound(&s.finalizer)
                    || unbound(&s.clone)
                    || unbound(&s.codec)
                    || unbound(&s.key_codec)
            })
            || e.recipes.iter().enumerate().any(|(i, r)| {
                r.drop.as_ref().and_then(|d| d.finalizer) != e.module.types[i].finalizer
            })
        {
            return None;
        }
        let functions = e.module.functions.len();
        let interned = e.source_signatures.signatures.len() == e.module.signatures.len()
            && e.source_signatures.conventions.len() == e.module.signatures.len()
            && e.funcs.len() == functions
            && e.funcs
                .iter()
                .all(|&(_, f)| e.module.functions[f.index()].instance.index() == f.index());
        let source_signatures: Option<Vec<SigId>> = (0..functions)
            .map(|f| e.source_signatures.get(FuncId(f as u32)))
            .collect();
        let (true, Some(source_signatures)) = (interned, source_signatures) else {
            return None;
        };
        let open_instances = (0..e.module.instances.len())
            .filter(|&i| e.module.instances[i].arguments.is_empty())
            .collect();
        let open_signatures = (0..e.module.signatures.len())
            .filter(|&i| names_no_row(&e.module.signatures[i]))
            .collect();
        let numbered = e.module.types.iter().map(|s| s.numbered()).collect();
        let recipe_names_row = e
            .recipes
            .iter()
            .map(|r| r.names_row() || r.drop.as_ref().is_some_and(|d| d.finalizer.is_some()))
            .collect();
        Some(Closure {
            row,
            recipes: e.recipes,
            recipe_names_row,
            source_signatures,
            conventions: e.source_signatures.conventions,
            rows: e.rows.into_iter().collect(),
            program_type_rows: e.program_type_rows.into_iter().collect(),
            types: e.module.types,
            numbered,
            signatures: e.module.signatures,
            instances: e.module.instances,
            functions: e.module.functions,
            open_instances,
            open_signatures,
        })
    }
}

fn places(s: &Signature) -> impl Iterator<Item = TypeId> + '_ {
    s.params
        .iter()
        .filter_map(|p| match p {
            Param::Address {
                place: PlaceTy::Declared(r),
                ..
            } => Some(*r),
            _ => None,
        })
        .chain(s.dest)
}

fn names_no_row(s: &Signature) -> bool {
    places(s).next().is_none()
}

fn renumber(s: &Signature, rows: u32) -> Signature {
    map_rows(s, |r| TypeId(r.0 + rows))
}

fn map_rows(s: &Signature, row: impl Fn(TypeId) -> TypeId) -> Signature {
    let mut s = s.clone();
    for p in &mut s.params {
        if let Param::Address {
            place: PlaceTy::Declared(r),
            ..
        } = p
        {
            *r = row(*r);
        }
    }
    if let Some(d) = &mut s.dest {
        *d = row(*d);
    }
    s
}

impl Program<'_> {
    /// Build every row in each body that names it, copying no closure: the fresh build
    /// a copy stands for.
    pub fn build_rows_fresh(&mut self) {
        self.row_closures.fresh = true;
    }
}
