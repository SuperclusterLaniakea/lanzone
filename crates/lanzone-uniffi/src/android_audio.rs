//! Android 音频初始化：把 JavaVM 与 Application Context 交给 `ndk_context`，
//! 使 cpal / Oboe 能正常调用 AudioRecord / AudioTrack。
//!
//! 本动态库由 JNA `loadIndirect`（dlopen）加载，不会触发 `JNI_OnLoad`，
//! 因此 Kotlin 在 `System.loadLibrary("lanzone_uniffi")` 后主动调用
//! `Java_com_lanzone_app_MainActivity_initNativeContext`。

use std::ffi::CString;
use std::sync::Once;

extern "C" {
    fn __android_log_print(prio: i32, tag: *const std::ffi::c_char, fmt: *const std::ffi::c_char, ...) -> i32;
}

fn log_info(msg: &str) {
    if let (Ok(tag), Ok(fmt), Ok(text)) = (
        CString::new("LanZone"),
        CString::new("%s"),
        CString::new(msg),
    ) {
        unsafe { __android_log_print(4, tag.as_ptr(), fmt.as_ptr(), text.as_ptr()) };
    }
}

fn log_error(msg: &str) {
    if let (Ok(tag), Ok(fmt), Ok(text)) = (
        CString::new("LanZone"),
        CString::new("%s"),
        CString::new(msg),
    ) {
        unsafe { __android_log_print(6, tag.as_ptr(), fmt.as_ptr(), text.as_ptr()) };
    }
}

#[no_mangle]
pub extern "system" fn Java_com_lanzone_app_MainActivity_initNativeContext(
    env: jni::JNIEnv<'_>,
    _class: jni::objects::JClass<'_>,
    context: jni::objects::JObject<'_>,
) {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let vm = match env.get_java_vm() {
            Ok(vm) => vm,
            Err(e) => {
                log_error(&format!("获取 JavaVM 失败: {e}"));
                return;
            }
        };
        let global = match env.new_global_ref(context) {
            Ok(g) => g,
            Err(e) => {
                log_error(&format!("保存 Context 全局引用失败: {e}"));
                return;
            }
        };
        let vm_ptr = vm.get_java_vm_pointer() as *mut std::ffi::c_void;
        let ctx_ptr = global.as_obj().as_raw() as *mut std::ffi::c_void;
        std::mem::forget(global);
        unsafe { ndk_context::initialize_android_context(vm_ptr, ctx_ptr) };
        log_info("ndk_context 已初始化，Oboe 音频可用");
    });
}
