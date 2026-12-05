//! 调用生成器导出 Swift 绑定，避免手写跨语言内存管理。
fn main() {
    uniffi::uniffi_bindgen_main();
}
