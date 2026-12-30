//! Gives the program its icon and the names Windows shows in its properties.
fn main() {
    println!("cargo::rerun-if-changed=docs/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("docs/icon.ico")
        .set("ProductName", "FROSTY FILES")
        .set("FileDescription", "FROSTY FILES")
        .set("CompanyName", "ATHARVA")
        .set("LegalCopyright", "© 2026 Atharva Gupta, MIT licence")
        .compile()
        .expect("the Windows SDK, which comes with the Visual Studio Build Tools");
}
