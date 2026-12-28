//! Puts the icon in the Windows .exe, for all three programs. The .res files are the .ico files beside them;
//! after changing one: `echo 1 ICON "<name>.ico" > x.rc && llvm-rc /FO <name>.res x.rc` (or rc.exe).
use std::env::var;

fn main() {
    let dir = var("CARGO_MANIFEST_DIR").unwrap();
    let name = var("CARGO_PKG_NAME").unwrap();
    let root = if name == "ultra-karaoke" { dir } else { format!("{dir}/..") };
    let res = format!("{root}/packaging/windows/{name}.res");
    println!("cargo:rerun-if-changed={res}");
    if var("CARGO_CFG_TARGET_ENV").unwrap() == "msvc" {
        println!("cargo:rustc-link-arg-bins={res}");
    }
}
