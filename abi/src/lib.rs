// Copyright 2027 V01D-RST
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

//! Types shared by separately built parts of Alisio. No dependencies, no logic beyond validation and
//! the format of what they exchange.
#![no_std]
#![forbid(unsafe_code)]

pub mod archive;
pub mod boot;
pub mod crash_log;
pub mod probe;
pub mod program;
pub mod qemu;
