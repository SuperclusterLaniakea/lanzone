fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    // Android NDK 的 C++ 运行时不随系统提供完整符号（如 __cxa_pure_virtual），
    // 静态 C++ 目标文件引入的引用必须由 libc++_shared.so 在 dlopen 时解析。
    if target.contains("linux-android") {
        println!("cargo:rustc-link-lib=c++_shared");
    }
}
