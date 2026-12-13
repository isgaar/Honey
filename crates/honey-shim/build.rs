fn main() {
    #[cfg(target_os = "linux")]
    {
        // rustc already emits an anonymous version script that exports exactly the
        // `#[no_mangle] pub extern "C"` symbols (unversioned, like the system libfreetype.so.6).
        // Passing a second anonymous script makes GNU ld >= 2.46 abort with
        // "anonymous version tag cannot be combined with other version tags".
        println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libfreetype.so.6");
    }
}
