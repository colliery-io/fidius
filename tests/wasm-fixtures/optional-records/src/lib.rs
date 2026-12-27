// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASM author fixture (FIDIUS-T-0240): with a user type, the WIT comes from
// build.rs, which reads the trait and the implementation. The plugin leaves out
// the optional method `scale`, so the WIT must not have it.

use fidius_macro::{plugin_impl, plugin_interface, WitType};

#[derive(WitType, Clone)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

/// Only `scale` uses this, so it must not be in the WIT.
#[derive(WitType, Clone)]
pub struct Factor {
    pub by: u32,
}

#[plugin_interface(version = 2, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait Painter: Send + Sync {
    fn area(&self, size: Size) -> u32;
    #[optional(since = 2)]
    fn scale(&self, size: Size, factor: Factor) -> Size;
    #[optional(since = 2)]
    fn label(&self, size: Size) -> String;
}

pub struct MyPainter;

#[plugin_impl(Painter, crate = "fidius_guest")]
impl Painter for MyPainter {
    fn label(&self, size: Size) -> String {
        format!("{}x{}", size.width, size.height)
    }
    fn area(&self, size: Size) -> u32 {
        size.width * size.height
    }
}
