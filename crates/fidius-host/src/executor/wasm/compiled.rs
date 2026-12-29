// Copyright 2026 Colliery, Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Compiled components, in memory. A component compiles once in a process, and
//! each load makes its own instance from it (FIDIUS-T-0259).
//!
//! Nothing goes to the disk: compiled code is native code, and no signature
//! covers it.

use std::sync::{Arc, Mutex, PoisonError};

use sha2::{Digest, Sha256};
use wasmtime::component::Component;
use wasmtime::Engine;

/// How many components the process keeps. A host that loads new versions for a
/// long time does not grow without end.
const LIMIT: usize = 32;

static COMPONENTS: Components = Components::new(LIMIT);

/// The component of these bytes, compiled by the engine of the process.
pub(super) fn compile(engine: &Engine, bytes: &[u8]) -> wasmtime::Result<Component> {
    COMPONENTS.get(engine, bytes)
}

/// The lock is held while the component compiles. So loads of it at the same
/// time wait, and loads of others do not.
type Slot = Arc<Mutex<Option<Component>>>;

struct Components {
    limit: usize,
    /// By the digest of the bytes. The one that was used last is at the end.
    slots: Mutex<Vec<([u8; 32], Slot)>>,
    #[cfg(test)]
    compiles: std::sync::atomic::AtomicUsize,
}

impl Components {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            slots: Mutex::new(Vec::new()),
            #[cfg(test)]
            compiles: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn get(&self, engine: &Engine, bytes: &[u8]) -> wasmtime::Result<Component> {
        // Of the bytes themselves, so a different component never gets this one.
        let slot = self.slot(Sha256::digest(bytes).into());
        let mut component = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(component) = &*component {
            return Ok(component.clone());
        }
        #[cfg(test)]
        self.compiles
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match Component::new(engine, bytes) {
            Ok(compiled) => Ok(component.insert(compiled).clone()),
            Err(e) => {
                // The next load tries again. A bad component must not take the
                // place of a good one.
                let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
                slots.retain(|(_, other)| !Arc::ptr_eq(other, &slot));
                Err(e)
            }
        }
    }

    fn slot(&self, digest: [u8; 32]) -> Slot {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = match slots.iter().position(|(key, _)| *key == digest) {
            Some(index) => slots.remove(index).1,
            None => Slot::default(),
        };
        slots.push((digest, Arc::clone(&slot)));
        if slots.len() > self.limit {
            // A plugin that uses the component keeps its own reference.
            slots.remove(0);
        }
        slot
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    /// A component with a different content for each `n`.
    fn component(n: u32) -> Vec<u8> {
        format!(r#"(component (core module (func (export "f{n}"))))"#).into_bytes()
    }

    fn compiles(components: &Components) -> usize {
        components.compiles.load(Ordering::SeqCst)
    }

    #[test]
    fn a_component_compiles_once() {
        let (engine, components) = (Engine::default(), Components::new(2));
        for _ in 0..3 {
            // Dropped at once: the next one still does not compile.
            components.get(&engine, &component(1)).unwrap();
        }
        assert_eq!(compiles(&components), 1);
        components.get(&engine, &component(2)).unwrap();
        assert_eq!(compiles(&components), 2);
    }

    #[test]
    fn the_component_that_was_not_used_the_longest_goes() {
        let (engine, components) = (Engine::default(), Components::new(2));
        for n in [1, 2, 1, 3] {
            components.get(&engine, &component(n)).unwrap();
        }
        assert_eq!(compiles(&components), 3);
        components.get(&engine, &component(1)).unwrap();
        assert_eq!(compiles(&components), 3, "1 was used after 2");
        components.get(&engine, &component(2)).unwrap();
        assert_eq!(compiles(&components), 4);
        assert_eq!(components.slots.lock().unwrap().len(), 2);
    }

    #[test]
    fn loads_at_the_same_time_compile_once() {
        let (engine, components) = (Engine::default(), Components::new(2));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| components.get(&engine, &component(1)).unwrap());
            }
        });
        assert_eq!(compiles(&components), 1);
    }

    #[test]
    fn an_error_comes_each_time() {
        let (engine, components) = (Engine::default(), Components::new(2));
        for tries in 1..3 {
            assert!(components.get(&engine, b"not a component").is_err());
            assert_eq!(compiles(&components), tries);
        }
        assert!(components.slots.lock().unwrap().is_empty());
    }

    /// All loads of the host go through the one cache.
    #[test]
    fn the_process_has_one_cache() {
        let engine = super::super::shared_engine().unwrap();
        let bytes = component(424_242);
        compile(&engine, &bytes).unwrap();
        let before = compiles(&COMPONENTS);
        compile(&engine, &bytes).unwrap();
        assert_eq!(compiles(&COMPONENTS), before);
    }
}
