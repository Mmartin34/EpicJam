//! Gives the Windows executable its icon (`nmp-icon`).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    nmp_icon::windows::embed(nmp_icon::App::Server);
}
