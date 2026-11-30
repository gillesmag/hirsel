use super::*;

impl FunctionEmitter<'_> {
    pub(in crate::core) fn call(
        &mut self,
        sig: &FnSig,
        callee: &Value,
        args: &[Value],
        attrs: &CallAttrs,
    ) -> Value {
        let flush = !self.neutral_step_call
            && !matches!(callee, Value::Global(name) if name.starts_with("llvm."));
        if flush {
            self.flush_steps();
        }
        let mut attrs = attrs.clone();
        attrs.step_neutral |= self.neutral_step_call;
        let op = Operation::Call(sig, callee, args, &attrs);
        let value = if sig.result.is_void() {
            self.effect(op);
            Value::Poison
        } else {
            self.emit(op)
        };
        if flush {
            self.reload_steps();
        }
        value
    }
    /// Declare `name` once and call it with `args` and `attrs`.
    pub(in crate::core) fn call_declared(
        &mut self,
        name: &str,
        result: Type,
        args: &[CArg],
        declared: FnAttrs,
        attrs: &CallAttrs,
    ) -> Value {
        let sig = FnSig::new(result, args.iter().map(|(p, _)| p.clone()).collect());
        self.items.declare(name, sig.clone(), declared);
        let values: Vec<_> = args.iter().map(|(_, v)| v.clone()).collect();
        self.call(&sig, &Value::global(name.to_owned()), &values, attrs)
    }
    /// A runtime entry with C argument extensions for this target. An `i1`
    /// result is a C `bool` and takes its extension too.
    pub(in crate::core) fn runtime(
        &mut self,
        symbol: native_import::Symbol,
        result: Type,
        args: &[CArg],
        attrs: &CallAttrs,
    ) -> Value {
        let name = symbol.name();
        let extension = if result == Type::I1 && name.starts_with("hirsel_core_") {
            abi::extension(self.abi.target, Ty::Scalar(Scalar::Bool))
        } else {
            Extension::None
        };
        self.runtime_returning(name, result, extension, args, attrs)
    }
    /// A runtime entry whose C `bool` result is a failure byte.
    pub(in crate::core) fn runtime_bool(
        &mut self,
        symbol: native_import::Symbol,
        args: &[CArg],
        attrs: &CallAttrs,
    ) -> Value {
        let extension = abi::extension(self.abi.target, Ty::Scalar(Scalar::Bool));
        self.runtime_returning(symbol.name(), Type::I8, extension, args, attrs)
    }
    fn runtime_returning(
        &mut self,
        name: &str,
        result: Type,
        extension: Extension,
        args: &[CArg],
        attrs: &CallAttrs,
    ) -> Value {
        let params = args.iter().map(|(p, _)| self.c_param(p.clone())).collect();
        let sig = FnSig {
            extension,
            ..FnSig::new(result, params)
        };
        self.items.declare(name, sig.clone(), FnAttrs::default());
        let values: Vec<_> = args.iter().map(|(_, v)| v.clone()).collect();
        self.call(&sig, &Value::global(name.to_owned()), &values, attrs)
    }
    pub(in crate::core) fn runtime_void(&mut self, symbol: native_import::Symbol, args: &[CArg]) {
        self.runtime(symbol, Type::Void, args, &CallAttrs::default());
    }

    pub(in crate::core) fn intrinsic_void(&mut self, name: &str, args: &[CArg]) {
        self.intrinsic_void_with_attrs(name, args, &CallAttrs::default());
    }

    pub(in crate::core) fn intrinsic_void_with_attrs(
        &mut self,
        name: &str,
        args: &[CArg],
        attrs: &CallAttrs,
    ) {
        self.runtime_returning(name, Type::Void, Extension::None, args, attrs);
    }

    pub(in crate::core) fn allocation(
        &mut self,
        name: native_import::Symbol,
        args: &[CArg],
    ) -> (Value, Value) {
        self.allocation_call(name, args, false)
    }
    pub(in crate::core) fn allocation_cold(
        &mut self,
        name: native_import::Symbol,
        args: &[CArg],
    ) -> (Value, Value) {
        self.allocation_call(name, args, true)
    }
    fn allocation_call(
        &mut self,
        name: native_import::Symbol,
        args: &[CArg],
        cold: bool,
    ) -> (Value, Value) {
        let grant = Type::structure([Type::Ptr, Type::I64, Type::I64]);
        let p = self.temp(grant.clone());
        let mut full = vec![(Parameter::sret(grant), p.clone())];
        full.extend_from_slice(args);
        let attrs = CallAttrs {
            cold,
            ..CallAttrs::default()
        };
        self.runtime(name, Type::Void, &full, &attrs);
        let pointer = self.load(&Type::Ptr, &p, 8);
        let available = self.offset(&p, 16);
        let available = self.load(&Type::I64, &available, 8);
        (pointer, available)
    }

    /// A runtime C argument under the target's extension rule. Call sites
    /// name a narrow argument's signedness as `Zero` or `Sign`; the rule
    /// decides whether the target extends it.
    pub(in crate::core) fn c_param(&self, mut p: Parameter) -> Parameter {
        let signed = p.extension == Extension::Sign;
        let t = match p.ty {
            Type::Int(1) => Some(Scalar::Bool),
            Type::Int(8) => Some(if signed { Scalar::I8 } else { Scalar::U8 }),
            Type::Int(16) => Some(if signed { Scalar::I16 } else { Scalar::U16 }),
            _ => None,
        };
        if let Some(t) = t {
            p.extension = extension(self.abi.target, Ty::Scalar(t));
        }
        p
    }
}
