//! Values changed locally before the server answered.

/// The writes in flight for one value, oldest first.
///
/// Each write remembers the value to go back to when the server refuses it. When a refused
/// write has a later one on top, the later one takes over that value, so refusing both ends at
/// the value from before either. An event that names the value ends the wait: drop the whole
/// `PendingWrites`, as the event is newer than any of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingWrites<T>(Vec<PendingWrite<T>>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingWrite<T> {
    /// The value the write replaced, which names it when its result arrives.
    previous: T,
    revert_to: T,
}

impl<T> Default for PendingWrites<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Clone + PartialEq> PendingWrites<T> {
    pub fn begin(&mut self, previous: T) {
        self.0.push(PendingWrite {
            revert_to: previous.clone(),
            previous,
        });
    }

    /// Ends the write that replaced `previous`. Returns the value to restore, if any.
    pub fn finish(&mut self, previous: T, accepted: bool) -> Option<T> {
        let at = self.0.iter().position(|w| w.previous == previous)?;
        let write = self.0.remove(at);
        if accepted {
            return None;
        }
        match self.0.get_mut(at) {
            Some(later) => {
                later.revert_to = write.revert_to;
                None
            }
            None => Some(write.revert_to),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Finishes a pending write inside `map`, removing the key once no writes remain for it.
pub(crate) fn finish_in<K: Ord, T: Clone + PartialEq>(
    map: &mut std::collections::BTreeMap<K, PendingWrites<T>>,
    key: &K,
    previous: T,
    accepted: bool,
) -> Option<T> {
    let writes = map.get_mut(key)?;
    let restore = writes.finish(previous, accepted);
    if writes.is_empty() {
        map.remove(key);
    }
    restore
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_writes_end_at_the_last_accepted_value() {
        // 0 -> 1 -> 2, with every order of answers.
        let run = |answers: [(u8, bool); 2]| {
            let mut writes = PendingWrites::default();
            writes.begin(0u8);
            writes.begin(1);
            let mut value = 2;
            for (previous, accepted) in answers {
                value = writes.finish(previous, accepted).unwrap_or(value);
            }
            assert!(writes.is_empty());
            value
        };
        assert_eq!(run([(0, true), (1, true)]), 2);
        assert_eq!(run([(0, true), (1, false)]), 1);
        assert_eq!(run([(0, false), (1, true)]), 2);
        assert_eq!(run([(0, false), (1, false)]), 0);
        assert_eq!(run([(1, false), (0, false)]), 0);
        assert_eq!(run([(1, false), (0, true)]), 1);
        assert_eq!(PendingWrites::default().finish(0u8, false), None);
    }

    #[test]
    fn three_bool_toggles_settle_in_fifo_order() {
        // false -> true -> false -> true, finishing in FIFO order (previous: false, true, false).
        for mask in 0u8..8 {
            let answers = [
                (false, (mask & 1) != 0),
                (true, (mask & 2) != 0),
                (false, (mask & 4) != 0),
            ];
            let mut writes = PendingWrites::default();
            let mut value = false;
            let targets = [true, false, true];
            for target in targets {
                writes.begin(value);
                value = target;
            }
            let mut expected = false;
            for ((_, accepted), target) in answers.iter().zip(targets) {
                if *accepted {
                    expected = target;
                }
            }
            for (previous, accepted) in answers {
                value = writes.finish(previous, accepted).unwrap_or(value);
            }
            assert!(writes.is_empty());
            assert_eq!(value, expected, "mask={mask:#05b}");
        }
    }
}
