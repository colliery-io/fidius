// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASM author fixture (FIDIUS-T-0241): a stream argument, with and without a
// stream result, in a plugin that depends on the `fidius` facade only.

use fidius::{plugin_impl, plugin_interface, Stream};

#[plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius")]
pub trait Numbers: Send + Sync {
    fn sum(&self, input: Stream<u64>) -> u64;
    fn double(&self, input: Stream<u64>) -> Stream<u64>;
}

pub struct MyNumbers;

#[plugin_impl(Numbers, crate = "fidius")]
impl Numbers for MyNumbers {
    fn sum(&self, mut input: Stream<u64>) -> u64 {
        let mut sum = 0;
        while let Some(x) = input.next_item() {
            sum += x;
        }
        sum
    }

    fn double(&self, mut input: Stream<u64>) -> Stream<u64> {
        Stream::from_iter(std::iter::from_fn(move || {
            input.next_item().map(|x| x * 2)
        }))
    }
}
