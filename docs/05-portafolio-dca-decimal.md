# ADR-05: Portafolio en CLP con Costo Promedio (DCA), `rust_decimal` y Simulador de Venta

- **Estado:** Aceptada
- **Fecha:** 2026-12-25

## Contexto

Un requisito central es registrar operaciones a lo largo del tiempo ("el día X compré cierta cantidad, luego seguí comprando o vendí") y mostrar el balance real respecto a **CLP**, considerando además un simulador rápido de venta ("¿cuánto gano en CLP si vendo a precio X?").

En Chile, el rendimiento real de una inversión en criptomonedas depende tanto del precio de la cripto en USD como de la fluctuación del tipo de cambio **USD/CLP** y de las comisiones pagadas en cada operación.

## Alternativas evaluadas

1. **Cálculo basado únicamente en USD convertido al dólar actual**
   - *Desventajas:* Distorsiona la ganancia/pérdida real en pesos chilenos si el dólar subió o bajó significativamente desde la fecha de compra.
2. **Método FIFO por lotes vs. Costo Promedio Ponderado (DCA)**
   - *FIFO:* Útil para contabilidad tributaria por lote específico, pero más complejo de explicar visualmente en un resumen rápido.
   - *Costo Promedio Ponderado (DCA):* Entrega de inmediato un **precio promedio de compra** y un **precio de equilibrio (*break-even*)** intuitivos para el inversionista que acumula compras escalonadas.
3. **Aritmética `f64` vs. `rust_decimal::Decimal`**
   - *`f64`:* Propenso a artefactos de representación binaria (`0.1 + 0.2 = 0.30000000000000004`) al sumar múltiples fracciones de tokens y montos en CLP.
   - *`rust_decimal::Decimal`:* Representación decimal fija de 96 bits exacta para cálculos financieros.

## Decisión

1. Utilizar **`rust_decimal::Decimal`** en todo el dominio financiero y cálculos de portafolio/simulador.
2. Guardar en cada transacción el **monto real pagado/recibido en CLP (`total_clp`)**, la **comisión (`fee_clp`)** y la referencia en USD (`unit_price_usd`, `usd_clp_rate`).
3. Calcular el portafolio con **Costo Promedio Ponderado (DCA)**:
   - **Compra:** suma `total_clp + fee_clp` al costo acumulado y `quantity` al saldo.
   - **Venta:** descuenta el costo proporcional (`costo_promedio × cantidad_vendida`), registra el **P&L Realizado** como `(total_clp - fee_clp) - costo_proporcional` y actualiza el saldo remanente.
   - **P&L No Realizado:** `valor_actual_clp - costo_remanente_clp` (en CLP y `%`).
   - **Break-Even:** `costo_remanente_clp / saldo_actual` (y su equivalente en USD según el tipo de cambio implícito actual).
4. Incluir un **Simulador de Venta** (`portfolio::simulate_sale`) que proyecta bruto, comisiones (`%` + fija en CLP), neto a recibir y ganancia/pérdida neta en CLP y `%` usando el costo promedio DCA vigente.

## Justificación

- Refleja exactamente cuánto dinero en **pesos chilenos** salió y volvería a entrar a la cuenta del usuario, incorporando el efecto real de comisiones y tipo de cambio.
- Maneja de forma segura casos borde como ventas totales (limpiando residuos menores a `1e-10`) o ventas que excedan el saldo registrado (activando una advertencia visual `oversold_warning` sin producir divisiones por cero ni costos negativos).

## Consecuencias

- Si en el futuro se requiere un reporte tributario específico por lotes (FIFO para SII), el libro completo de transacciones con fecha, montos y comisiones ya queda almacenado y exportable en CSV/JSON, por lo que podría agregarse como un calculador alternativo sin migrar datos.
