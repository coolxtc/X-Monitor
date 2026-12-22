use std::process::Command;

// 编译单个 C shim（C + blocks）为目标文件，返回 .o 路径；并登记 rerun-if-changed
fn compile_shim(out_dir: &str, name: &str) -> String {
    let src = format!("src/{name}.c");
    let obj = format!("{out_dir}/{name}.o");
    // 按目标架构传 -arch，交叉编译（如 x86_64 host 构建 arm64）时 shim 与主二进制架构一致
    let mut clang = Command::new("clang");
    match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => {
            clang.args(["-arch", "arm64"]);
        }
        Ok("x86_64") => {
            clang.args(["-arch", "x86_64"]);
        }
        _ => {}
    }
    let status = clang
        .args(["-fblocks", "-O2", "-c", &src, "-o", &obj])
        .status()
        .unwrap_or_else(|e| panic!("failed to run clang for {name} shim: {e}"));
    assert!(status.success(), "{name} shim compile failed");
    println!("cargo:rerun-if-changed={src}");
    obj
}

fn main() {
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");

    // 编译 NetworkStatistics 订阅 shim 与 UserNotifications 通知 shim（C + blocks），
    // 打进同一个静态库链接进二进制（链接行保持不变）
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR missing");
    let netstat_obj = compile_shim(&out_dir, "netstat_shim");
    let notify_obj = compile_shim(&out_dir, "notify_shim");
    let lib = format!("{out_dir}/libnetstat_shim.a");
    let status = Command::new("ar")
        .args(["rcs", &lib, &netstat_obj, &notify_obj])
        .status()
        .expect("failed to run ar for shims");
    assert!(status.success(), "shim archive failed");
    println!("cargo:rustc-link-search=native={out_dir}");
    println!("cargo:rustc-link-lib=static=netstat_shim");
    println!("cargo:rerun-if-changed=build.rs");
}
