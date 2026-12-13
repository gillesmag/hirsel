use crate::apple_records::{IOS, IOS_SIMULATOR, MACOS};

pub struct AppleRecord {
    pub family: &'static str,
    pub triple: &'static str,
    pub floor: &'static str,
    pub macho_platform: u32,
    pub platform_version_name: &'static str,
    pub llvm_os: &'static str,
    pub llvm_environment: &'static str,
    pub deployment_env: &'static str,
    pub swiftpm_platform: &'static str,
    pub xcframework_slice: &'static str,
    pub cpu: &'static str,
    pub cranelift_features: &'static [&'static str],
    pub llvm_triple: &'static str,
    pub cranelift_triple: &'static str,
    pub macho_minos: u32,
}

impl AppleRecord {
    pub const fn platform_version_args(&self) -> [&'static str; 4] {
        [
            "-platform_version",
            self.platform_version_name,
            self.floor,
            self.floor,
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize)]
pub enum OutputKind {
    #[default]
    Executable,
    StaticLibrary,
    Module,
}

impl std::str::FromStr for OutputKind {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "exe" => Ok(Self::Executable),
            "staticlib" => Ok(Self::StaticLibrary),
            "module" => Ok(Self::Module),
            _ => Err("--emit expects exe, staticlib or module"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Target {
    X86_64Linux,
    Aarch64Linux,
    Aarch64Darwin,
    Aarch64Ios,
    Aarch64IosSim,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum BuildTarget {
    Native(Target),
    Wasm32,
}

impl From<Target> for BuildTarget {
    fn from(target: Target) -> Self {
        Self::Native(target)
    }
}

impl BuildTarget {
    pub const ALL: [Self; 6] = [
        Self::Native(Target::X86_64Linux),
        Self::Native(Target::Aarch64Linux),
        Self::Native(Target::Aarch64Darwin),
        Self::Native(Target::Aarch64Ios),
        Self::Native(Target::Aarch64IosSim),
        Self::Wasm32,
    ];

    pub fn from_cli(spelling: &str) -> Option<Self> {
        if spelling == "wasm32" || spelling == Self::Wasm32.triple() {
            Some(Self::Wasm32)
        } else {
            Target::from_triple(spelling).map(Self::Native)
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Native(target) => target.index(),
            Self::Wasm32 => Target::ALL.len(),
        }
    }

    pub const fn triple(self) -> &'static str {
        match self {
            Self::Native(target) => target.triple(),
            Self::Wasm32 => "wasm32-unknown-unknown",
        }
    }

    pub const fn llvm_triple(self) -> &'static str {
        match self {
            Self::Native(target) => target.llvm_triple(),
            Self::Wasm32 => "wasm32-unknown-unknown",
        }
    }

    pub const fn cpu(self) -> &'static str {
        match self {
            Self::Native(target) => target.cpu(),
            Self::Wasm32 => "mvp",
        }
    }

    pub fn llvm_features(self) -> String {
        match self {
            Self::Native(target) => target.llvm_features(),
            Self::Wasm32 => "+sign-ext,+bulk-memory,+nontrapping-fptoint,+simd128".into(),
        }
    }

    pub const fn physical_layout(self) -> crate::PhysicalLayout {
        match self {
            Self::Native(_) => crate::PhysicalLayout::Native64,
            Self::Wasm32 => crate::PhysicalLayout::Wasm32,
        }
    }

    pub const fn layout_id(self) -> &'static str {
        match self {
            Self::Native(_) => "form-le64-v1",
            Self::Wasm32 => "form-wasm32-v1",
        }
    }

    pub const fn source_os(self) -> &'static str {
        match self {
            Self::Native(target) => match target.os() {
                Os::Linux => "Linux",
                Os::Macos => "Macos",
                Os::Ios => "Ios",
            },
            Self::Wasm32 => "Freestanding",
        }
    }

    pub const fn source_arch(self) -> &'static str {
        match self {
            Self::Native(target) => match target.arch() {
                Arch::X86_64 => "X86_64",
                Arch::Aarch64 => "Aarch64",
            },
            Self::Wasm32 => "Wasm32",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Os {
    Linux,
    Macos,
    Ios,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectFormat {
    Elf,
    MachO,
}

impl Target {
    pub const ALL: [Self; 5] = [
        Self::X86_64Linux,
        Self::Aarch64Linux,
        Self::Aarch64Darwin,
        Self::Aarch64Ios,
        Self::Aarch64IosSim,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn from_triple(triple: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|target| target.triple() == triple)
    }

    pub fn admits(self, output: OutputKind) -> Result<(), &'static str> {
        match (self, output) {
            (_, OutputKind::StaticLibrary)
            | (
                Self::X86_64Linux | Self::Aarch64Linux | Self::Aarch64Darwin,
                OutputKind::Executable | OutputKind::Module,
            ) => Ok(()),
            (Self::Aarch64Ios | Self::Aarch64IosSim, OutputKind::Module) => {
                Err("iOS requires prelinked images (docs/spec/packing.md PACK-5)")
            }
            (Self::Aarch64Ios | Self::Aarch64IosSim, OutputKind::Executable) => {
                Err("iOS executables require an Xcode-signed app bundle (docs/spec/embed.md)")
            }
        }
    }

    pub const fn triple(self) -> &'static str {
        match self {
            Self::X86_64Linux => "x86_64-unknown-linux-gnu",
            Self::Aarch64Linux => "aarch64-unknown-linux-gnu",
            Self::Aarch64Darwin => MACOS.triple,
            Self::Aarch64Ios => IOS.triple,
            Self::Aarch64IosSim => IOS_SIMULATOR.triple,
        }
    }

    pub const fn apple(self) -> Option<&'static AppleRecord> {
        match self {
            Self::X86_64Linux | Self::Aarch64Linux => None,
            Self::Aarch64Darwin => Some(&MACOS),
            Self::Aarch64Ios => Some(&IOS),
            Self::Aarch64IosSim => Some(&IOS_SIMULATOR),
        }
    }

    pub const fn llvm_triple(self) -> &'static str {
        match self.apple() {
            Some(apple) => apple.llvm_triple,
            None => self.triple(),
        }
    }

    pub const fn cranelift_triple(self) -> &'static str {
        match self.apple() {
            Some(apple) => apple.cranelift_triple,
            None => self.triple(),
        }
    }

    pub const fn arch(self) -> Arch {
        match self {
            Self::X86_64Linux => Arch::X86_64,
            Self::Aarch64Linux | Self::Aarch64Darwin | Self::Aarch64Ios | Self::Aarch64IosSim => {
                Arch::Aarch64
            }
        }
    }

    pub const fn os(self) -> Os {
        match self {
            Self::X86_64Linux | Self::Aarch64Linux => Os::Linux,
            Self::Aarch64Darwin => Os::Macos,
            Self::Aarch64Ios | Self::Aarch64IosSim => Os::Ios,
        }
    }

    pub const fn object_format(self) -> ObjectFormat {
        match self.os() {
            Os::Linux => ObjectFormat::Elf,
            Os::Macos | Os::Ios => ObjectFormat::MachO,
        }
    }

    pub const fn symbol_prefix(self) -> &'static str {
        match self.object_format() {
            ObjectFormat::Elf => "",
            ObjectFormat::MachO => "_",
        }
    }

    pub const fn page_log2(self) -> u8 {
        match self {
            Self::X86_64Linux | Self::Aarch64Linux => 12,
            Self::Aarch64Darwin | Self::Aarch64Ios | Self::Aarch64IosSim => 14,
        }
    }

    /// Keep LLVM's generic tuning. The named x86-64-v2 model splits unaligned
    /// AVX2 accesses in v3 functions even though their features allow them.
    /// The Apple CPU model implies the baseline LLVM features for the floor.
    pub const fn cpu(self) -> &'static str {
        match self {
            Self::X86_64Linux => "x86-64",
            Self::Aarch64Linux => "generic",
            Self::Aarch64Darwin => MACOS.cpu,
            Self::Aarch64Ios => IOS.cpu,
            Self::Aarch64IosSim => IOS_SIMULATOR.cpu,
        }
    }

    pub const fn context_register(self) -> &'static str {
        match self.arch() {
            Arch::X86_64 => "r15",
            Arch::Aarch64 => "x21",
        }
    }

    pub fn llvm_features(self) -> String {
        match self {
            Self::X86_64Linux => crate::isa::X86_64_BASE.llvm_function_features(),
            Self::Aarch64Linux => "+reserve-x21".into(),
            // LLVM 23's AArch64CodeLayoutOpt enables pair alignment in a
            // process-wide option when the first subtarget opts in. Even a
            // whole image must opt out, or later split parts can align to 64.
            Self::Aarch64Darwin | Self::Aarch64Ios | Self::Aarch64IosSim => {
                "+reserve-x21,-align-cmp-csel-pairs".into()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CAbi {
    /// System V x86-64 as clang implements it: the producer of a bool, 8-bit or
    /// 16-bit argument or result extends it to 32 bits; bits 32..63 are unset.
    SysV64,
    /// AAPCS64 (Linux): bits above the type width are unspecified, so the
    /// consumer extends.
    Aapcs64,
    /// Apple's arm64 convention: like `SysV64`, the caller extends arguments
    /// and the callee extends results to 32 bits.
    DarwinPcs,
}

/// The hidden context is the first declared C parameter. LLVM and Cranelift
/// put a special struct-return operand before the declared parameters. On Arm
/// that operand occupies x8 independently of the integer argument registers.
#[derive(Clone, Copy, Debug)]
pub struct ContextArgument {
    pub operand: usize,
    pub register: &'static str,
}

impl CAbi {
    pub const fn context_argument(self, indirect_result: bool) -> ContextArgument {
        ContextArgument {
            operand: indirect_result as usize,
            register: match (self, indirect_result) {
                (Self::SysV64, false) => "rdi",
                (Self::SysV64, true) => "rsi",
                (Self::Aapcs64 | Self::DarwinPcs, _) => "x0",
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CExtension {
    None,
    Zero,
    Sign,
}

impl Target {
    pub const fn c_abi(self) -> CAbi {
        match self {
            Self::X86_64Linux => CAbi::SysV64,
            Self::Aarch64Linux => CAbi::Aapcs64,
            Self::Aarch64Darwin | Self::Aarch64Ios | Self::Aarch64IosSim => CAbi::DarwinPcs,
        }
    }
}

pub fn c_extension(abi: CAbi, ty: crate::Ty) -> CExtension {
    use crate::Scalar as S;
    let crate::Ty::Scalar(scalar) = ty else {
        return CExtension::None;
    };
    match abi {
        CAbi::Aapcs64 => CExtension::None,
        CAbi::SysV64 | CAbi::DarwinPcs => match scalar {
            S::Bool | S::U8 | S::U16 => CExtension::Zero,
            S::I8 | S::I16 => CExtension::Sign,
            S::Char | S::I32 | S::I64 | S::U32 | S::U64 | S::F32 | S::F64 => CExtension::None,
        },
    }
}
