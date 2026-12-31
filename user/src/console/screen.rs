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
