# ADR-04: Persistencia Local con SQLite Embebido (`rusqlite` bundled)

- **Estado:** Aceptada
- **Fecha:** 2026-12-25

## Contexto

La aplicación debe conservar de forma persistente:
- Criptomonedas seguidas (sembrando **Uniswap / UNI** por defecto).
- Histórico de cotizaciones obtenidas cada N minutos.
- Transacciones de compra y venta del portafolio.
- Reglas de alerta y su historial de disparos.
- Preferencias del usuario.

Todo esto debe funcionar de forma 100% local en Windows, sin instalar motores de base de datos externos ni depender de la nube.

## Alternativas evaluadas

1. **Archivos planos JSON/TOML**
   - *Desventajas:* Reescritura completa del archivo en cada snapshot de precio cada 10 minutos, riesgo de corrupción ante cortes de energía y consultas filtradas/ordenadas menos eficientes conforme crece el historial.
2. **SQLite externo (DLL enlazada dinámicamente)**
   - *Desventajas:* Requiere distribuir `sqlite3.dll` junto al ejecutable en Windows.
3. **SQLite embebido con `rusqlite` + feature `bundled`**
   - *Ventajas:* Compila la amalgamación oficial de SQLite directamente dentro del binario `.exe`; transacciones ACID, llaves foráneas en cascada, índices por `(asset_id, fetched_at)` y modo `WAL` para escritura segura y rápida.

## Decisión

Se adopta **`rusqlite` con `features = ["bundled"]`** almacenando un único archivo `data.db` en el directorio estándar de datos del usuario (`%APPDATA%\CryptoSeguimiento\data.db` en Windows, resuelto mediante el crate `directories`).

## Justificación

- **Portabilidad y respaldo trivial:** todos los datos viven en un único archivo local respaldable, además de las funciones explícitas de exportar/importar transacciones en CSV y JSON.
- **Exactitud numérica en almacenamiento:** los valores monetarios (`price_clp`, `price_usd`, `quantity`, `total_clp`, `fee_clp`, `threshold_value`) se almacenan como `TEXT` en formato decimal canónico y se reconstruyen a `rust_decimal::Decimal`, evitando pérdidas de precisión propias del tipo `REAL` (IEEE-754 `f64`).
- **Concurrencia limpia entre UI y Poller:** `Store` encapsula `Arc<Mutex<Connection>>` con `PRAGMA journal_mode = WAL`, `PRAGMA foreign_keys = ON` y `PRAGMA busy_timeout = 5000`, eliminando errores `SQLITE_BUSY` entre el hilo de fondo y la interfaz.

## Consecuencias

- Las pruebas unitarias e integración pueden usar `Store::open_in_memory()`, logrando suites rápidas y completamente aisladas sin crear archivos temporales.
- La primera compilación compila SQLite desde C mediante `cc` (tomando unos segundos adicionales), pero las compilaciones incrementales reutilizan el artefacto en caché.
