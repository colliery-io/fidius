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
"""The Python plugin of the stream scenarios."""

from fidius import method


@method
def count(items):
    yield from range(items)


@method
def sum(input):
    total = 0
    for item in input:
        total += item
    return total


@method
def double(input):
    for item in input:
        yield item * 2


@method
def fail():
    yield 0
    yield 1
    raise RuntimeError("the stream broke")
