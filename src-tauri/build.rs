fn main() {
    // Las librerías del motor de voz (sherpa-onnx y onnxruntime) se buscan junto al ejecutable
    // y donde las pone el instalador.
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib/bondlang");
    // macOS: dentro del .app van en Contents/Frameworks.
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path");
    }
    tauri_build::build()
}
