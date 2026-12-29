fn main() {
    println!("cargo:rustc-check-cfg=cfg(nika_has_c_kernels)");
    println!("cargo:rerun-if-changed=csrc/roofline_kernels.c");
    println!("cargo:rerun-if-changed=csrc/roofline_kernels.h");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var_os("CARGO_FEATURE_C_KERNELS").is_none() {
        return;
    }

    let mut build = cc::Build::new();
    build
        .file("csrc/roofline_kernels.c")
        .include("csrc")
        .std("c11")
        .opt_level(2)
        .warnings(true);

    match build.try_compile("nika_roofline_kernels") {
        Ok(()) => println!("cargo:rustc-cfg=nika_has_c_kernels"),
        Err(err) => println!(
            "cargo:warning=C benchmark kernels unavailable; falling back to MockBackend: {err}"
        ),
    }
}
