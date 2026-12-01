//! Tests of the kernel module of the same name that run against the whole runtime.
use hirsel_observation_format::Kind;
use hirsel_rt_kernel::prof::Thread;
use hirsel_rt_kernel::prof::Writer;

use hirsel_observation_format::HEADER_BYTES;

use std::sync::{Arc, atomic::Ordering};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_chunks_drop_without_waiting_for_the_drain() {
        let bytes = HEADER_BYTES + 8;
        let thread = Arc::new(Thread::new(3, bytes).unwrap());
        let mut writer = Writer::new(thread.clone(), bytes, true);
        writer.append(Kind::Task, &[23], &[]);
        writer.append(Kind::Task, &[29], &[]);
        // Both chunks have unread records. No other thread is running, so
        // this call can return only by dropping the third record.
        writer.append(Kind::Task, &[31], &[]);
        let mut output = Vec::new();
        assert!(thread.chunks[0].drain(&mut output).unwrap());
        writer.append(Kind::Task, &[37], &[]);
        drop(writer);
        assert!(thread.chunks[1].drain(&mut output).unwrap());
        assert!(thread.chunks[0].drain(&mut output).unwrap());
        assert_eq!(thread.lost.load(Ordering::Relaxed), 1);
        let words: Vec<_> = output
            .chunks_exact(bytes)
            .map(|row| u64::from_le_bytes(row[HEADER_BYTES..].try_into().unwrap()))
            .collect();
        assert_eq!(words, [23, 29, 37]);
    }
}
