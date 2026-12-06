//! A dispatcher's ready FIFO and the deferred FIFO of tasks that exhausted a poll turn.
use hirsel_core_ids::launch::TEST_SCHEDULE_ENV;
use hirsel_core_net::SplitMix64;

// Tasks that become ready mid-round append to the queue for the next round.
pub struct TestChooser {
    draw: SplitMix64,
    remaining: usize,
}

impl TestChooser {
    pub fn from_launch() -> Option<Self> {
        let seed = std::env::var(TEST_SCHEDULE_ENV).ok()?.parse().ok()?;
        Some(Self {
            // "hirselT1" is the v1 test scheduler's SplitMix stream.
            draw: SplitMix64::new(seed, u64::from_be_bytes(*b"hirselT1")),
            remaining: 0,
        })
    }

    fn next(&mut self) -> usize {
        let index = if self.remaining == 1 {
            0
        } else {
            self.draw.choose(self.remaining)
        };
        self.remaining -= 1;
        index
    }
}

/// The dispatcher owns the next link in each live continuation.
pub trait ReadyLinks<K> {
    fn next(&self, key: K) -> Option<K>;
    fn set_next(&mut self, key: K, next: Option<K>);
    /// Read and clear `key`'s next link with one lookup.
    fn take_next(&mut self, key: K) -> Option<K>;
}

struct Fifo<K> {
    head: Option<K>,
    tail: Option<K>,
}

impl<K> Fifo<K> {
    const EMPTY: Self = Self {
        head: None,
        tail: None,
    };
}

impl<K: Copy + Eq> Fifo<K> {
    /// Unlink `selected` if this FIFO holds it.
    fn unlink(&mut self, links: &mut impl ReadyLinks<K>, selected: K) -> bool {
        let mut previous = None;
        let mut key = self.head;
        while let Some(current) = key {
            if current == selected {
                let next = links.take_next(current);
                if let Some(before) = previous {
                    links.set_next(before, next);
                } else {
                    self.head = next;
                }
                if next.is_none() {
                    self.tail = previous;
                }
                return true;
            }
            previous = key;
            key = links.next(current);
        }
        false
    }
}

pub struct ReadyQueues<K> {
    current: Fifo<K>,
    deferred: Fifo<K>,
}

impl<K: Copy + Eq> ReadyQueues<K> {
    pub fn new() -> Self {
        Self {
            current: Fifo::EMPTY,
            deferred: Fifo::EMPTY,
        }
    }

    pub fn first(&self) -> Option<K> {
        self.current.head
    }
    pub fn is_empty(&self) -> bool {
        self.current.head.is_none() && self.deferred.head.is_none()
    }

    pub fn push(&mut self, links: &mut impl ReadyLinks<K>, key: K, deferred: bool) {
        let queue = if deferred {
            &mut self.deferred
        } else {
            &mut self.current
        };
        if let Some(last) = queue.tail.replace(key) {
            links.set_next(last, Some(key));
        } else {
            queue.head = Some(key);
        }
    }

    pub fn advance(&mut self) {
        if self.current.head.is_none() {
            self.current = std::mem::replace(&mut self.deferred, Fifo::EMPTY);
        }
    }

    #[cfg(feature = "testing")]
    pub fn depth(&self, links: &impl ReadyLinks<K>) -> u64 {
        [self.current.head, self.deferred.head]
            .into_iter()
            .map(|first| std::iter::successors(first, |&key| links.next(key)).count() as u64)
            .sum()
    }

    #[expect(clippy::unwrap_used, reason = "a counted queue is nonempty")]
    pub fn choose(&mut self, links: &mut impl ReadyLinks<K>, chooser: &mut TestChooser) -> K {
        if chooser.remaining == 0 {
            if self.deferred.head.is_some() {
                links.set_next(self.current.tail.unwrap(), self.deferred.head.take());
                self.current.tail = self.deferred.tail.take();
            }
            chooser.remaining = std::iter::successors(self.first(), |&key| links.next(key)).count();
        }
        let selected = std::iter::successors(self.first(), |&key| links.next(key))
            .nth(chooser.next())
            .unwrap();
        self.remove(links, selected);
        selected
    }

    #[expect(clippy::unreachable, reason = "a ready task is queued")]
    pub fn remove(&mut self, links: &mut impl ReadyLinks<K>, selected: K) {
        if !self.current.unlink(links, selected) && !self.deferred.unlink(links, selected) {
            unreachable!("ready task has lost its queue");
        }
    }
}
