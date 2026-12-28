//! combase.dll for Windows 7, which has the functions the programs take from it in ole32.dll.
//! Built by fetch-windows-tools.sh, where the exports are listed; there is no code of its own.
#![no_std]

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
