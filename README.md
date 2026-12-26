<div align="center">
  <h1>Crypto Seguimiento</h1>
  <img src="./assets/icon.ico" alt="Crypto Seguimiento" width="256" />

  <p>
    <img src="https://img.shields.io/badge/Rust-Edition_2024-DEA584?logo=rust&logoColor=white" alt="Rust Edition 2024" />
    <img src="https://img.shields.io/badge/GUI-egui%20%2F%20eframe-2B6CB0" alt="GUI egui / eframe" />
    <img src="https://img.shields.io/badge/Database-SQLite-003B57?logo=sqlite&logoColor=white" alt="SQLite" />
    <img src="https://img.shields.io/badge/Platform-Windows_10%2F11-0078D6?logo=windows&logoColor=white" alt="Windows 10/11" />
    <img src="https://img.shields.io/badge/Version-0.3.0-2EA44F" alt="Version 0.3.0" />
    <img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="License MIT" />
  </p>
</div>

Aplicación de escritorio desarrollada **100% en Rust** con **`egui` (`eframe`)** para el seguimiento periódico de precios de criptomonedas, alertas de escritorio configurables y gestión de portafolio en **CLP (Pesos Chilenos)** y **USD**.

> **Compatibilidad de sistemas operativos:** el desarrollo principal está orientado a **Windows 10/11**. La aplicación mantiene compatibilidad *best-effort* con **Linux** y **macOS**, pero **no se garantiza** que todas las funciones operen correctamente fuera de Windows.

Viene preconfigurada para seguir **Uniswap (`UNI`)**, pero permite buscar y agregar cualquier criptomoneda soportada por CoinGecko.

---

## Características principales

- **Seguimiento periódico configurable:** consulta precios automáticamente cada **10 minutos** por defecto (ajustable desde 1 minuto) + botón de **Actualizar ahora**.
- **Precios en CLP y USD:** muestra cotizaciones en pesos chilenos y dólares junto a la variación de 24h, guardando automáticamente el histórico en **SQLite** local.
- **Bandeja del sistema (System Tray) con *tooltip* dinámico e instancia única:**
  - Garantiza **una sola instancia** en ejecución: si abres el `.exe` nuevamente, restaura y enfoca la ventana existente sin crear procesos ni íconos duplicados.
  - Incluye la opción **"Seguir ejecutando en segundo plano al cerrar"** (activada por defecto en *Ajustes*); si la desactivas, cerrar la ventana (`X`) termina el proceso por completo.
  - **Al posicionar el mouse sobre el ícono de la bandeja**, muestra los últimos precios obtenidos de las monedas en seguimiento y la hora de actualización (respetando el límite nativo de 127 caracteres de Windows).
  - Menú contextual rápido: *Abrir*, *Actualizar precios ahora*, *Pausar/Reanudar alertas* y *Salir*.
- **Alertas de escritorio (Windows Toast):**
  - Reglas por precio objetivo (`sube sobre` / `baja de`) o variación porcentual (`+%`, `-%`, `±%`) respecto a un precio manual o a tu **precio promedio de compra (DCA)**, en CLP o USD.
  - Control anti-spam con **enfriamiento (*cooldown*)** configurable y opción de **disparo único (*one-shot*)**.
  - Disparo directo desde el hilo de fondo incluso cuando la ventana está minimizada en la bandeja.
- **Portafolio y balance en CLP (DCA exacto):**
  - Registro de compras y ventas con fecha, cantidad, monto real pagado en CLP, comisiones y notas.
  - Cálculo exacto con **`rust_decimal`**: saldo actual, costo promedio ponderado, precio **break-even** (CLP y USD), **P&L No Realizado** y **P&L Realizado**.
- **Simulador de venta:** calcula al instante bruto, comisiones (`%` y/o monto fijo CLP), neto a recibir y ganancia/pérdida estimada en CLP al vender una cantidad (con atajos `25%`, `50%`, `100%`) a un precio objetivo.
- **Exportar e importar (CSV / JSON):** respalda o migra tus transacciones mediante diálogos nativos de Windows.
- **Inicio automático con Windows:** opcional desde *Ajustes* (usa `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, sin permisos de administrador).
- **Proveedor intercambiable:** diseñado sobre el trait `PriceProvider` (iniciando con **CoinGecko** y listo para incorporar Binance u otros exchanges en el futuro).

---

## Aviso importante

> **Proyecto *vibecodeado*, sin auditoría, NO apto para finanzas ni seguridad criptográfica:**
> - Esta aplicación fue desarrollada mediante *vibecoding* con asistencia de inteligencia artificial y **su código fuente no ha sido auditado**.
> - **No es apta para uso en finanzas** (inversión, trading, contabilidad, control tributario ni gestión de capital real) y **no debe utilizarse con fines financieros**.
> - **No está pensada ni diseñada para ser criptográficamente segura** y **no debe emplearse con fines de seguridad criptográfica** ni para almacenar claves privadas, frases semilla o información sensible.
> - Su uso es estrictamente experimental/educativo y bajo total responsabilidad del usuario.
> 
---

## Ejemplos

### Resumen

<p align="center">
  <img src="./img/resumen.png" alt="Vista Resumen de Crypto Seguimiento" width="800" />
</p>

### Portafolio

<p align="center">
  <img src="./img/portafolio.png" alt="Vista Portafolio de Crypto Seguimiento" width="800" />
</p>

---

## Decisiones de arquitectura (`/docs`)

Todas las decisiones técnicas (incluyendo la comparativa **Rust vs. Go**, el uso de `egui`, SQLite embebido, `rust_decimal` y el manejo del System Tray de Windows) están documentadas con su contexto y justificación en [`docs/README.md`](./docs/README.md).

---

## Estructura del proyecto

```text
Crypto-seguimiento/
├── Cargo.toml
├── .cargo/config.toml           # Linker MinGW para cross-compile Windows desde Linux
├── assets/
│   └── icon.ico                 # Ícono embebido para ejecutable, ventana y System Tray
├── docs/                        # Registros de decisiones de arquitectura (ADRs)
├── src/
│   ├── main.rs                  # Punto de entrada GUI Windows
│   ├── lib.rs                   # Módulos públicos de la aplicación
│   ├── domain/                  # Modelos puros y formateo CLP/USD
│   ├── storage/                 # Persistencia SQLite embebida (%APPDATA%\CryptoSeguimiento\data.db)
│   ├── provider/                # Trait PriceProvider + CoinGeckoProvider
│   ├── portfolio/               # Motor DCA, P&L CLP/USD y simulador de venta
│   ├── alerts/                  # Evaluador determinista de umbrales y cooldown
│   ├── poller/                  # Hilo periódico de consulta y despacho de Toast
│   ├── ioexport/                # Exportación/Importación CSV y JSON
│   ├── platform/                # Integración nativa Windows (tray-icon, Toast, winreg) y tooltip
│   └── ui/                      # Interfaz egui por pestañas
└── tests/
    └── core_tests.rs            # Pruebas de integración y dominio
```

---

## Compilación y ejecución

### En Windows (recomendado para uso local)

**Requisitos:**
- [Rustup](https://rustup.rs/) (con toolchain `msvc` o `gnu`).

```powershell
# Ejecutar en modo desarrollo
cargo run

# Compilar ejecutable optimizado para Windows (sin ventana de consola)
cargo build --release
```

El ejecutable autocontenido quedará en:
```text
target\release\crypto-seguimiento.exe
```

No requiere instalar DLL externas ni SQLite: basta copiar o ejecutar `crypto-seguimiento.exe`. La base de datos se crea automáticamente en `%APPDATA%\CryptoSeguimiento\data.db`.

### Compilación cruzada a Windows `.exe` desde Linux

Requiere el target `x86_64-pc-windows-gnu` y `gcc-mingw-w64-x86-64`:

```bash
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

El binario resultante quedará en:
```text
target/x86_64-pc-windows-gnu/release/crypto-seguimiento.exe
```

---

## Pruebas y calidad de código

```bash
# Ejecutar toda la suite de pruebas unitarias e integración
cargo test

# Verificar buenas prácticas y advertencias con Clippy
cargo clippy --all-targets

# Verificar formato estándar de Rust
cargo fmt --check
```

---

## Uso rápido

1. **Resumen:** verifica el precio actual de **UNI** en CLP y USD, tu balance total y el estado de la próxima actualización.
2. **Portafolio:** registra tus compras y ventas ingresando **Monto Total CLP + Precio Unit. CLP** (calcula automáticamente las monedas) o cantidad manual, y exporta respaldos en CSV/JSON cuando necesites.
3. **Alertas:** crea reglas por precio o variación porcentual (manual o sobre tu costo promedio DCA) y valida las notificaciones con **Probar notificación de escritorio**.
4. **Simulador de Venta:** selecciona una moneda, elige `25%`, `50%`, `100%` o una cantidad manual y prueba distintos precios objetivo en CLP o USD.
5. **Ajustes:** ajusta el **tamaño de fuente / escala de interfaz** (`80%` – `200%`), el intervalo de consulta (por defecto 10 min), el comportamiento al cerrar, el inicio automático con Windows o busca y agrega más criptomonedas.
6. **Ícono de la aplicación:** `assets/icon.ico` es la fuente única de verdad; al compilar (`cargo build --release`), `build.rs` embebe el recurso Win32 `.ico` directamente en el `.exe` y genera un PNG optimizado para reutilizar el mismo ícono en la ventana, la bandeja del sistema, las notificaciones Toast y la cabecera de la interfaz.




