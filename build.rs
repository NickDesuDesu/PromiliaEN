// Use Windows' themed controls and keyboard focus indicators for the desktop executable.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=PromiliaEN-GUI=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=PromiliaEN-GUI=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}
