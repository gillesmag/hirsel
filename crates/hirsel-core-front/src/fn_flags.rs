//! Lazily-computed per-function dispatch flags so hot call sites avoid repeated
//! `DefPath` string comparisons.
use crate::Program;
use crate::decls::{Role, is_core_prelude};
use crate::types::TyKind;
use std::sync::atomic::{AtomicU32, Ordering};

const FN_COMPUTED: u32 = 1 << 31;

pub(crate) const FN_CORE: u32 = 1 << 0;
pub(crate) const FN_CORE_CODE_DISPATCH: u32 = 1 << 1;
pub(crate) const FN_CORE_EMIT: u32 = 1 << 2;
pub(crate) const FN_CORE_PUT: u32 = 1 << 3;
pub(crate) const FN_CORE_CODE_CALLABLE: u32 = 1 << 4;
pub(crate) const FN_CORE_CODE_BIND: u32 = 1 << 5;
pub(crate) const FN_CORE_CODE_DESCRIBE: u32 = 1 << 6;
pub(crate) const FN_STD_STORAGE_TO: u32 = 1 << 7;
pub(crate) const FN_STD_FORMAT_WRITE: u32 = 1 << 8;
pub(crate) const FN_CORE_LIST_WORD: u32 = 1 << 9;
pub(crate) const FN_CORE_LIST_PUSH: u32 = 1 << 10;
pub(crate) const FN_CORE_LIST_SET: u32 = 1 << 11;
pub(crate) const FN_CORE_MAP_INSERT: u32 = 1 << 12;
pub(crate) const FN_CORE_FLOW_STAGE: u32 = 1 << 13;
pub(crate) const FN_CORE_CLONE: u32 = 1 << 14;
pub(crate) const FN_CORE_BUILTIN_INTRINSIC: u32 = 1 << 15;
pub(crate) const FN_CORE_PREFETCH: u32 = 1 << 16;
pub(crate) const FN_CORE_SORT_ORDERED_COMPARISON: u32 = 1 << 17;
pub(crate) const FN_CORE_STRING_FROM: u32 = 1 << 18;
pub(crate) const FN_CORE_STRING_PUSH: u32 = 1 << 19;
pub(crate) const FN_STD_CODEC_OF: u32 = 1 << 20;
pub(crate) const FN_STD_KEY_CODEC_OF: u32 = 1 << 21;
pub(crate) const FN_CORE_ASSERT: u32 = 1 << 22;
pub(crate) const FN_CORE_UNWRAP: u32 = 1 << 23;
pub(crate) const FN_CORE_FAIL: u32 = 1 << 24;
pub(crate) const FN_WRITER_CALL: u32 = 1 << 25;
pub(crate) const FN_RUNNER_BOUND_ADAPTER: u32 = 1 << 26;
pub(crate) const FN_CORE_CLOSED: u32 = 1 << 27;
pub(crate) const FN_CORE_SLOT_PUSH: u32 = 1 << 28;
pub(crate) const FN_CALLABLE_HAS_ERROR: u32 = 1 << 29;
pub(crate) const FN_HAS_NON_VIEW_PARAM: u32 = 1 << 30;

impl Program<'_> {
    #[inline]
    pub(crate) fn fn_flags(&self, f: usize) -> u32 {
        let table = self
            .fn_flags
            .get_or_init(|| (0..self.fns.len()).map(|_| AtomicU32::new(0)).collect());
        let cached = table[f].load(Ordering::Relaxed);
        if cached & FN_COMPUTED != 0 {
            return cached;
        }
        let computed = self.compute_fn_flags(f) | FN_COMPUTED;
        table[f].store(computed, Ordering::Relaxed);
        computed
    }

    fn compute_fn_flags(&self, f: usize) -> u32 {
        let g = &self.fns[f];
        let path = &g.path;
        let mut flags = 0u32;

        if crate::types::mentions_error(&self.types, g.callable) {
            flags |= FN_CALLABLE_HAS_ERROR;
        }
        if g.params.iter().any(|p| p.mode != crate::Mode::View) {
            flags |= FN_HAS_NON_VIEW_PARAM;
        }

        if matches!(self.types.kind(g.result), TyKind::Adt(d, _)
            if is_core_prelude(&self.decls[d.index()].path, &["Result"]))
            && g.params.iter().any(|p| {
                matches!(self.types.kind(p.ty), TyKind::Adt(d, _)
                    if self.decls[d.index()].role == Some(Role::Writer))
            })
        {
            flags |= FN_WRITER_CALL;
        }

        let pkg = &path.0.package;
        let name = path.0.name.as_str();
        if pkg.name == "core" && pkg.version == "1" {
            flags |= FN_CORE;
            if let [module] = path.0.modules.as_slice() {
                match (module.as_str(), name) {
                    ("code", "dispatch") => flags |= FN_CORE_CODE_DISPATCH,
                    ("code", "callable") => flags |= FN_CORE_CODE_CALLABLE,
                    ("code", "bind") => flags |= FN_CORE_CODE_BIND,
                    ("code", "describe") => flags |= FN_CORE_CODE_DESCRIBE,
                    ("core", "emit") if g.body.is_none() => flags |= FN_CORE_EMIT,
                    ("dest", "put") if g.body.is_none() => flags |= FN_CORE_PUT,
                    ("list", "word_le" | "word_be") => flags |= FN_CORE_LIST_WORD,
                    ("list", "push") => flags |= FN_CORE_LIST_PUSH,
                    ("list", "set") => flags |= FN_CORE_LIST_SET,
                    ("list", "prefetch") | ("inline", "prefetch") => flags |= FN_CORE_PREFETCH,
                    ("map", "insert") => flags |= FN_CORE_MAP_INSERT,
                    ("flow", "stage") => flags |= FN_CORE_FLOW_STAGE,
                    ("core", "clone" | "clone_in") => flags |= FN_CORE_CLONE,
                    ("core", "assert") => flags |= FN_CORE_ASSERT,
                    ("option" | "result", "unwrap") => flags |= FN_CORE_UNWRAP,
                    ("core", "fail") => flags |= FN_CORE_FAIL,
                    ("string", "from") => flags |= FN_CORE_STRING_FROM,
                    ("string", "push") => flags |= FN_CORE_STRING_PUSH,
                    ("list", "sort_ordered_comparison") => flags |= FN_CORE_SORT_ORDERED_COMPARISON,
                    ("heap", "push") | ("deque", "push_front" | "push_back") => {
                        flags |= FN_CORE_SLOT_PUSH
                    }
                    _ => {}
                }
                if g.body.is_none()
                    && name != "work_steps"
                    && (matches!(
                        module.as_str(),
                        "int" | "char" | "float" | "span" | "seq" | "indexed" | "writer" | "text"
                    ) || (module == "core"
                        && matches!(
                            name,
                            "build_in"
                                | "build_stream_in"
                                | "finish"
                                | "finish_trim"
                                | "fail"
                                | "clone"
                                | "clone_in"
                        )))
                {
                    flags |= FN_CORE_BUILTIN_INTRINSIC;
                }
            }
            if g.body.is_none() && crate::body::closed(path).is_some() {
                flags |= FN_CORE_CLOSED;
            }
        } else if pkg.name == "std" {
            if let [module] = path.0.modules.as_slice() {
                if module == "codec" && name == "of" {
                    flags |= FN_STD_CODEC_OF;
                }
                if pkg.version == "1" {
                    match (module.as_str(), name) {
                        ("codec", "storage_to") => flags |= FN_STD_STORAGE_TO,
                        ("codec", "key_of") => flags |= FN_STD_KEY_CODEC_OF,
                        ("format", "write") => flags |= FN_STD_FORMAT_WRITE,
                        _ => {}
                    }
                }
            }
        } else if pkg.name == "runner"
            && pkg.version == "1"
            && path.0.modules == ["runner"]
            && name == "bound_adapter"
            && self.index.supplied_by_toolchain(pkg)
        {
            flags |= FN_RUNNER_BOUND_ADAPTER;
        }
        flags
    }
}
