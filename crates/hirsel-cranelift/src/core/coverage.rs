//! Coverage flag stores (`docs/coverage.md`, "Sites" and "The raw file"). A
//! coverage body owns one record in the `hirsel_cov` section: the header the
//! raw file format pins, then one zeroed byte per site. Its entry sets flag 0
//! when the body starts and each decision sets the flag of the arm it takes,
//! on the edge, before the jump. No CoreIR instruction can address a record.
use super::function::Function;
use super::*;
use c::coverage::{RECORD_HEADER, Sites};

/// Place a record (or the entry's padding) in the retained coverage section.
pub fn place_record(data: &mut DataDescription, format: hirsel_core_layout::ObjectFormat) {
    data.set_align(8);
    data.set_custom_section(c::coverage::section(format));
    // Mach-O retains the whole section with no_dead_strip. Setting a symbol
    // flag before Cranelift defines the data would mark the symbol undefined.
    data.set_used(match format {
        hirsel_core_layout::ObjectFormat::Elf => true,
        hirsel_core_layout::ObjectFormat::MachO => false,
    });
}

pub(super) struct Record {
    pub sites: Sites,
    pub data: cranelift_module::DataId,
}

pub(super) fn declare(
    object: &mut ObjectModule,
    input: &c::Module,
    function: c::FuncId,
    format: hirsel_core_layout::ObjectFormat,
) -> Result<Option<Record>> {
    let Some(sites) = c::coverage::sites(input, function).map_err(error)? else {
        return Ok(None);
    };
    let mut data = DataDescription::new();
    data.define(sites.record().into_boxed_slice());
    place_record(&mut data, format);
    let id = object.declare_anonymous_data(true, false).map_err(error)?;
    object.define_data(id, &data).map_err(error)?;
    Ok(Some(Record { sites, data: id }))
}

pub(super) struct Flags {
    decisions: Vec<Option<u32>>,
    table: ir::GlobalValue,
}

impl Flags {
    pub fn new(record: &Record, object: &mut ObjectModule, func: &mut ir::Function) -> Self {
        Self {
            decisions: record.sites.decisions.clone(),
            table: object.declare_data_in_func(record.data, func),
        }
    }
}

impl Function<'_, '_, '_> {
    pub fn decision(&self, block: usize) -> Option<u32> {
        self.coverage.as_ref()?.decisions[block]
    }

    pub fn set_flag(&mut self, flag: u32, taken: Option<ir::Value>) {
        let Some(coverage) = &self.coverage else {
            return;
        };
        let mut base = self.b.ins().symbol_value(types::I64, coverage.table);
        if let Some(condition) = taken {
            let yes = self
                .b
                .ins()
                .icmp_imm(ir::condcodes::IntCC::NotEqual, condition, 0);
            let yes = self.b.ins().uextend(types::I64, yes);
            base = self.b.ins().iadd(base, yes);
        }
        let one = self.b.ins().iconst(types::I8, 1);
        self.b.ins().store(
            ir::MemFlagsData::trusted(),
            one,
            base,
            (RECORD_HEADER as u32 + flag) as i32,
        );
    }
}
