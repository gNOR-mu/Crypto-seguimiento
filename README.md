# Crypto Seguimiento

Aplicación de escritorio para **Windows 10/11** desarrollada **100% en Rust** con **`egui` (`eframe`)** para el seguimiento periódico de precios de criptomonedas, alertas de escritorio configurables y gestión de portafolio en **CLP (Pesos Chilenos)** y **USD**.

Viene preconfigurada para seguir **Uniswap (`UNI`)**, pero permite buscar y agregar cualquier criptomoneda soportada por CoinGecko.

---

## Características principales

- **Seguimiento periódico configurable:** consulta precios automáticamente cada **10 minutos** por defecto (ajustable desde 1 minuto) + botón de **Actualizar ahora**.
- **Precios en CLP y USD:** muestra cotizaciones en pesos chilenos y dólares junto a la variación de 24h, guardando automáticamente el histórico en **SQLite** local.
- **Bandeja del sistema (System Tray) con *tooltip* dinámico:**
  - Al cerrar la ventana (`X`), puede mantenerse corriendo en segundo plano junto al reloj de Windows.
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

## Decisiones de arquitectura (`/docs`)

Todas las decisiones técnicas (incluyendo la comparativa **Rust vs. Go**, el uso de `egui`, SQLite embebido, `rust_decimal` y el manejo del System Tray de Windows) están documentadas con su contexto y justificación en [`docs/README.md`](./docs/README.md).

---

## Estructura del proyecto

```text
Crypto-seguimiento/
├── Cargo.toml
├── .cargo/config.toml           # Linker MinGW para cross-compile Windows desde Linux
├── assets/
│   └── icon.png                 # Ícono embebido para ventana y System Tray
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

### Releases automáticos con GitHub Actions

El workflow [`.github/workflows/release-windows.yml`](./.github/workflows/release-windows.yml) compila automáticamente el ejecutable en `windows-latest` cada vez que publicas un **Release** en GitHub (o al ejecutarlo manualmente desde la pestaña **Actions**):

1. Valida formato (`cargo fmt --check`), lints (`cargo clippy`) y pruebas (`cargo test --locked`).
2. Compila `crypto-seguimiento.exe` en modo `--release`.
3. Adjunta al Release el ejecutable `crypto-seguimiento-windows-x86_64.exe` junto con su archivo de verificación `crypto-seguimiento-windows-x86_64.exe.sha256`.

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
2. **Portafolio:** registra tus compras y ventas ingresando el monto real en CLP (o usa **Autocompletar** con el precio vigente) y exporta respaldos en CSV/JSON cuando necesites.
3. **Alertas:** crea reglas por precio o variación porcentual (manual o sobre tu costo promedio DCA) y valida las notificaciones con **Probar notificación de escritorio**.
4. **Simulador de Venta:** selecciona una moneda, elige `25%`, `50%`, `100%` o una cantidad manual y prueba distintos precios objetivo en CLP o USD.
5. **Ajustes:** ajusta el intervalo de consulta (por defecto 10 min), activa el inicio automático con Windows o busca y agrega más criptomonedas.
6. **Bandeja del sistema:** al cerrar la ventana con `X`, la app continúa en el área de notificación; pasa el mouse sobre el ícono para ver los últimos precios al instante.
