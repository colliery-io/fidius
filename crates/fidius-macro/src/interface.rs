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

//! Code generation for `#[plugin_interface]`.
//!
//! Generates: the original trait, a `#[repr(C)]` vtable struct, interface hash constant,
//! capability bit constants, version/strategy constants, and a descriptor builder function.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{ItemTrait, TraitItem};

use crate::ir::{BufferStrategyAttr, InterfaceIR};

/// The trait as plain Rust: without the fidius-specific helper attributes (`#[optional]`, `#[method_meta]`,
/// `#[trait_meta]`, `#[wire]`), which the compiler does not know.
///
/// An `#[optional]` method with no body gets one that panics, so that a plugin
/// can leave the method out (FIDIUS-T-0240). A host never calls it: the vtable
/// slot of the method is empty and its capability bit is not set.
fn plain_trait(item: &ItemTrait) -> ItemTrait {
    fn is_fidius_helper(attr: &syn::Attribute) -> bool {
        attr.path().is_ident("optional")
            || attr.path().is_ident("method_meta")
            || attr.path().is_ident("trait_meta")
            || attr.path().is_ident("wire")
    }

    let mut cleaned = item.clone();
    cleaned.attrs.retain(|attr| !is_fidius_helper(attr));
    for trait_item in &mut cleaned.items {
        if let TraitItem::Fn(method) = trait_item {
            let optional = method.attrs.iter().any(|a| a.path().is_ident("optional"));
            method.attrs.retain(|attr| !is_fidius_helper(attr));
            if optional && method.default.is_none() {
                let message = format!(
                    "the plugin does not implement the optional method `{}`",
                    method.sig.ident
                );
                method
                    .attrs
                    .push(syn::parse_quote!(#[allow(unused_variables)]));
                method.default = Some(syn::parse_quote!({ ::core::unimplemented!(#message) }));
                method.semi_token = None;
            }
        }
    }
    cleaned
}

/// Generate all code for a `#[plugin_interface]` invocation.
pub fn generate_interface(ir: &InterfaceIR) -> syn::Result<TokenStream> {
    // Both PluginAllocated and Arena are supported; vtable and shim codegen
    // branches on ir.attrs.buffer_strategy.
    match ir.attrs.buffer_strategy {
        BufferStrategyAttr::PluginAllocated | BufferStrategyAttr::Arena => {}
    }

    let cleaned_trait = plain_trait(&ir.original_trait);
    let vtable = generate_vtable(ir);
    let constants = generate_constants(ir);
    let descriptor_builder = generate_descriptor_builder(ir);
    let method_indices = generate_method_indices(ir);
    let metadata = generate_metadata(ir);
    let client = generate_client(ir);
    let companion_mod = format_ident!("__fidius_{}", ir.trait_name);
    Ok(quote! {
        #cleaned_trait
        /// Generated companion module for the plugin interface.
        ///
        /// Contains the VTable struct, interface hash, capability constants,
        /// vtable constructor, descriptor builder, and method index constants.
        /// Method indices follow trait declaration order (0-based).
        #[allow(non_snake_case, non_upper_case_globals, dead_code)]
        pub mod #companion_mod {
            use super::*;
            #vtable
            #constants
            #method_indices
            #metadata
            #descriptor_builder
        }
        #client
    })
}

/// Emit the static metadata arrays for `#[method_meta]` and `#[trait_meta]`
/// attributes into the companion module. Emits:
///
/// - `__FIDIUS_METHOD_META_<NAME>: [MetaKv; N]` for each method with metadata
/// - `__FIDIUS_METHOD_META_TABLE: [MethodMetaEntry; method_count]` if any method has metadata
/// - `__FIDIUS_TRAIT_META: [MetaKv; N]` if any trait-level metadata exists
///
/// If no metadata is declared anywhere, emits nothing — the descriptor
/// builder falls back to null pointers.
fn generate_metadata(ir: &InterfaceIR) -> TokenStream {
    let crate_path = &ir.attrs.crate_path;
    let trait_name = &ir.trait_name;

    let mut per_method_arrays = Vec::new();
    let mut table_entries = Vec::new();
    let any_method_meta = ir.methods.iter().any(|m| !m.method_metas.is_empty());

    if any_method_meta {
        for method in &ir.methods {
            let arr_name = format_ident!(
                "__FIDIUS_METHOD_META_{}",
                method.name.to_string().to_uppercase()
            );
            if method.method_metas.is_empty() {
                table_entries.push(quote! {
                    #crate_path::descriptor::MethodMetaEntry {
                        kvs: ::std::ptr::null(),
                        kv_count: 0,
                    }
                });
            } else {
                let kv_count = method.method_metas.len() as u32;
                let kv_inits: Vec<TokenStream> = method
                    .method_metas
                    .iter()
                    .map(|kv| {
                        let k = &kv.key;
                        let v = &kv.value;
                        quote! {
                            #crate_path::descriptor::MetaKv {
                                key: concat!(#k, "\0").as_ptr() as *const ::std::ffi::c_char,
                                value: concat!(#v, "\0").as_ptr() as *const ::std::ffi::c_char,
                            }
                        }
                    })
                    .collect();
                let arr_len = method.method_metas.len();
                per_method_arrays.push(quote! {
                    static #arr_name: [#crate_path::descriptor::MetaKv; #arr_len] = [
                        #(#kv_inits),*
                    ];
                });
                table_entries.push(quote! {
                    #crate_path::descriptor::MethodMetaEntry {
                        kvs: #arr_name.as_ptr(),
                        kv_count: #kv_count,
                    }
                });
            }
        }
    }

    let method_count = ir.methods.len();
    let table = if any_method_meta {
        quote! {
            /// Per-method metadata table, one entry per method in declaration order.
            /// Methods with no `#[method_meta]` annotations have null `kvs`.
            pub static __FIDIUS_METHOD_META_TABLE: [#crate_path::descriptor::MethodMetaEntry; #method_count] = [
                #(#table_entries),*
            ];
        }
    } else {
        quote! {}
    };

    let trait_meta = if !ir.trait_metas.is_empty() {
        let kv_inits: Vec<TokenStream> = ir
            .trait_metas
            .iter()
            .map(|kv| {
                let k = &kv.key;
                let v = &kv.value;
                quote! {
                    #crate_path::descriptor::MetaKv {
                        key: concat!(#k, "\0").as_ptr() as *const ::std::ffi::c_char,
                        value: concat!(#v, "\0").as_ptr() as *const ::std::ffi::c_char,
                    }
                }
            })
            .collect();
        let len = ir.trait_metas.len();
        quote! {
            /// Trait-level metadata from `#[trait_meta(...)]` on the interface trait.
            pub static __FIDIUS_TRAIT_META: [#crate_path::descriptor::MetaKv; #len] = [
                #(#kv_inits),*
            ];
        }
    } else {
        quote! {}
    };

    let _ = trait_name;
    quote! {
        #(#per_method_arrays)*
        #table
        #trait_meta
    }
}

/// Generate the `#[repr(C)]` vtable struct.
fn generate_vtable(ir: &InterfaceIR) -> TokenStream {
    let vtable_name = format_ident!("{}_VTable", ir.trait_name);

    // Vtable fn signature varies by buffer strategy:
    // - PluginAllocated: (in_ptr, in_len, out_ptr_ptr, out_len) -> i32
    //   (plugin allocates output; host frees via descriptor.free_buffer)
    // - Arena: (in_ptr, in_len, arena_ptr, arena_cap, out_offset, out_len) -> i32
    //   (host provides arena; plugin writes into it; STATUS_BUFFER_TOO_SMALL
    //    with needed size in out_len if too small)
    // FIDIUS-A-0006: every method takes the instance pointer first (returned by
    // the descriptor's `construct`); the singleton is `construct(())`.
    let base_fn_type = match ir.attrs.buffer_strategy {
        BufferStrategyAttr::PluginAllocated => quote! {
            unsafe extern "C" fn(
                *mut ::core::ffi::c_void,
                *const u8, u32,
                *mut *mut u8, *mut u32,
            ) -> i32
        },
        BufferStrategyAttr::Arena => quote! {
            unsafe extern "C" fn(
                *mut ::core::ffi::c_void,
                *const u8, u32,
                *mut u8, u32,
                *mut u32, *mut u32,
            ) -> i32
        },
    };

    // Client-streaming (FIDIUS-I-0030): the method also receives the host's
    // producer handle, from which the guest pulls the `Stream<T>` argument.
    let crate_path = &ir.attrs.crate_path;
    let client_stream_fn_type = quote! {
        unsafe extern "C" fn(
            *mut ::core::ffi::c_void,
            *mut #crate_path::stream_ffi::FidiusStreamHandle,
            *const u8, u32,
            *mut *mut u8, *mut u32,
        ) -> i32
    };
    let method_fn_type = |m: &crate::ir::MethodIR| {
        if m.client_stream_item.is_some() {
            &client_stream_fn_type
        } else {
            &base_fn_type
        }
    };

    let fields: Vec<TokenStream> = ir
        .methods
        .iter()
        .map(|m| {
            let field_name = &m.name;
            let ft = method_fn_type(m);
            if m.optional_since.is_some() {
                quote! { pub #field_name: Option<#ft> }
            } else {
                quote! { pub #field_name: #ft }
            }
        })
        .collect();

    // The builder that `#[plugin_impl]` fills the vtable with: one setter for
    // each method, by name. All slots of a vtable have the same type, so a call
    // with the functions in order would hide a wrong order (FIDIUS-T-0240).
    let builder_name = format_ident!("{}_VTableBuilder", ir.trait_name);
    let names: Vec<_> = ir.methods.iter().map(|m| &m.name).collect();
    let types: Vec<_> = ir.methods.iter().map(method_fn_type).collect();
    let setters: Vec<_> = names.iter().map(|n| format_ident!("with_{}", n)).collect();
    let finish: Vec<TokenStream> = ir
        .methods
        .iter()
        .map(|m| {
            let name = &m.name;
            if m.optional_since.is_some() {
                return quote! { #name: self.#name };
            }
            let message = format!("the plugin does not implement the method `{name}`");
            quote! {
                #name: match self.#name {
                    Some(f) => f,
                    None => panic!(#message),
                }
            }
        })
        .collect();

    quote! {
        #[repr(C)]
        pub struct #vtable_name {
            #(#fields,)*
        }

        /// Fills the vtable by method name, for `#[plugin_impl]`.
        #[allow(non_camel_case_types)]
        pub struct #builder_name {
            #(#names: Option<#types>,)*
        }

        impl #builder_name {
            pub const fn empty() -> Self {
                Self { #(#names: None,)* }
            }

            #(
                pub const fn #setters(mut self, f: #types) -> Self {
                    self.#names = Some(f);
                    self
                }
            )*

            /// An optional method with no function has an empty slot.
            pub const fn finish(self) -> #vtable_name {
                #vtable_name {
                    #(#finish,)*
                }
            }
        }
    }
}

/// Generate interface hash, capability bit constants, version, and buffer strategy constants.
fn generate_constants(ir: &InterfaceIR) -> TokenStream {
    let trait_name = &ir.trait_name;

    // Interface hash: computed from sorted required method signature strings
    let required_sigs: Vec<&str> = ir
        .methods
        .iter()
        .filter(|m| m.is_required())
        .map(|m| m.signature_string.as_str())
        .collect();

    let hash_value = fidius_core::hash::interface_hash(&required_sigs);

    let hash_name = format_ident!("{}_INTERFACE_HASH", trait_name);
    let version_name = format_ident!("{}_INTERFACE_VERSION", trait_name);
    let strategy_name = format_ident!("{}_BUFFER_STRATEGY", trait_name);

    let version_val = ir.attrs.version;
    let strategy_val = ir.attrs.buffer_strategy as u8;

    // Capability bit constants for optional methods
    let cap_constants: Vec<TokenStream> = ir
        .methods
        .iter()
        .filter(|m| m.optional_since.is_some())
        .enumerate()
        .map(|(bit, m)| {
            let const_name =
                format_ident!("{}_CAP_{}", trait_name, m.name.to_string().to_uppercase());
            let bit_val = 1u64 << bit;
            quote! { pub const #const_name: u64 = #bit_val; }
        })
        .collect();

    let optional_names_ident = format_ident!("{}_OPTIONAL_METHODS", trait_name);
    let optional_names: Vec<String> = ir
        .methods
        .iter()
        .filter(|m| m.optional_since.is_some())
        .map(|m| m.name.to_string())
        .collect();

    // Python-loader descriptor: per-method name + wire mode in declaration
    // order, plus the trait name and matching interface hash. Lives in the
    // companion module so a host can hand it to fidius-python's loader.
    let crate_path = &ir.attrs.crate_path;
    let py_method_descs: Vec<TokenStream> = ir
        .methods
        .iter()
        .map(|m| {
            let name = m.name.to_string();
            let wire_raw = m.wire_raw;
            let optional = !m.is_required();
            quote! {
                #crate_path::python_descriptor::PythonMethodDesc {
                    name: #name,
                    wire_raw: #wire_raw,
                    optional: #optional,
                }
            }
        })
        .collect();
    let trait_name_str = trait_name.to_string();
    let py_descriptor_ident = format_ident!("{}_PYTHON_DESCRIPTOR", trait_name);
    let method_count = ir.methods.len();

    // WASM (Component Model) descriptor: parallels the Python one. Method/
    // interface names are kebab-case (the WIT convention), and the exported
    // interface name follows fidius's WIT layout
    // `fidius:<iface>/<iface>@<version>.0.0`, so the generated `.wit`, the built
    // component, and the host loader (`load_wasm`) all agree.
    let iface_kebab = crate::wit::to_kebab_case(&trait_name_str);
    // WIT package version is a fixed coordinate, decoupled from the interface
    // version (fidius's real compatibility gate is the interface hash). Keeping
    // it fixed lets `#[plugin_impl]` emit a matching WIT package name without
    // needing the interface version at its expansion site.
    let interface_export = format!("fidius:{iface_kebab}/{iface_kebab}@0.1.0");
    let wasm_descriptor_ident = format_ident!("{}_WASM_DESCRIPTOR", trait_name);
    let wasm_method_descs: Vec<TokenStream> = ir
        .methods
        .iter()
        .map(|m| {
            let name = crate::wit::to_kebab_case(&m.name.to_string());
            let wire_raw = m.wire_raw;
            let streaming = m.streaming;
            let optional = !m.is_required();
            quote! {
                #crate_path::wasm_descriptor::WasmMethodDesc {
                    name: #name,
                    wire_raw: #wire_raw,
                    streaming: #streaming,
                    optional: #optional,
                }
            }
        })
        .collect();

    quote! {
        pub const #hash_name: u64 = #hash_value;
        pub const #version_name: u32 = #version_val;
        pub const #strategy_name: u8 = #strategy_val;
        #(#cap_constants)*
        pub const #optional_names_ident: &[&str] = &[#(#optional_names),*];

        /// Static method-name + wire-mode table consumed by the Python loader.
        ///
        /// Lives next to the cdylib metadata so a host that wants to load a
        /// Python plugin implementing this interface can hand a `'static`
        /// reference to `fidius-python` without further plumbing.
        pub static #py_descriptor_ident:
            #crate_path::python_descriptor::PythonInterfaceDescriptor =
            #crate_path::python_descriptor::PythonInterfaceDescriptor {
                interface_name: #trait_name_str,
                interface_hash: #hash_value,
                methods: &PYTHON_METHODS,
            };

        const PYTHON_METHODS: [#crate_path::python_descriptor::PythonMethodDesc; #method_count] = [
            #(#py_method_descs),*
        ];

        /// Static descriptor consumed by the WASM component loader
        /// (`fidius-host::PluginHost::load_wasm`). Mirrors the Python descriptor;
        /// names are kebab-case to match the component's WIT exports.
        pub static #wasm_descriptor_ident:
            #crate_path::wasm_descriptor::WasmInterfaceDescriptor =
            #crate_path::wasm_descriptor::WasmInterfaceDescriptor {
                interface_name: #trait_name_str,
                interface_export: #interface_export,
                interface_hash: #hash_value,
                methods: &WASM_METHODS,
            };

        const WASM_METHODS: [#crate_path::wasm_descriptor::WasmMethodDesc; #method_count] = [
            #(#wasm_method_descs),*
        ];
    }
}

/// Generate the descriptor builder function used by `#[plugin_impl]`.
fn generate_descriptor_builder(ir: &InterfaceIR) -> TokenStream {
    let trait_name = &ir.trait_name;
    let crate_path = &ir.attrs.crate_path;
    let vtable_name = format_ident!("{}_VTable", trait_name);
    let fn_name = format_ident!(
        "__fidius_build_{}_descriptor",
        trait_name.to_string().to_lowercase()
    );
    let hash_name = format_ident!("{}_INTERFACE_HASH", trait_name);
    let version_name = format_ident!("{}_INTERFACE_VERSION", trait_name);
    let strategy_name = format_ident!("{}_BUFFER_STRATEGY", trait_name);
    let ids_name = format_ident!("{}_METHOD_IDS", trait_name);
    let interface_name_str = trait_name.to_string();
    let interface_name_cstr_ident = format_ident!("__FIDIUS_INTERFACE_NAME_{}", trait_name);

    let any_method_meta = ir.methods.iter().any(|m| !m.method_metas.is_empty());
    let method_metadata_expr = if any_method_meta {
        quote! { __FIDIUS_METHOD_META_TABLE.as_ptr() }
    } else {
        quote! { ::std::ptr::null() }
    };

    let has_trait_meta = !ir.trait_metas.is_empty();
    let trait_meta_count = ir.trait_metas.len() as u32;
    let trait_metadata_expr = if has_trait_meta {
        quote! { __FIDIUS_TRAIT_META.as_ptr() }
    } else {
        quote! { ::std::ptr::null() }
    };

    quote! {
        /// Null-terminated interface name for the descriptor.
        const #interface_name_cstr_ident: &std::ffi::CStr = {
            // Use c"..." literal syntax (stable since Rust 1.77)
            // We can't use c"..." with a variable, so we use unsafe from_bytes_with_nul_unchecked
            // on a concat! with \0
            unsafe { std::ffi::CStr::from_bytes_with_nul_unchecked(concat!(#interface_name_str, "\0").as_bytes()) }
        };

        /// Build a `PluginDescriptor` for this interface.
        ///
        /// # Safety
        ///
        /// `plugin_name` must be a static, null-terminated C string.
        /// `vtable` must point to a valid, static `#vtable_name`.
        /// `free_buffer` must be `Some` (PluginAllocated strategy).
        /// `async_methods` must point to `async_method_count` static entries,
        /// or be null with a count of 0 (FIDIUS-A-0012).
        #[allow(clippy::too_many_arguments)]
        pub const unsafe fn #fn_name(
            plugin_name: *const std::ffi::c_char,
            vtable: *const #vtable_name,
            capabilities: u64,
            free_buffer: Option<unsafe extern "C" fn(*mut u8, usize)>,
            method_count: u32,
            construct: Option<unsafe extern "C" fn(*const u8, u32) -> *mut std::ffi::c_void>,
            destroy: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
            async_methods: *const #crate_path::descriptor::AsyncMethodEntry,
            async_method_count: u32,
            async_drop: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
        ) -> #crate_path::descriptor::PluginDescriptor {
            #crate_path::descriptor::PluginDescriptor {
                descriptor_size: std::mem::size_of::<#crate_path::descriptor::PluginDescriptor>() as u32,
                abi_version: #crate_path::descriptor::ABI_VERSION,
                interface_name: #interface_name_cstr_ident.as_ptr(),
                interface_hash: #hash_name,
                interface_version: #version_name,
                capabilities,
                buffer_strategy: #strategy_name,
                plugin_name,
                vtable: vtable as *const std::ffi::c_void,
                free_buffer,
                method_count,
                method_metadata: #method_metadata_expr,
                trait_metadata: #trait_metadata_expr,
                trait_metadata_count: #trait_meta_count,
                construct,
                destroy,
                async_methods,
                async_method_count,
                async_drop,
                method_ids: #ids_name.as_ptr(),
            }
        }
    }
}

/// Generate method index constants.
fn generate_method_indices(ir: &InterfaceIR) -> TokenStream {
    let indices: Vec<TokenStream> = ir
        .methods
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let const_name = format_ident!("METHOD_{}", m.name.to_string().to_uppercase());
            let doc = format!("Vtable index for `{}`.", m.name);
            quote! {
                #[doc = #doc]
                pub const #const_name: usize = #i;
            }
        })
        .collect();

    let count = ir.methods.len() as u32;
    // Not `METHOD_COUNT`: that is the index of a method with the name `count`.
    let count_name = format_ident!("{}_METHOD_COUNT", ir.trait_name);

    // What a host checks a plugin against (FIDIUS-T-0243).
    let crate_path = &ir.attrs.crate_path;
    let hash_name = format_ident!("{}_INTERFACE_HASH", ir.trait_name);
    let ids_name = format_ident!("{}_METHOD_IDS", ir.trait_name);
    let layout_name = format_ident!("{}_LAYOUT", ir.trait_name);
    let trait_name = ir.trait_name.to_string();
    let names: Vec<String> = ir.methods.iter().map(|m| m.name.to_string()).collect();
    let ids: Vec<u64> = ir
        .methods
        .iter()
        .map(|m| fidius_core::hash::fnv1a(m.signature_string.as_bytes()))
        .collect();
    let len = ids.len();
    quote! {
        /// The identifier of each method, in the order of the vtable.
        pub static #ids_name: [u64; #len] = [#(#ids),*];
        /// This interface, for `PluginHandle::check_interface`.
        pub static #layout_name: #crate_path::descriptor::InterfaceLayout =
            #crate_path::descriptor::InterfaceLayout {
                name: #trait_name,
                hash: #hash_name,
                methods: &[#((#names, #ids)),*],
            };
        #(#indices)*
        /// The number of methods of the interface, with the optional ones.
        pub const #count_name: u32 = #count;
    }
}

/// Generate a typed `{Trait}Client` struct that wraps a `PluginHandle` and
/// exposes named methods matching the trait signature. Eliminates raw
/// `call_method(index, ...)` boilerplate at host call sites.
///
/// Emission is gated with `#[cfg(feature = "host")]` so plugin cdylibs that
/// don't enable the `host` feature pay zero cost (no `fidius-host`, no
/// `libloading` in the dep tree). Host applications enable the feature on
/// the interface crate to receive the generated Client type.
///
/// Uniform tuple encoding matches the plugin-side shim (see
/// `impl_macro.rs::generate_shims`): args are always serialized as a tuple
/// `(arg1, arg2, ...)` — for zero args this is `()`; for one arg `(arg,)`.
fn generate_client(ir: &InterfaceIR) -> TokenStream {
    let trait_name = &ir.trait_name;
    let client_name = format_ident!("{}Client", trait_name);
    let crate_path = &ir.attrs.crate_path;
    let companion_mod = format_ident!("__fidius_{}", trait_name);
    let py_descriptor = format_ident!("{}_PYTHON_DESCRIPTOR", trait_name);
    let wasm_descriptor = format_ident!("{}_WASM_DESCRIPTOR", trait_name);
    let layout_name = format_ident!("{}_LAYOUT", trait_name);

    let methods: Vec<TokenStream> = ir
        .methods
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let method_name = &m.name;
            let index = i;
            let arg_types = &m.arg_types;
            let arg_names = &m.arg_names;

            let ret_type = match &m.return_type {
                Some(ty) => quote! { #ty },
                None => quote! { () },
            };

            // For optional methods, check capability before calling
            let cap_check = if m.optional_since.is_some() {
                let cap_bit = ir
                    .methods
                    .iter()
                    .filter(|mm| mm.optional_since.is_some())
                    .position(|mm| mm.name == m.name)
                    .unwrap_or(0) as u32;
                quote! {
                    if !self.handle.has_capability(#cap_bit) {
                        return Err(#crate_path::CallError::NotImplemented { bit: #cap_bit });
                    }
                }
            } else {
                quote! {}
            };

            if m.streaming || m.client_stream_item.is_some() {
                // Server- and client-streaming methods (FIDIUS-I-0026 / I-0030) are
                // intentionally NOT given a typed Client method here. Callers reach
                // them through the handle (`call_streaming` / `call_client_streaming`).
                // Emitting one would reference
                // `#crate_path::ChunkStream`, which only exists when the consuming
                // crate enables `fidius`'s `streaming` feature — coupling every
                // `host` build of a streaming interface to `streaming` and
                // breaking it otherwise. Instead, callers reach a streaming
                // method through the handle:
                //
                // ```ignore
                // let stream = client.handle()
                //     .call_streaming(MyTrait_METHOD_READ, &(arg,))
                //     .await?;            // -> fidius::ChunkStream
                // ```
                //
                // (Method index constants are still generated.) A typed Client
                // wrapper can return once a clean cross-crate feature story
                // exists. The `_ = (method_name, index, arg_types, arg_names)`
                // keeps these bindings "used" for the non-emitting branch.
                let _ = (method_name, index, arg_types, arg_names);
                quote! {}
            } else if m.wire_raw {
                // Raw client method: takes &[u8], returns Result<Vec<u8>, CallError>.
                // The interface IR validation guarantees there's exactly one arg.
                let arg_name = arg_names
                    .first()
                    .cloned()
                    .unwrap_or_else(|| format_ident!("input"));
                quote! {
                    pub fn #method_name(
                        &self,
                        #arg_name: &[u8],
                    ) -> ::std::result::Result<::std::vec::Vec<u8>, #crate_path::CallError> {
                        #cap_check
                        self.handle.call_method_raw(#index, #arg_name)
                    }
                }
            } else {
                // Uniform tuple encoding — matches plugin-side shim deserialization
                // of `(T1, T2, ..., Tn)`. No arg_names → `&()` (unit). One arg →
                // `&(arg,)` (1-tuple). N args → `&(a, b, c,)`.
                //
                // The async form `<method>_async` (FIDIUS-T-0215) calls
                // `PluginHandle::call_method_async`, which exists only with
                // `fidius-host`'s `async` feature. The facade expands it only
                // when its `host` and `async` features are both on, so an
                // interface crate needs no feature of its own for it.
                let async_name = format_ident!("{}_async", method_name);
                let async_doc = format!(
                    "Async form of [`Self::{method_name}`]: `PluginHandle::call_method_async`. \
                     The future is `Send + 'static`; dropping it is the cancel where the \
                     backend has one."
                );
                let async_cap_check = if m.optional_since.is_some() {
                    let cap_bit = ir
                        .methods
                        .iter()
                        .filter(|mm| mm.optional_since.is_some())
                        .position(|mm| mm.name == m.name)
                        .unwrap_or(0) as u32;
                    quote! {
                        if !self.handle.has_capability(#cap_bit) {
                            return ::std::boxed::Box::pin(async move {
                                Err(#crate_path::CallError::NotImplemented { bit: #cap_bit })
                            });
                        }
                    }
                } else {
                    quote! {}
                };
                quote! {
                    pub fn #method_name(
                        &self,
                        #(#arg_names: &#arg_types,)*
                    ) -> ::std::result::Result<#ret_type, #crate_path::CallError> {
                        #cap_check
                        self.handle.call_method(#index, &(#(#arg_names,)*))
                    }

                    #crate_path::__fidius_if_host_async! {
                        #[doc = #async_doc]
                        pub fn #async_name(
                            &self,
                            #(#arg_names: &#arg_types,)*
                        ) -> ::std::pin::Pin<::std::boxed::Box<
                            dyn ::std::future::Future<
                                Output = ::std::result::Result<#ret_type, #crate_path::CallError>,
                            > + ::std::marker::Send + 'static,
                        >> {
                            #async_cap_check
                            self.handle.call_method_async(#index, &(#(#arg_names,)*))
                        }
                    }
                }
            }
        })
        .collect();

    quote! {
        /// Typed client for calling plugin methods by name.
        ///
        /// Wraps a `PluginHandle` and provides methods matching the trait's
        /// signatures, eliminating raw index-based `call_method` usage.
        ///
        /// Only available when the downstream crate enables the `host` feature.
        #[cfg(feature = "host")]
        pub struct #client_name {
            handle: #crate_path::PluginHandle,
        }

        #[cfg(feature = "host")]
        impl #client_name {
            /// Create a client from a loaded plugin handle.
            ///
            /// It fails when the plugin does not have this interface, or has its
            /// methods in other places: a call would run another method. See
            /// `PluginHandle::check_interface`.
            pub fn from_handle(
                handle: #crate_path::PluginHandle,
            ) -> ::std::result::Result<Self, #crate_path::LoadError> {
                handle.check_interface(&#companion_mod::#layout_name)?;
                Ok(Self { handle })
            }

            /// Construct a client that calls a plugin linked into the current
            /// process (not loaded from a dylib). The plugin must have been
            /// registered via `#[plugin_impl]` in an rlib linked into this
            /// binary — typically for in-process testing of plugin code.
            ///
            /// `plugin_name` matches the struct name passed to `#[plugin_impl]`
            /// (e.g., `BasicCalculator`).
            ///
            /// Returns `LoadError::PluginNotFound` if no descriptor with that
            /// name is in the inventory, or the errors of [`Self::from_handle`].
            pub fn in_process(plugin_name: &str) -> ::std::result::Result<Self, #crate_path::LoadError> {
                let desc = #crate_path::PluginHandle::find_in_process_descriptor(plugin_name)?;
                let handle = #crate_path::PluginHandle::from_descriptor(desc)?;
                Self::from_handle(handle)
            }

            /// Access the underlying handle for raw method calls or metadata.
            pub fn handle(&self) -> &#crate_path::PluginHandle {
                &self.handle
            }

            #(#methods)*
        }

        #[cfg(feature = "host")]
        impl #crate_path::TypedClient for #client_name {
            fn interface() -> #crate_path::PluginInterface {
                #crate_path::PluginInterface::new(
                    &#companion_mod::#layout_name,
                    &#companion_mod::#py_descriptor,
                    &#companion_mod::#wasm_descriptor,
                )
            }

            fn from_handle(
                handle: #crate_path::PluginHandle,
            ) -> ::std::result::Result<Self, #crate_path::LoadError> {
                // The method of the type, which checks the plugin.
                #client_name::from_handle(handle)
            }
        }
    }
}
