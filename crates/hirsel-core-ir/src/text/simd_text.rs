use super::*;

pub(super) fn print(
    inst: &Inst,
    def: &impl Fn(ValueId) -> String,
    fail: &impl Fn(Option<BlockId>) -> String,
) -> String {
    let v = |v: &ValueId| format!("v{}", v.0);
    match inst {
        Inst::Simd {
            result,
            op,
            first,
            second,
            fail: target,
        } => {
            let args = second.map(|s| format!(", v{}", s.0)).unwrap_or_default();
            format!(
                "{} = simd {} {}{args}{}",
                def(*result),
                op.name(),
                v(first),
                fail(*target)
            )
        }
        Inst::SimdTernary {
            result,
            op,
            left,
            right,
            third,
        } => {
            let op = match op {
                SimdTernaryOp::FMulAdd => "mul_add",
                SimdTernaryOp::Select => "select",
            };
            format!(
                "{} = simd_{op} {}, {}, {}",
                def(*result),
                v(left),
                v(right),
                v(third)
            )
        }
        Inst::SimdShuffle {
            result,
            left,
            right,
            lanes,
        } => format!(
            "{} = simd_shuffle {}, {}, [{}]",
            def(*result),
            v(left),
            v(right),
            list(lanes.indices(), u8::to_string)
        ),
        Inst::SimdExtract {
            result,
            operand,
            index,
        } => format!("{} = simd_extract {}, {index}", def(*result), v(operand)),
        _ => unreachable!("the instruction printer dispatches only SIMD instructions here"),
    }
}
impl BodyParser {
    pub(super) fn parse_simd(&self, op: &str, result: ValueId, l: &mut Line) -> R<Inst> {
        let inst = if op == "simd" {
            let name = l.next()?;
            let op = SimdOp::ALL
                .into_iter()
                .find(|op| op.name() == name)
                .ok_or_else(|| format!("unknown vector operation `{name}`"))?;
            let first = l.value()?;
            let second = if op.binary() {
                l.expect(",")?;
                Some(l.value()?)
            } else {
                None
            };
            Inst::Simd {
                result,
                op,
                first,
                second,
                fail: l.fail()?,
            }
        } else if matches!(op, "simd_mul_add" | "simd_select" | "simd_shuffle") {
            let left = l.value()?;
            l.expect(",")?;
            let right = l.value()?;
            l.expect(",")?;
            if op == "simd_shuffle" {
                Inst::SimdShuffle {
                    result,
                    left,
                    right,
                    lanes: LaneMap::new(&l.seq("[", "]", |l| l.num())?)
                        .filter(|map| map.fits(self.types[result.index()].unwrap()))
                        .ok_or("invalid vector shuffle")?,
                }
            } else {
                let op = if op == "simd_select" {
                    SimdTernaryOp::Select
                } else {
                    SimdTernaryOp::FMulAdd
                };
                Inst::SimdTernary {
                    result,
                    op,
                    left,
                    right,
                    third: l.value()?,
                }
            }
        } else {
            let operand = l.value()?;
            l.expect(",")?;
            Inst::SimdExtract {
                result,
                operand,
                index: l.num()?,
            }
        };
        Ok(inst)
    }
}
