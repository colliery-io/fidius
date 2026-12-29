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

//! The link from a generated client type to its interface.

use crate::error::LoadError;
use crate::handle::PluginHandle;
use crate::load_options::PluginInterface;

/// A generated `<Trait>Client`. `#[plugin_interface]` implements it for each
/// client, so one generic function can load a plugin of any interface:
///
/// ```ignore
/// fn load<C: TypedClient>(host: &PluginHost, path: &Path) -> Result<C, LoadError> {
///     let handle = host.load_path(path, None, &C::interface(), LoadOptions::new())?;
///     C::from_handle(handle)
/// }
/// ```
pub trait TypedClient: Sized {
    /// The interface that a plugin must have for this client.
    fn interface() -> PluginInterface;

    /// Wrap a loaded plugin. Fails when it does not have the interface of the
    /// client, as [`PluginHandle::check_interface`] does.
    fn from_handle(handle: PluginHandle) -> Result<Self, LoadError>;
}
