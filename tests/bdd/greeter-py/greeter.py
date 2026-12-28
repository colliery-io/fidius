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
"""The Python plugin of the configuration scenarios."""


class Greeter:
    def __init__(self, config):
        self.greeting = config["greeting"]

    def greet(self, name):
        return f"{self.greeting}, {name}"


def __fidius_configure__(config):
    return Greeter(config)
