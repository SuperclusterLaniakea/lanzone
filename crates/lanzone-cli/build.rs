fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon/lanzone.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon/lanzone.ico");
        res.compile().expect("嵌入 Windows 应用图标失败");
    }
}
