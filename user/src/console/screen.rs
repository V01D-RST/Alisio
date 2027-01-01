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

//! The screen that the firmware leaves ready, as something to draw on.

use alisio_abi::boot::PixelFormat;
use alisio_abi::program::*;
use alisio_text::terminal::{Canvas, Color};

use crate::devices::{Device, Registers, look_at};

pub struct Screen {
    colors: Registers,
    width: usize,
    height: usize,
    /// From the start of a row to that of the next one.
    stride: usize,
    format: PixelFormat,
}

impl Screen {
    /// Puts it at that address of this space. The handle must stay open.
    pub fn drive(device: Handle, space: Handle, address: u64) -> Result<Self, Error> {
        let says = |offset| look_at(device, offset);
        let [width, height, stride] = [built_in::WIDTH, built_in::HEIGHT, built_in::STRIDE].map(says);
        let format = PixelFormat(says(built_in::FORMAT)?);
        let colors = Device::drive(device)?.registers(0, space, address)?;
        Ok(Self {
            colors,
            width: width? as usize,
            height: height? as usize,
            stride: stride? as usize,
            format,
        })
    }
}

impl Canvas for Screen {
    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn write_row(&mut self, x: usize, y: usize, pixels: &[Color]) {
        for (index, &Color(color)) in pixels.iter().enumerate() {
            let place = y * self.stride + x + index;
            // SAFETY: they are only colors.
            unsafe { self.colors.write(4 * place as u64, self.format.encode(color)) };
        }
    }
}
