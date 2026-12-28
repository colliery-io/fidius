# Copyright 2026 Colliery, Inc.
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.
"""The Python plugin of the calling feature. The suite adds the interface hash."""

from fidius import PluginError, method


@method
def name():
    return "speaker"


@method
def join(a, b, c, d):
    return f"{a}|{b}|{str(c).lower()}|{d}"


@method
def echo_text(value):
    return value


@method
def echo_signed(value):
    return value


@method
def echo_unsigned(value):
    return value


@method
def echo_fraction(value):
    return value


@method
def echo_option(value):
    return value


@method
def echo_list(value):
    return value


@method
def echo_map(value):
    return value


@method
def echo_line(value):
    return value


@method
def echo_shape(value):
    return value


@method
def reverse(data):
    return data[::-1]


@method
def refuse():
    raise PluginError("NOT_ALLOWED", "the speaker is asleep", {"until": "morning"})


@method
def crash():
    raise RuntimeError("the speaker broke")
