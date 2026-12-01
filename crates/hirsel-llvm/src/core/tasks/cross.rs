use super::*;

impl FunctionEmitter<'_> {
    /// The runtime's `Cross` of a value of `ty` at `shift` bytes into a buffer
    /// of `shift + size(ty)`: its words, the second (the owner rows' address)
    /// zero, and its owner rows. It spans the value a recorder writes (a task
    /// entry's `x` when `entry`).
    pub(in crate::core) fn cross_words(
        &self,
        ty: TypeId,
        shift: u64,
        entry: bool,
    ) -> ([u64; 5], Vec<[u64; 4]>) {
        let (bytes, _) = self.place_layout(PlaceTy::Declared(ty));
        let row = hirsel_core_layout::TypeRef(ty.0);
        let mut owners = hirsel_core_layout::cross::owners(&self.module.types, self.recipes, row);
        let [x_at, x_len] = if entry {
            hirsel_core_layout::cross::entry_span(&self.module.types, self.recipes, row)
        } else {
            [0, bytes]
        };
        for row in &mut owners {
            // An element row's offset is in its element.
            if row[1] & hirsel_core_layout::cross::ELEMENT == 0 {
                row[0] += shift;
            }
        }
        (
            [bytes + shift, 0, owners.len() as u64, x_at + shift, x_len],
            owners,
        )
    }
    pub(super) fn cross(&mut self, ty: TypeId, shift: u64, entry: bool) -> Value {
        let (words, owners) = self.cross_words(ty, shift, entry);
        let buffer = self.temp(Type::bytes(40 + 32 * owners.len() as u64));
        let rows = self.offset(&buffer, 40);
        for (j, &n) in words.iter().enumerate() {
            let at = self.offset(&buffer, (j * 8) as u64);
            if j == 1 {
                self.store(&Type::Ptr, &rows, &at, 8);
            } else {
                self.store(&Type::I64, &int(n), &at, 8);
            }
        }
        for (i, row) in owners.iter().enumerate() {
            for (j, &n) in row.iter().enumerate() {
                let at = self.offset(&buffer, (40 + i * 32 + j * 8) as u64);
                self.store(&Type::I64, &int(n), &at, 8);
            }
        }
        buffer
    }
}
