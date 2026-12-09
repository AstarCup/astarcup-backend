// 部署兼容：rosu-map 内部使用 f32::acos()，在高版本 glibc 上会链接
// acosf@GLIBC_2.43；部署服务器的 glibc 较旧时会直接启动失败。
// 这里自行实现 acosf：转 double 调用 acos（GLIBC_2.2.5 符号），避免该依赖。
// 直接用 f32 的 atan2/sqrt 同样会命中 GLIBC_2.43，故走 f64 版本。

#[unsafe(no_mangle)]
pub extern "C" fn acosf(x: f32) -> f32 {
    (x as f64).acos() as f32
}
