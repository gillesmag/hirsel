#[derive(Clone, Copy)]
pub struct Field {
    pub key: &'static str,
    pub default: u64,
    pub min: u64,
    pub max: u64,
}

impl Field {
    pub fn check(self, value: u64) -> Result<u64, String> {
        if (self.min..=self.max).contains(&value) {
            Ok(value)
        } else {
            Err(format!(
                "{}: supplied {value}, expected {} through {}",
                self.key, self.min, self.max
            ))
        }
    }
}
