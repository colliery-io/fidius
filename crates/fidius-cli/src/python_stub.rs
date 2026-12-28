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

//! Python stub generator: turn a `#[plugin_interface]` trait into a `.py`
//! file the plugin author imports. Gives them type-hinted signatures and
//! the `__interface_hash__` constant the host expects at load time.
//!
//! The stub computes its hash via `fidius_core::hash::interface_hash` over
//! signature strings produced by `fidius_core::hash::signature_string` —
//! the same call path the proc macro uses, so the two are guaranteed to
//! agree byte-for-byte.

use std::path::Path;

use quote::ToTokens;
use syn::{File, FnArg, Item, ItemTrait, ReturnType, TraitItem, TraitItemFn, Type};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// One method extracted from a trait, ready for stub emission.
struct MethodSpec {
    name: String,
    /// Argument types as raw `to_token_stream().to_string()` — matches the
    /// proc macro's signature-string format exactly.
    arg_types: Vec<String>,
    /// Argument names paired with their parsed Python type hint.
    arg_names_with_py_types: Vec<(String, String)>,
    /// Return type stringified the same way as `arg_types` (empty string for
    /// methods returning `()`).
    return_type_string: String,
    /// Python type hint for the return value.
    return_py_type: String,
    /// `#[wire(raw)]` opt-in. Forces argument and return to bytes regardless
    /// of the underlying Rust signature.
    wire_raw: bool,
    /// `#[optional(...)]`: not in the interface hash, and the plugin can leave
    /// it out.
    optional: bool,
    /// Doc comment lines (without leading `///`).
    docs: Vec<String>,
}

impl MethodSpec {
    /// The arguments and the result that have no Python type, with their Rust type.
    fn untyped(&self) -> Vec<String> {
        let arguments = self.arg_names_with_py_types.iter().zip(&self.arg_types);
        let mut untyped: Vec<String> = arguments
            .filter(|((_, python), _)| python.contains("Any"))
            .map(|((name, _), rust)| format!("`{name}` is `{rust}` in Rust"))
            .collect();
        if self.return_py_type.contains("Any") {
            let rust = &self.return_type_string;
            untyped.push(format!("the result is `{rust}` in Rust"));
        }
        untyped
    }
}

/// Generate the contents of a Python stub file for the named trait found in
/// `interface_src`. If `requested_trait` is `None`, exactly one
/// `#[plugin_interface]` trait must be present.
pub fn generate_stub(interface_src: &Path, requested_trait: Option<&str>) -> Result<String> {
    let source = std::fs::read_to_string(interface_src)?;
    let parsed: File = syn::parse_file(&source)
        .map_err(|e| format!("failed to parse {}: {e}", interface_src.display()))?;

    let traits: Vec<&ItemTrait> = parsed
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Trait(t) if has_plugin_interface_attr(t) => Some(t),
            _ => None,
        })
        .collect();

    let target = pick_trait(&traits, requested_trait, interface_src)?;
    let methods = extract_methods(target)?;

    Ok(render_python_stub(&target.ident.to_string(), &methods))
}

/// Write the stub for the named trait to `out_path`. Special-cases `-` for stdout.
pub fn write_stub(interface_src: &Path, out_path: &Path, requested_trait: Option<&str>) -> Result {
    let stub = generate_stub(interface_src, requested_trait)?;
    if out_path.as_os_str() == "-" {
        print!("{stub}");
    } else {
        let len = stub.len();
        std::fs::write(out_path, stub)?;
        println!(
            "Wrote Python stub for trait to {} ({} bytes)",
            out_path.display(),
            len
        );
    }
    Ok(())
}

fn has_plugin_interface_attr(item: &ItemTrait) -> bool {
    item.attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .map(|s| s.ident == "plugin_interface")
            .unwrap_or(false)
    })
}

fn pick_trait<'a>(
    traits: &'a [&'a ItemTrait],
    requested: Option<&str>,
    src: &Path,
) -> Result<&'a ItemTrait> {
    match (traits.len(), requested) {
        (0, _) => Err(format!("no `#[plugin_interface]` trait found in {}", src.display()).into()),
        (1, None) => Ok(traits[0]),
        (_, None) => {
            let names: Vec<String> = traits.iter().map(|t| t.ident.to_string()).collect();
            Err(format!(
                "multiple `#[plugin_interface]` traits in {}: {}. Pass --trait-name to choose.",
                src.display(),
                names.join(", ")
            )
            .into())
        }
        (_, Some(name)) => traits
            .iter()
            .find(|t| t.ident == name)
            .copied()
            .ok_or_else(|| {
                format!(
                    "trait '{name}' not found in {}; available: {}",
                    src.display(),
                    traits
                        .iter()
                        .map(|t| t.ident.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .into()
            }),
    }
}

fn extract_methods(item: &ItemTrait) -> Result<Vec<MethodSpec>> {
    let mut out = Vec::new();
    for trait_item in &item.items {
        let TraitItem::Fn(method) = trait_item else {
            continue;
        };
        out.push(method_to_spec(method)?);
    }
    Ok(out)
}

fn method_to_spec(method: &TraitItemFn) -> Result<MethodSpec> {
    let wire_raw = method.attrs.iter().any(is_wire_raw_attr);

    let arg_types: Vec<String> = method
        .sig
        .inputs
        .iter()
        .filter_map(|arg| match arg {
            FnArg::Receiver(_) => None,
            FnArg::Typed(pat) => Some(token_string(&pat.ty)),
        })
        .collect();

    let arg_names_with_py_types: Vec<(String, String)> = method
        .sig
        .inputs
        .iter()
        .filter_map(|arg| match arg {
            FnArg::Receiver(_) => None,
            FnArg::Typed(pat) => {
                let name = match pat.pat.as_ref() {
                    syn::Pat::Ident(p) => argument_name(&p.ident.to_string()),
                    _ => "_arg".to_string(),
                };
                let py = if wire_raw {
                    "bytes".to_string()
                } else {
                    rust_type_to_python(&pat.ty)
                };
                Some((name, py))
            }
        })
        .collect();

    let (return_type_string, return_py_type) = match &method.sig.output {
        ReturnType::Default => (String::new(), "None".to_string()),
        ReturnType::Type(_, ty) => {
            let s = token_string(ty);
            let py = if wire_raw {
                // For Result<Vec<u8>, _> we still surface bytes — the error
                // path is bincode-encoded on the host side.
                "bytes".to_string()
            } else {
                rust_type_to_python(ty)
            };
            (s, py)
        }
    };

    let docs = method.attrs.iter().filter_map(extract_doc_line).collect();

    Ok(MethodSpec {
        name: method.sig.ident.to_string(),
        arg_types,
        arg_names_with_py_types,
        return_type_string,
        return_py_type,
        wire_raw,
        optional: method.attrs.iter().any(|a| a.path().is_ident("optional")),
        docs,
    })
}

fn is_wire_raw_attr(attr: &syn::Attribute) -> bool {
    if !attr.path().is_ident("wire") {
        return false;
    }
    let mut raw = false;
    let _ = attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("raw") {
            raw = true;
        }
        Ok(())
    });
    raw
}

/// A type as the interface macro writes it for the hash. In a macro the compiler
/// writes the tokens: with no space before a comma or a semicolon, except after
/// punctuation, as in `Vec < u8 > , u32`. Outside of one, `proc_macro2` writes
/// them, always with a space (FIDIUS-T-0255). `tests/stub_hash.rs` compares.
fn token_string<T: ToTokens>(t: &T) -> String {
    let tokens = t.to_token_stream().to_string();
    let mut text = String::with_capacity(tokens.len());
    for c in tokens.chars() {
        if matches!(c, ',' | ';') && text.ends_with(' ') {
            let before = text.trim_end().chars().next_back();
            let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | ')' | ']' | '}');
            if before.is_some_and(word) {
                text.truncate(text.trim_end().len());
            }
        }
        text.push(c);
    }
    text
}

/// The words that Python does not take as the name of an argument.
const PYTHON_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// The name of an argument in Python. The host gives arguments by their place, so
/// another name is safe.
fn argument_name(name: &str) -> String {
    let name = name.trim_start_matches("r#");
    if PYTHON_KEYWORDS.contains(&name) {
        format!("{name}_")
    } else {
        name.to_string()
    }
}

fn extract_doc_line(attr: &syn::Attribute) -> Option<String> {
    if !attr.path().is_ident("doc") {
        return None;
    }
    if let syn::Meta::NameValue(nv) = &attr.meta {
        if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) = &nv.value
        {
            return Some(s.value().trim().to_string());
        }
    }
    None
}

/// Map a Rust type to its Python type-hint counterpart. Unknown types fall
/// back to `Any`: see [`MethodSpec::untyped`].
fn rust_type_to_python(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => {
            let segs = &tp.path.segments;
            if segs.is_empty() {
                return "Any".to_string();
            }
            let last = segs.last().unwrap();
            let name = last.ident.to_string();

            // Generic helpers: Vec<T>, Option<T>, Result<T, E>
            if let syn::PathArguments::AngleBracketed(args) = &last.arguments {
                let type_args: Vec<&Type> = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        syn::GenericArgument::Type(t) => Some(t),
                        _ => None,
                    })
                    .collect();

                match name.as_str() {
                    "Vec" if type_args.len() == 1 => {
                        // Vec<u8> → bytes (special-case; matches raw-wire and Python idiom)
                        if is_u8(type_args[0]) {
                            return "bytes".to_string();
                        }
                        return format!("list[{}]", rust_type_to_python(type_args[0]));
                    }
                    "HashMap" | "BTreeMap" if type_args.len() == 2 => {
                        return format!(
                            "dict[{}, {}]",
                            rust_type_to_python(type_args[0]),
                            rust_type_to_python(type_args[1])
                        );
                    }
                    "Option" if type_args.len() == 1 => {
                        return format!("Optional[{}]", rust_type_to_python(type_args[0]));
                    }
                    "Result" if type_args.len() == 2 => {
                        // Python plugins surface `Result<T, E>` as a successful T;
                        // errors are raised via fidius.PluginError.
                        return rust_type_to_python(type_args[0]);
                    }
                    _ => {}
                }
            }

            match name.as_str() {
                "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" => {
                    "int".to_string()
                }
                "f32" | "f64" => "float".to_string(),
                "bool" => "bool".to_string(),
                "String" => "str".to_string(),
                _ => "Any".to_string(),
            }
        }
        Type::Reference(r) => match r.elem.as_ref() {
            Type::Path(p)
                if p.path
                    .segments
                    .last()
                    .map(|s| s.ident == "str")
                    .unwrap_or(false) =>
            {
                "str".to_string()
            }
            Type::Slice(s) if is_u8(&s.elem) => "bytes".to_string(),
            _ => "Any".to_string(),
        },
        Type::Tuple(t) if t.elems.is_empty() => "None".to_string(),
        _ => "Any".to_string(),
    }
}

fn is_u8(ty: &Type) -> bool {
    if let Type::Path(p) = ty {
        return p.path.get_ident().map(|i| i == "u8").unwrap_or(false);
    }
    false
}

fn render_python_stub(trait_name: &str, methods: &[MethodSpec]) -> String {
    // As the macro does: only required methods are in the interface hash.
    let signatures: Vec<String> = methods
        .iter()
        .filter(|m| !m.optional)
        .map(|m| {
            fidius_core::hash::signature_string(
                &m.name,
                &m.arg_types,
                &m.return_type_string,
                m.wire_raw,
                // The Python stub generator does not yet model server- or
                // client-streaming methods (streaming-Python authoring is a later
                // task); non-streaming until then.
                false,
                false,
            )
        })
        .collect();
    let sig_refs: Vec<&str> = signatures.iter().map(|s| s.as_str()).collect();
    let hash = fidius_core::hash::interface_hash(&sig_refs);

    let any_unsupported = methods.iter().any(|m| !m.untyped().is_empty());

    let mut out = String::new();
    out.push_str("# This file was generated by `fidius python-stub`. DO NOT EDIT BY HAND —\n");
    out.push_str("# regenerate when the underlying Rust interface changes.\n");
    out.push_str(&format!(
        "# Interface: {trait_name}  (interface_hash = {hash:#018x})\n\n"
    ));
    out.push_str("from __future__ import annotations\n\n");
    out.push_str("from typing import Any, Optional\n\n");
    out.push_str("from fidius import method\n\n");
    out.push_str(&format!("__interface_hash__ = {hash:#018x}\n\n"));

    if any_unsupported {
        out.push_str(
            "# Some method signatures contain Rust types that don't have a built-in Python\n\
            # mapping. The stub falls back to `Any` for those — fill in a more specific type\n\
            # if you can, and consider whether the host-side interface should be simplified.\n\n",
        );
    }

    for m in methods {
        for line in &m.docs {
            out.push_str(&format!("# {line}\n"));
        }
        if m.wire_raw {
            out.push_str("# (raw-wire method: bytes in / bytes out, no bincode)\n");
        }
        if m.optional {
            out.push_str(
                "# (optional method: delete this function if the plugin does not have it)\n",
            );
        }
        // On its own line: a comment in the signature would hide the rest of it.
        for untyped in m.untyped() {
            out.push_str(&format!("# TODO: {untyped}\n"));
        }
        out.push_str("@method\n");
        out.push_str(&format!("def {}(", m.name));
        let arg_text = m
            .arg_names_with_py_types
            .iter()
            .map(|(n, t)| format!("{n}: {t}"))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&arg_text);
        out.push_str(&format!(") -> {}:\n", m.return_py_type));
        out.push_str("    raise NotImplementedError\n\n");
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_methods(src: &str) -> (String, Vec<MethodSpec>) {
        let parsed: File = syn::parse_file(src).unwrap();
        let traits: Vec<&ItemTrait> = parsed
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Trait(t) if has_plugin_interface_attr(t) => Some(t),
                _ => None,
            })
            .collect();
        let t = traits[0];
        (t.ident.to_string(), extract_methods(t).unwrap())
    }

    #[test]
    fn primitive_type_mapping() {
        let src = r#"
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait Greeter: Send + Sync {
                fn greet(&self, name: String, count: i64, loud: bool) -> String;
            }
        "#;
        let (_name, methods) = parse_methods(src);
        let m = &methods[0];
        assert_eq!(m.name, "greet");
        assert_eq!(m.arg_names_with_py_types.len(), 3);
        assert_eq!(m.arg_names_with_py_types[0].1, "str");
        assert_eq!(m.arg_names_with_py_types[1].1, "int");
        assert_eq!(m.arg_names_with_py_types[2].1, "bool");
        assert_eq!(m.return_py_type, "str");
    }

    #[test]
    fn vec_u8_maps_to_bytes_even_without_wire_raw() {
        let src = r#"
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait Bytes: Send + Sync {
                fn round_trip(&self, data: Vec<u8>) -> Vec<u8>;
            }
        "#;
        let (_name, methods) = parse_methods(src);
        assert_eq!(methods[0].arg_names_with_py_types[0].1, "bytes");
        assert_eq!(methods[0].return_py_type, "bytes");
    }

    #[test]
    fn wire_raw_signatures_are_bytes() {
        let src = r#"
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait BytePipe: Send + Sync {
                #[wire(raw)]
                fn reverse(&self, data: Vec<u8>) -> Vec<u8>;
                fn name(&self) -> String;
            }
        "#;
        let (_name, methods) = parse_methods(src);
        assert!(methods[0].wire_raw);
        assert_eq!(methods[0].arg_names_with_py_types[0].1, "bytes");
        assert_eq!(methods[0].return_py_type, "bytes");
        assert!(!methods[1].wire_raw);
    }

    #[test]
    fn unknown_types_get_todo_marker() {
        let src = r#"
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait Custom: Send + Sync {
                fn process(&self, batch: MyCustomBatch) -> MyCustomResult;
            }
        "#;
        let (_name, methods) = parse_methods(src);
        assert_eq!(methods[0].arg_names_with_py_types[0].1, "Any");
        assert_eq!(methods[0].return_py_type, "Any");
        assert_eq!(methods[0].untyped().len(), 2);
    }

    /// A comment in a signature hid the end of it (FIDIUS-T-0255).
    #[test]
    fn no_comment_is_in_a_signature() {
        let (name, methods) = parse_methods(
            r#"
                #[plugin_interface(version = 1, buffer = PluginAllocated)]
                pub trait P: Send + Sync {
                    fn line(&self, value: Line, more: Vec<Line>) -> Option<Line>;
                    fn map(&self, value: HashMap<String, u32>) -> BTreeMap<String, Line>;
                }
            "#,
        );
        let stub = render_python_stub(&name, &methods);
        for line in stub.lines().filter(|l| l.starts_with("def ")) {
            assert!(!line.contains('#') && line.ends_with(':'), "{line}");
        }
        assert!(stub.contains("def line(value: Any, more: list[Any]) -> Optional[Any]:"));
        assert!(stub.contains("def map(value: dict[str, int]) -> dict[str, Any]:"));
        assert!(stub.contains("# TODO: `value` is `Line` in Rust\n"));
    }

    #[test]
    fn a_python_keyword_is_not_the_name_of_an_argument() {
        let (name, methods) = parse_methods(
            "#[plugin_interface(version = 1, buffer = PluginAllocated)]\n\
             pub trait P: Send + Sync { fn f(&self, from: u8, r#type: u8, r#in: u8); }",
        );
        let stub = render_python_stub(&name, &methods);
        assert!(
            stub.contains("def f(from_: int, type: int, in_: int) -> None:"),
            "{stub}"
        );
    }

    #[test]
    fn rendered_stub_hash_matches_macro() {
        // Use the same trait the cdylib raw-wire test uses, then compute the
        // same hash via `interface_hash` and assert the generated stub
        // contains it. This is the load-time-equivalence guarantee.
        let src = r#"
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait BytePipe: Send + Sync {
                #[wire(raw)]
                fn reverse(&self, data: Vec<u8>) -> Vec<u8>;
                fn name(&self) -> String;
            }
        "#;
        let (name, methods) = parse_methods(src);
        let stub = render_python_stub(&name, &methods);

        let sigs = vec![
            fidius_core::hash::signature_string(
                "reverse",
                &["Vec < u8 >".to_string()],
                "Vec < u8 >",
                true,
                false,
                false,
            ),
            fidius_core::hash::signature_string("name", &[], "String", false, false, false),
        ];
        let sig_refs: Vec<&str> = sigs.iter().map(|s| s.as_str()).collect();
        let expected = fidius_core::hash::interface_hash(&sig_refs);

        assert!(
            stub.contains(&format!("__interface_hash__ = {expected:#018x}")),
            "stub does not contain expected hash {expected:#018x}\n--- stub ---\n{stub}"
        );
    }

    #[test]
    fn optional_methods_are_not_in_the_stub_hash() {
        let v1 = r#"
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait Speaker: Send + Sync {
                fn say(&self, text: String) -> String;
            }
        "#;
        let v2 = r#"
            #[plugin_interface(version = 2, buffer = PluginAllocated)]
            pub trait Speaker: Send + Sync {
                fn say(&self, text: String) -> String;
                #[optional(since = 2)]
                fn whisper(&self, text: String) -> String;
            }
        "#;
        let stub = |src| {
            let (name, methods) = parse_methods(src);
            render_python_stub(&name, &methods)
        };
        let hash_line = |stub: &str| {
            stub.lines()
                .find(|l| l.starts_with("__interface_hash__"))
                .unwrap()
                .to_string()
        };
        let (v1, v2) = (stub(v1), stub(v2));
        assert_eq!(hash_line(&v1), hash_line(&v2));
        assert!(v2.contains("# (optional method: delete this function"));
        assert!(v2.contains("def whisper(text: str) -> str:"));
        assert!(!v1.contains("# (optional method"));
    }

    #[test]
    fn picks_named_trait_when_multiple_present() {
        let src = r#"
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait A: Send + Sync { fn a(&self) -> String; }
            #[plugin_interface(version = 1, buffer = PluginAllocated)]
            pub trait B: Send + Sync { fn b(&self) -> String; }
        "#;
        let parsed: File = syn::parse_file(src).unwrap();
        let traits: Vec<&ItemTrait> = parsed
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Trait(t) if has_plugin_interface_attr(t) => Some(t),
                _ => None,
            })
            .collect();

        let p = std::path::Path::new("test.rs");
        let chosen = pick_trait(&traits, Some("B"), p).unwrap();
        assert_eq!(chosen.ident, "B");

        let err = pick_trait(&traits, None, p).unwrap_err().to_string();
        assert!(err.contains("multiple"));

        let err = pick_trait(&traits, Some("Z"), p).unwrap_err().to_string();
        assert!(err.contains("not found"));
    }
}
