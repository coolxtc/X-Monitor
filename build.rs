use std::process::Command;

fn main() {
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");

    // 编译 NetworkStatistics 订阅 shim（C + blocks），打成静态库链接进二进制
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR missing");
    let obj = format!("{out_dir}/netstat_shim.o");
    let lib = format!("{out_dir}/libnetstat_shim.a");
    let status = Command::new("clang")
        .args(["-fblocks", "-O2", "-c", "src/netstat_shim.c", "-o", &obj])
        .status()
        .expect("failed to run clang for netstat shim");
    assert!(status.success(), "netstat shim compile failed");
    let status = Command::new("ar")
        .args(["rcs", &lib, &obj])
        .status()
        .expect("failed to run ar for netstat shim");
    assert!(status.success(), "netstat shim archive failed");
    println!("cargo:rustc-link-search=native={out_dir}");
    println!("cargo:rustc-link-lib=static=netstat_shim");
    println!("cargo:rerun-if-changed=src/netstat_shim.c");
    println!("cargo:rerun-if-changed=build.rs");
}
