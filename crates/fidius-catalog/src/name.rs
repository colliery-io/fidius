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

//! Names of namespaces, packages, versions and plugins, and the form
//! `package@version::Plugin`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::CatalogError;

/// The longest name, in bytes. A backend encodes a name as a file name, which
/// can take 3 bytes for each one, and most file systems stop at 255.
const MAX_LEN: usize = 80;

/// A namespace, a package name, a version or a plugin name.
///
/// Refused: an empty name, `.` and `..`, a name longer than 80 bytes, and a
/// name with `:`, `@`, a path separator, a space or a control character.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

impl Name {
    /// Check a name.
    pub fn new(name: impl Into<String>) -> Result<Self, CatalogError> {
        let name = name.into();
        let refused =
            |c: char| matches!(c, ':' | '@' | '/' | '\\') || c.is_whitespace() || c.is_control();
        let reason = if name.is_empty() {
            "it is empty".to_string()
        } else if name == "." || name == ".." {
            "it is a path".to_string()
        } else if name.len() > MAX_LEN {
            format!("it is longer than {MAX_LEN} bytes")
        } else if let Some(c) = name.chars().find(|c| refused(*c)) {
            format!("it contains {c:?}")
        } else {
            return Ok(Self(name));
        };
        Err(CatalogError::InvalidName { name, reason })
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Name {
    type Err = CatalogError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::new(name)
    }
}

impl TryFrom<String> for Name {
    type Error = CatalogError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0
    }
}

/// What a load asks for: `package@version::Plugin`. The version and the plugin
/// are optional.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PluginRef {
    /// The package.
    pub package: Name,
    /// The version. `None`: the active one.
    pub version: Option<Name>,
    /// The plugin in the package. `None`: the only one.
    pub plugin: Option<Name>,
}

impl FromStr for PluginRef {
    type Err = CatalogError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (package, plugin) = match text.split_once("::") {
            Some((package, plugin)) => (package, Some(plugin)),
            None => (text, None),
        };
        let (package, version) = match package.split_once('@') {
            Some((package, version)) => (package, Some(version)),
            None => (package, None),
        };
        let parse = || {
            Ok(Self {
                package: package.parse()?,
                version: version.map(str::parse).transpose()?,
                plugin: plugin.map(str::parse).transpose()?,
            })
        };
        parse().map_err(|e: CatalogError| CatalogError::InvalidReference {
            reference: text.to_string(),
            reason: e.to_string(),
        })
    }
}

impl fmt::Display for PluginRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.package)?;
        if let Some(version) = &self.version {
            write!(f, "@{version}")?;
        }
        if let Some(plugin) = &self.plugin {
            write!(f, "::{plugin}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_four_forms() {
        for (text, package, version, plugin) in [
            ("blur", "blur", None, None),
            ("blur::BoxBlur", "blur", None, Some("BoxBlur")),
            ("blur@1.2.0", "blur", Some("1.2.0"), None),
            (
                "blur@1.2.0-rc.1+b5::BoxBlur",
                "blur",
                Some("1.2.0-rc.1+b5"),
                Some("BoxBlur"),
            ),
        ] {
            let parsed: PluginRef = text.parse().unwrap();
            assert_eq!(parsed.package.as_str(), package);
            assert_eq!(parsed.version.as_ref().map(Name::as_str), version);
            assert_eq!(parsed.plugin.as_ref().map(Name::as_str), plugin);
            assert_eq!(parsed.to_string(), text);
        }
    }

    #[test]
    fn refuses_each_other_form() {
        for text in [
            "",
            "@",
            "::",
            "@1.0",
            "::BoxBlur",
            "blur@",
            "blur::",
            "blur@::BoxBlur",
            "blur@1.0::",
            "blur@1.0@2.0",
            "blur::A::B",
            "blur::BoxBlur@1.0",
            "blur:BoxBlur",
            "blur:::BoxBlur",
            "blur@1.0:BoxBlur",
            " blur",
            "blur@1.0 ",
            "../blur",
            "blur@../1.0",
            "blur@..",
            "..::BoxBlur",
        ] {
            let e = text.parse::<PluginRef>().unwrap_err();
            assert!(
                matches!(e, CatalogError::InvalidReference { .. }),
                "{text}: {e}"
            );
        }
    }

    #[test]
    fn refuses_names_that_are_not_safe() {
        for name in [
            "", ".", "..", "a::b", "a:b", "a@b", "a/b", "a\\b", "a b", "a\tb", "a\0b", "a\nb",
        ] {
            assert!(Name::new(name).is_err(), "{name:?}");
        }
        assert!(Name::new("x".repeat(80)).is_ok());
        assert!(Name::new("x".repeat(81)).is_err());
        for name in ["blur", "blur-filter", "Blur_2", "...", "1.2.0", "é"] {
            assert!(Name::new(name).is_ok(), "{name:?}");
        }
    }
}
