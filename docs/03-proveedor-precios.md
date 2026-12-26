# ADR-03: Abstracción de Proveedores de Precios y Elección de CoinGecko

- **Estado:** Aceptada
- **Fecha:** 2026-12-25

## Contexto

La aplicación necesita consultar precios periódicamente (por defecto cada 10 minutos) en **pesos chilenos (CLP)** y **dólares estadounidenses (USD)**, partiendo por **Uniswap (UNI)** pero permitiendo agregar cualquier otra criptomoneda. Además, se requiere dejar la arquitectura preparada para incorporar otras fuentes como **Binance** en el futuro.

## Alternativas evaluadas

1. **Binance API + API externa de dólar CLP (ej. `mindicador.cl`)**
   - *Ventajas:* Latencia muy baja y gran liquidez en pares USDT.
   - *Desventajas:* Requiere coordinar dos APIs distintas (par `UNIUSDT` en Binance + tipo de cambio `USD/CLP`) y mapear manualmente símbolos de cada exchange.
2. **CoinGecko API v3 (`/simple/price` y `/search`)**
   - *Ventajas:* Entrega `CLP` y `USD` directamente en una sola llamada HTTP por lote para múltiples monedas, incluye variación 24h y buscador de monedas (`/search`), y no requiere API key obligatoria para polling cada 10 minutos (soportando además API Key gratuita *Demo* vía cabecera `x-cg-demo-api-key`).
   - *Desventajas:* En el nivel público sin API key puede aplicar límites de frecuencia (`HTTP 429`) si se consulta muy seguido.
3. **Arquitectura intercambiable (Trait `PriceProvider`) partiendo por CoinGecko**
   - Combina la simplicidad inmediata de CoinGecko con extensibilidad limpia para sumar Binance u otros exchanges más adelante.

## Decisión

Se define el trait **`PriceProvider`** junto con un **`ProviderRegistry`** en `src/provider/mod.rs`, implementando **`CoinGeckoProvider`** en `src/provider/coingecko.rs` como proveedor inicial.

```rust
pub trait PriceProvider: Send + Sync {
    fn name(&self) -> &str;
    fn fetch_prices(&self, assets: &[Asset]) -> Result<HashMap<String, PriceQuote>, ProviderError>;
    fn search_assets(&self, query: &str) -> Result<Vec<AssetSearchResult>, ProviderError>;
}
```

## Justificación

- **Una sola petición HTTP por ciclo:** todas las monedas activas se consultan en un único `GET /simple/price?ids=...&vs_currencies=clp,usd&include_24hr_change=true`, lo que para un intervalo de 10 minutos equivale a solo ~6 peticiones/hora (muy por debajo de las cuotas gratuitas).
- **Resiliencia y TLS sin OpenSSL:** se utiliza `reqwest` (modo `blocking`) con `rustls-tls` y timeout de 15 segundos, evitando dependencias de OpenSSL en Windows y manejando explícitamente respuestas `HTTP 429` con un mensaje accionable para el usuario.
- **Testabilidad:** `CoinGeckoProvider::set_base_url` permite ejecutar pruebas contra un servidor HTTP local efímero sin depender de conexión a Internet.

## Consecuencias

- Añadir `BinanceProvider` (u otro exchange local como Buda) en una versión futura solo requiere implementar `PriceProvider` y registrarlo en `ProviderRegistry` en `src/main.rs`, sin modificar almacenamiento, poller ni pestañas de UI.
