use super::{
    Collector, Edit, Field, Pay, Site, Stop, Walk, copy_name, host_memory, label_origin, spend,
};

#[derive(Default)]
pub(super) struct Unknowns<'a> {
    heap: Vec<Site<'a>>,
    overflow: bool,
}
impl<'a> Unknowns<'a> {
    fn greater(a: Site, b: Site, budget: &mut usize) -> Walk<bool> {
        let (left, right) = (a.token().unwrap(), b.token().unwrap());
        spend(
            budget,
            1 + left.len().min(right.len()),
            "key comparisons",
            a,
        )?;
        Ok((left, a.span().start) > (right, b.span().start))
    }
    fn sift(&mut self, end: usize, budget: &mut usize) -> Walk<()> {
        let mut parent = 0;
        while parent < end / 2 {
            let mut child = parent * 2 + 1;
            if child + 1 < end && Self::greater(self.heap[child + 1], self.heap[child], budget)? {
                child += 1;
            }
            if !Self::greater(self.heap[child], self.heap[parent], budget)? {
                break;
            }
            self.heap.swap(parent, child);
            parent = child;
        }
        Ok(())
    }
    pub(super) fn insert(
        &mut self,
        arg: Site<'a>,
        cap: usize,
        budget: &mut usize,
        pay: &mut Pay<'_>,
    ) -> Walk<()> {
        if cap == 0 {
            return Err(Stop::Full);
        }
        if self.heap.len() == cap {
            self.overflow = true;
            if Self::greater(self.heap[0], arg, budget)? {
                self.heap[0] = arg;
                self.sift(cap, budget)?;
            }
        } else {
            pay(64)?;
            self.heap.try_reserve(1).map_err(|_| host_memory())?;
            let mut child = self.heap.len();
            self.heap.push(arg);
            while child > 0 {
                let parent = (child - 1) / 2;
                if !Self::greater(self.heap[child], self.heap[parent], budget)? {
                    break;
                }
                self.heap.swap(parent, child);
                child = parent;
            }
        }
        Ok(())
    }
    pub(super) fn emit(
        mut self,
        collector: &mut Collector,
        fields: &[Field],
        slots: &[Vec<Site<'_>>],
        budget: &mut usize,
    ) -> Walk<()> {
        for end in (1..self.heap.len()).rev() {
            self.heap.swap(0, end);
            self.sift(end, budget)?;
        }
        for arg in self.heap {
            let origin = label_origin(arg);
            collector.emit("data.unknown_field", "unknown field", origin, None)?;
            let (hint, nearest) = crate::report::unknown_field_advice(arg.token().unwrap(), fields);
            let fix = if let Some(i) = nearest.filter(|&i| slots[i].is_empty()) {
                let name = &fields[i].name;
                spend(
                    &mut collector.decoded_bytes,
                    name.len(),
                    "decoded bytes",
                    arg,
                )?;
                (collector.pay)(name.len() as u64)?;
                Some(Edit {
                    span: origin.span,
                    replacement: copy_name(name)?,
                })
            } else {
                None
            };
            let issue = collector.issues.last_mut().expect("emitted issue");
            issue.hint = hint;
            issue.fix = fix;
        }
        if self.overflow {
            Err(Stop::Full)
        } else {
            Ok(())
        }
    }
}
