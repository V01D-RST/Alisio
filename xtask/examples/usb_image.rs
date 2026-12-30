//! Writes an image like the published one, with a log in it, for the test of the instructions on
//! Windows. The rest of `xtask` needs QEMU, and does not build there.

#[allow(dead_code)]
#[path = "../src/image.rs"]
mod image;

fn main() -> Result<(), String> {
    let path = std::env::args().nth(1).ok_or("usage: usb_image FILE")?;
    let files: [(&str, &[u8]); 3] = [
        ("/EFI/BOOT/BOOTX64.EFI", b"not a real loader"),
        ("/ALISIO/CMDLINE.TXT", b"report=always"),
        ("/ALISIO/LOG01.TXT", b"boot complete\n"),
    ];
    image::write(path.as_ref(), &files)
}
