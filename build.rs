//! Script de compilación que toma `assets/icon.png` como fuente única de verdad y:
//! 1. Genera un PNG optimizado de 256×256 en `$OUT_DIR/app_icon_runtime.png` para la ventana,
//!    bandeja del sistema, notificaciones Toast y cabecera UI (evitando inflar el binario si
//!    el PNG original es 2048×2048+).
//! 2. En Windows, genera un `.ico` multiresolución (16..256 px) y lo embebe como recurso
//!    Win32 nativo dentro de `crypto-seguimiento.exe` vía `winresource`.

use std::env;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.png");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR no definido"));
    let png_path = Path::new("assets/icon.png");
    let source_img = image::open(png_path)
        .unwrap_or_else(|e| panic!("no se pudo leer {}: {e}", png_path.display()));

    // 1. Generar versión runtime optimizada (256x256 PNG) para todos los targets.
    generate_runtime_png(&source_img, &out_dir).expect("no se pudo generar app_icon_runtime.png");

    // 2. En Windows, incrustar el recurso de ícono Win32 (.ico) dentro del ejecutable .exe.
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let ico_path =
        prepare_windows_ico(&source_img, png_path, &out_dir).expect("no se pudo preparar .ico");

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

/// Usa `assets/icon.ico` si existe y es más reciente que `assets/icon.png`;
/// en caso contrario genera un `.ico` multiresolución (16..256 px) desde `assets/icon.png`.
fn prepare_windows_ico(
    img: &DynamicImage,
    png_path: &Path,
    out_dir: &Path,
) -> Result<PathBuf, String> {
    let custom_ico = Path::new("assets/icon.ico");
    if custom_ico.exists() {
        let use_custom = match (fs::metadata(custom_ico), fs::metadata(png_path)) {
            (Ok(ico_m), Ok(png_m)) => match (ico_m.modified(), png_m.modified()) {
                (Ok(ico_t), Ok(png_t)) => ico_t >= png_t,
                _ => true,
            },
            (Ok(_), Err(_)) => true,
            _ => false,
        };
        if use_custom {
            return Ok(custom_ico.to_path_buf());
        }
    }

    let sizes: [u32; 6] = [16, 32, 48, 64, 128, 256];
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());

    for size in sizes {
        let resized = img.resize_exact(size, size, FilterType::Lanczos3);
        let mut buf = Cursor::new(Vec::new());
        resized
            .write_to(&mut buf, ImageFormat::Png)
            .map_err(|e| format!("error al codificar PNG {size}x{size}: {e}"))?;
        frames.push((size, buf.into_inner()));
    }

    let ico_bytes = encode_png_ico(&frames);
    let out_ico = out_dir.join("app_icon.ico");
    fs::write(&out_ico, ico_bytes)
        .map_err(|e| format!("no se pudo escribir {}: {e}", out_ico.display()))?;
    Ok(out_ico)
}

/// Codifica un archivo `.ico` estándar (Windows Vista/10/11) con payloads PNG RGBA de 32 bits.
fn encode_png_ico(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let count = frames.len() as u16;
    let header_size = 6usize + (frames.len() * 16);
    let total_payload: usize = frames.iter().map(|(_, data)| data.len()).sum();

    let mut out = Vec::with_capacity(header_size + total_payload);
    out.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    out.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (ICON)
    out.extend_from_slice(&count.to_le_bytes()); // idCount

    let mut offset = header_size as u32;
    for (size, data) in frames {
        let dim: u8 = if *size >= 256 { 0 } else { *size as u8 };
        out.push(dim); // bWidth (0 = 256)
        out.push(dim); // bHeight (0 = 256)
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount (RGBA)
        out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += data.len() as u32;
    }

    for (_, data) in frames {
        out.extend_from_slice(data);
    }
    out
}
