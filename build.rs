//! Script de compilación que toma `assets/icon.ico` como fuente única de verdad y:
//! 1. Genera un PNG optimizado de 256×256 en `$OUT_DIR/app_icon_runtime.png` para la ventana,
//!    bandeja del sistema, notificaciones Toast y cabecera UI.
//! 2. En Windows, embebe `assets/icon.ico` como recurso Win32 nativo dentro de
//!    `crypto-seguimiento.exe` vía `winresource`.

use std::env;
use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR no definido"));
    let ico_path = Path::new("assets/icon.ico");
    let source_img = image::open(ico_path)
        .unwrap_or_else(|e| panic!("no se pudo leer {}: {e}", ico_path.display()));

    // 1. Generar versión runtime optimizada (256x256 PNG) para todos los targets.
    generate_runtime_png(&source_img, &out_dir).expect("no se pudo generar app_icon_runtime.png");

    // 2. En Windows, incrustar el recurso de ícono Win32 (.ico) dentro del ejecutable .exe.
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let mut res = winresource::WindowsResource::new();

    // Si estamos compilando de forma cruzada desde Linux/macOS hacia x86_64-pc-windows-gnu,
    // indicar explícitamente las herramientas MinGW-w64.
    if cfg!(not(target_os = "windows")) && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
    {
        res.set_windres_path("x86_64-w64-mingw32-windres");
        res.set_ar_path("x86_64-w64-mingw32-ar");
    }

    res.set_icon(ico_path.to_str().expect("ruta .ico UTF-8"))
        .set("ProductName", "Crypto Seguimiento")
        .set(
            "FileDescription",
            "Crypto Seguimiento — Seguimiento de criptomonedas y portafolio en CLP",
        );

    res.compile()
        .expect("falló la compilación del recurso de ícono Win32 (.res)");
}

fn generate_runtime_png(img: &DynamicImage, out_dir: &Path) -> Result<(), String> {
    let resized = if img.width() == 256 && img.height() == 256 {
        img.clone()
    } else {
        img.resize_exact(256, 256, FilterType::Lanczos3)
    };
    let out_png = out_dir.join("app_icon_runtime.png");
    resized
        .save_with_format(&out_png, ImageFormat::Png)
        .map_err(|e| format!("error al escribir {}: {e}", out_png.display()))
}
