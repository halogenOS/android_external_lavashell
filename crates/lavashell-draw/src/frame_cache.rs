// SPDX-License-Identifier: GPL-3.0-only
use lavashell_ids::FastHashBuilder;
use std::borrow::Borrow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;
use std::mem;

#[derive(Debug)]
pub struct FrameCache<Key, Value> {
    this_frame: HashMap<Key, Value, FastHashBuilder>,
    last_frame: HashMap<Key, Value, FastHashBuilder>,
}

impl<Key, Value> Default for FrameCache<Key, Value> {
    fn default() -> Self {
        let hasher = FastHashBuilder::new();
        Self {
            this_frame: HashMap::with_hasher(hasher),
            last_frame: HashMap::with_hasher(hasher),
        }
    }
}

impl<Key: Eq + Hash, Value> FrameCache<Key, Value> {
    pub fn start_frame(&mut self) {
        self.last_frame.clear();
        self.last_frame
            .shrink_to(self.this_frame.len().saturating_mul(2));
        mem::swap(&mut self.this_frame, &mut self.last_frame);
    }

    pub fn get<Lookup: Hash + Eq + ?Sized>(&mut self, lookup: &Lookup) -> Option<&Value>
    where
        Key: Borrow<Lookup>,
    {
        self.get_mut(lookup).map(|value| &*value)
    }

    pub fn get_mut<Lookup: Hash + Eq + ?Sized>(&mut self, lookup: &Lookup) -> Option<&mut Value>
    where
        Key: Borrow<Lookup>,
    {
        if let Some((key, value)) = self.last_frame.remove_entry(lookup) {
            return Some(self.this_frame.entry(key).or_insert(value));
        }
        self.this_frame.get_mut(lookup)
    }

    pub fn insert(&mut self, key: Key, value: Value) {
        let _evicted = self.last_frame.remove(&key);
        self.this_frame.extend([(key, value)]);
    }

    pub fn get_or_try_insert_with<Error>(
        &mut self,
        key: Key,
        make: impl FnOnce(&Key) -> Result<Value, Error>,
    ) -> Result<&Value, Error> {
        match self.this_frame.entry(key) {
            Entry::Occupied(entry) => Ok(entry.into_mut()),
            Entry::Vacant(entry) => {
                let value = self
                    .last_frame
                    .remove(entry.key())
                    .map_or_else(|| make(entry.key()), Ok)?;
                Ok(entry.insert(value))
            }
        }
    }
}

#[cfg(test)]
mod tests;
