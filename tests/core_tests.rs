use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::str::FromStr;
use std::sync::Arc;
use std::thread;

use chrono::{Duration, Utc};
use rust_decimal::Decimal;

use crypto_seguimiento::alerts;
use crypto_seguimiento::domain::format::{format_clp, format_qty, format_usd, parse_decimal_input};
use crypto_seguimiento::domain::{
    AlertRule, Asset, AssetSearchResult, Currency, PriceQuote, PriceSnapshot, ReferenceMode,
    RuleType, SaleSimulationInput, Settings, Transaction, TransactionType,
};
use crypto_seguimiento::ioexport;
use crypto_seguimiento::platform::tooltip::{
    MAX_WINDOWS_TOOLTIP_UTF16, format_tray_tooltip, utf16_len,
};
use crypto_seguimiento::poller;
use crypto_seguimiento::portfolio;
use crypto_seguimiento::provider::coingecko::CoinGeckoProvider;
use crypto_seguimiento::provider::{PriceProvider, ProviderError, ProviderRegistry};
use crypto_seguimiento::storage::Store;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).expect("valid decimal literal")
}

#[test]
fn formatting_chilean_clp_usd_and_decimal_parsing() {
    assert_eq!(format_clp(dec("6450")), "$6.450 CLP");
    assert_eq!(format_clp(dec("-1250000")), "-$1.250.000 CLP");
    assert_eq!(format_clp(dec("45.5")), "$45,50 CLP");
    assert_eq!(format_usd(dec("6.82")), "$6.82 USD");
    assert_eq!(format_qty(dec("12.50000000")), "12.5");
    assert_eq!(format_qty(dec("0.00000")), "0");

    assert_eq!(
        parse_decimal_input("1.250.000,50").unwrap(),
        dec("1250000.50")
    );
    assert_eq!(parse_decimal_input("1,250.50").unwrap(), dec("1250.50"));
    assert_eq!(parse_decimal_input("6450,25").unwrap(), dec("6450.25"));
    assert!(parse_decimal_input("abc").is_err());
}

#[test]
fn tray_tooltip_shows_prices_and_respects_windows_127_utf16_limit() {
    let now = Utc::now();
    let uni = Asset {
        id: "uniswap".into(),
        symbol: "UNI".into(),
        name: "Uniswap".into(),
        enabled: true,
        created_at: now,
    };

    // Sin precios aún.
    let empty_tip = format_tray_tooltip(std::slice::from_ref(&uni), &HashMap::new(), None);
    assert!(empty_tip.contains("Esperando precios"));
    assert!(utf16_len(&empty_tip) <= MAX_WINDOWS_TOOLTIP_UTF16);

    // Una moneda con CLP + USD.
    let mut latest = HashMap::new();
    latest.insert(
        "uniswap".into(),
        PriceSnapshot {
            id: 1,
            asset_id: "uniswap".into(),
            price_clp: dec("6450"),
            price_usd: dec("6.82"),
            change_24h_pct: dec("3.5"),
            provider: "coingecko".into(),
            fetched_at: now,
        },
    );
    let single_tip = format_tray_tooltip(std::slice::from_ref(&uni), &latest, Some(now));
    assert!(single_tip.contains("UNI: $6.450 CLP ($6.82)"));
    assert!(single_tip.contains("Act:"));
    assert!(utf16_len(&single_tip) <= MAX_WINDOWS_TOOLTIP_UTF16);

    // Muchas monedas: debe truncar limpiamente con "(+N más)" sin pasar 127 UTF-16.
    let mut many_assets = Vec::new();
    let mut many_latest = HashMap::new();
    for i in 1..=12 {
        let id = format!("coin{i}");
        many_assets.push(Asset {
            id: id.clone(),
            symbol: format!("C{i:02}"),
            name: format!("Coin {i}"),
            enabled: true,
            created_at: now,
        });
        many_latest.insert(
            id.clone(),
            PriceSnapshot {
                id: i,
                asset_id: id,
                price_clp: dec("98765432"),
                price_usd: dec("105000.55"),
                change_24h_pct: dec("1.2"),
                provider: "coingecko".into(),
                fetched_at: now,
            },
        );
    }

    let crowded_tip = format_tray_tooltip(&many_assets, &many_latest, Some(now));
    assert!(
        utf16_len(&crowded_tip) <= MAX_WINDOWS_TOOLTIP_UTF16,
        "tooltip excedió 127 UTF-16: len={}, texto={crowded_tip}",
        utf16_len(&crowded_tip)
    );
    assert!(crowded_tip.contains("más)"));
}

#[test]
fn sqlite_store_seeds_uniswap_and_persists_full_lifecycle() {
    let store = Store::open_in_memory().expect("open memory sqlite");

    // Seed inicial de Uniswap y configuración por defecto (10 min).
    let assets = store.list_assets(true).unwrap();
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].id, "uniswap");
    assert_eq!(assets[0].symbol, "UNI");

    let cfg = store.get_settings().unwrap();
    assert_eq!(cfg.poll_interval_minutes, 10);
    assert!(cfg.minimize_to_tray);
    assert_eq!(cfg.ui_scale_pct, 100);

    // Guardar settings modificados (incluyendo tamaño de fuente).
    let updated_cfg = Settings {
        poll_interval_minutes: 15,
        minimize_to_tray: false,
        alerts_paused: true,
        ui_scale_pct: 135,
        ..cfg
    };
    store.save_settings(&updated_cfg).unwrap();
    let reloaded = store.get_settings().unwrap();
    assert_eq!(reloaded.poll_interval_minutes, 15);
    assert_eq!(reloaded.ui_scale_pct, 135);
    assert!((reloaded.ui_scale_factor() - 1.35).abs() < f32::EPSILON);

    // Snapshots y consulta de último precio.
    let t1 = Utc::now() - Duration::minutes(10);
    let t2 = Utc::now();
    store
        .save_price_snapshots(&[
            PriceQuote {
                asset_id: "uniswap".into(),
                price_clp: dec("6000"),
                price_usd: dec("6.30"),
                change_24h_pct: dec("-1.2"),
                provider: "coingecko".into(),
                fetched_at: t1,
            },
            PriceQuote {
                asset_id: "uniswap".into(),
                price_clp: dec("6500"),
                price_usd: dec("6.85"),
                change_24h_pct: dec("2.4"),
                provider: "coingecko".into(),
                fetched_at: t2,
            },
        ])
        .unwrap();

    let latest = store.get_latest_prices().unwrap();
    assert_eq!(latest["uniswap"].price_clp, dec("6500"));
    assert_eq!(
        store.list_price_history(Some("uniswap"), 10).unwrap().len(),
        2
    );

    // Transacciones.
    let tx_id = store
        .create_transaction(&Transaction {
            id: 0,
            asset_id: "uniswap".into(),
            symbol: "UNI".into(),
            tx_type: TransactionType::Buy,
            quantity: dec("10"),
            unit_price_clp: dec("6000"),
            unit_price_usd: dec("6.3"),
            total_clp: dec("60000"),
            fee_clp: dec("500"),
            usd_clp_rate: dec("950"),
            notes: "Compra inicial".into(),
            occurred_at: t1,
            created_at: t1,
        })
        .unwrap();
    assert!(tx_id > 0);
    assert_eq!(store.list_transactions(None, true).unwrap().len(), 1);
}

#[test]
fn portfolio_dca_pnl_break_even_and_sale_simulator() {
    let now = Utc::now();
    let uni = Asset {
        id: "uniswap".into(),
        symbol: "UNI".into(),
        name: "Uniswap".into(),
        enabled: true,
        created_at: now,
    };

    // Compra 1: 10 UNI a $60.000 CLP + $1.000 comisión -> costo $61.000
    // Compra 2: 10 UNI a $78.000 CLP + $1.000 comisión -> costo $79.000
    // Total: 20 UNI, costo $140.000 CLP -> promedio $7.000 CLP/UNI
    // Venta 1: 5 UNI a $45.000 CLP - $500 comisión -> neto $44.500; costo vendido = 5 * $7.000 = $35.000
    // Realizado = $44.500 - $35.000 = +$9.500 CLP
    // Remanente: 15 UNI con costo $105.000 CLP ($7.000/UNI)
    let txs = vec![
        Transaction {
            id: 1,
            asset_id: "uniswap".into(),
            symbol: "UNI".into(),
            tx_type: TransactionType::Buy,
            quantity: dec("10"),
            unit_price_clp: dec("6000"),
            unit_price_usd: dec("6"),
            total_clp: dec("60000"),
            fee_clp: dec("1000"),
            usd_clp_rate: dec("1000"),
            notes: String::new(),
            occurred_at: now - Duration::days(3),
            created_at: now,
        },
        Transaction {
            id: 2,
            asset_id: "uniswap".into(),
            symbol: "UNI".into(),
            tx_type: TransactionType::Buy,
            quantity: dec("10"),
            unit_price_clp: dec("7800"),
            unit_price_usd: dec("7.8"),
            total_clp: dec("78000"),
            fee_clp: dec("1000"),
            usd_clp_rate: dec("1000"),
            notes: String::new(),
            occurred_at: now - Duration::days(2),
            created_at: now,
        },
        Transaction {
            id: 3,
            asset_id: "uniswap".into(),
            symbol: "UNI".into(),
            tx_type: TransactionType::Sell,
            quantity: dec("5"),
            unit_price_clp: dec("9000"),
            unit_price_usd: dec("9"),
            total_clp: dec("45000"),
            fee_clp: dec("500"),
            usd_clp_rate: dec("1000"),
            notes: String::new(),
            occurred_at: now - Duration::days(1),
            created_at: now,
        },
    ];

    // Precio actual: $8.000 CLP ($8 USD)
    // Valor actual: 15 * $8.000 = $120.000 CLP
    // No realizado: $120.000 - $105.000 = +$15.000 CLP
    let mut latest = HashMap::new();
    latest.insert(
        "uniswap".into(),
        PriceSnapshot {
            id: 1,
            asset_id: "uniswap".into(),
            price_clp: dec("8000"),
            price_usd: dec("8"),
            change_24h_pct: dec("4.0"),
            provider: "coingecko".into(),
            fetched_at: now,
        },
    );

    let summary = portfolio::calculate(&[uni], &txs, &latest);
    let pos = &summary.positions[0];

    assert_eq!(pos.holdings, dec("15"));
    assert_eq!(pos.avg_cost_clp, dec("7000"));
    assert_eq!(pos.break_even_clp, dec("7000"));
    assert_eq!(pos.break_even_usd, dec("7"));
    assert_eq!(pos.realized_pnl_clp, dec("9500"));
    assert_eq!(pos.current_value_clp, dec("120000"));
    assert_eq!(pos.unrealized_pnl_clp, dec("15000"));
    assert_eq!(summary.total_net_pnl_clp, dec("24500"));
    assert!(!pos.oversold_warning);

    // Simulador: vender 10 UNI a $10 USD (con tasa inferida 1000 CLP/USD -> $10.000 CLP/UNI)
    // Bruto = $100.000; comisión 1% = $1.000 + fija $500 = $1.500 -> Neto = $98.500
    // Costo proporcional = 10 * $7.000 = $70.000 -> Ganancia neta = $28.500 CLP
    let sim = portfolio::simulate_sale(
        pos,
        &SaleSimulationInput {
            asset_id: "uniswap".into(),
            quantity_to_sell: dec("10"),
            target_price: dec("10"),
            price_currency: Currency::Usd,
            usd_clp_rate: Decimal::ZERO, // inferida desde latest
            fee_percent: dec("1"),
            fee_fixed_clp: dec("500"),
        },
    )
    .expect("valid simulation");

    assert_eq!(sim.gross_proceeds_clp, dec("100000"));
    assert_eq!(sim.estimated_fee_clp, dec("1500"));
    assert_eq!(sim.net_proceeds_clp, dec("98500"));
    assert_eq!(sim.net_profit_clp, dec("28500"));
    assert_eq!(sim.remaining_holdings, dec("5"));
    assert!(!sim.exceeds_holdings);
}

#[test]
fn alerts_evaluate_thresholds_reference_modes_cooldown_and_oneshot() {
    let now = Utc::now();
    let uni = Asset {
        id: "uniswap".into(),
        symbol: "UNI".into(),
        name: "Uniswap".into(),
        enabled: true,
        created_at: now,
    };
    let mut assets = HashMap::new();
    assets.insert("uniswap".into(), uni.clone());

    let mut quotes = HashMap::new();
    quotes.insert(
        "uniswap".into(),
        PriceQuote {
            asset_id: "uniswap".into(),
            price_clp: dec("7700"), // +10% sobre $7.000
            price_usd: dec("8.00"),
            change_24h_pct: dec("5"),
            provider: "coingecko".into(),
            fetched_at: now,
        },
    );

    let mut positions = HashMap::new();
    positions.insert(
        "uniswap".into(),
        portfolio::calculate(
            std::slice::from_ref(&uni),
            &[Transaction {
                id: 1,
                asset_id: "uniswap".into(),
                symbol: "UNI".into(),
                tx_type: TransactionType::Buy,
                quantity: dec("10"),
                unit_price_clp: dec("7000"),
                unit_price_usd: dec("7"),
                total_clp: dec("70000"),
                fee_clp: Decimal::ZERO,
                usd_clp_rate: dec("1000"),
                notes: String::new(),
                occurred_at: now - Duration::days(1),
                created_at: now,
            }],
            &HashMap::new(),
        )
        .positions[0]
            .clone(),
    );

    let rules = vec![
        // Dispara: +10% >= +8% sobre costo promedio DCA ($7.000).
        AlertRule {
            id: 1,
            asset_id: "uniswap".into(),
            name: "Ganancia +8%".into(),
            rule_type: RuleType::PctChangeUp,
            currency: Currency::Clp,
            reference_mode: ReferenceMode::AvgBuyPrice,
            reference_price: Decimal::ZERO,
            threshold_value: dec("8"),
            cooldown_minutes: 60,
            one_shot: true,
            enabled: true,
            last_triggered_at: None,
            created_at: now,
        },
        // En cooldown (disparó hace 15 min, cooldown 60 min) -> NO debe disparar.
        AlertRule {
            id: 2,
            asset_id: "uniswap".into(),
            name: "En cooldown".into(),
            rule_type: RuleType::PriceAbove,
            currency: Currency::Clp,
            reference_mode: ReferenceMode::Manual,
            reference_price: Decimal::ZERO,
            threshold_value: dec("7000"),
            cooldown_minutes: 60,
            one_shot: false,
            enabled: true,
            last_triggered_at: Some(now - Duration::minutes(15)),
            created_at: now,
        },
        // Deshabilitada -> NO debe disparar.
        AlertRule {
            id: 3,
            asset_id: "uniswap".into(),
            name: "Inactiva".into(),
            rule_type: RuleType::PriceAbove,
            currency: Currency::Usd,
            reference_mode: ReferenceMode::Manual,
            reference_price: Decimal::ZERO,
            threshold_value: dec("5"),
            cooldown_minutes: 0,
            one_shot: false,
            enabled: false,
            last_triggered_at: None,
            created_at: now,
        },
    ];

    let triggered = alerts::evaluate(&rules, &quotes, &positions, &assets, now);
    assert_eq!(triggered.len(), 1);
    assert_eq!(triggered[0].rule.id, 1);
    assert!(triggered[0].should_disable);
    assert!(triggered[0].message.contains("+10.00%"));
}

#[test]
fn csv_and_json_export_import_roundtrip() {
    let now = Utc::now();
    let original = vec![
        Transaction {
            id: 1,
            asset_id: "uniswap".into(),
            symbol: "UNI".into(),
            tx_type: TransactionType::Buy,
            quantity: dec("12.3456"),
            unit_price_clp: dec("6500"),
            unit_price_usd: dec("6.85"),
            total_clp: dec("80246.4"),
            fee_clp: dec("450"),
            usd_clp_rate: dec("948.9"),
            notes: "Compra mensual".into(),
            occurred_at: now,
            created_at: now,
        },
        Transaction {
            id: 2,
            asset_id: "uniswap".into(),
            symbol: "UNI".into(),
            tx_type: TransactionType::Sell,
            quantity: dec("2.3456"),
            unit_price_clp: dec("7500"),
            unit_price_usd: dec("7.9"),
            total_clp: dec("17592"),
            fee_clp: dec("150"),
            usd_clp_rate: dec("949.3"),
            notes: "Toma parcial".into(),
            occurred_at: now,
            created_at: now,
        },
    ];

    // CSV roundtrip
    let mut csv_buf = Vec::new();
    ioexport::export_csv(&mut csv_buf, &original).unwrap();
    let csv_imported = ioexport::import_csv(Cursor::new(csv_buf)).unwrap();
    assert_eq!(csv_imported.len(), 2);
    assert_eq!(csv_imported[0].quantity, dec("12.3456"));
    assert_eq!(csv_imported[0].total_clp, dec("80246.4"));
    assert_eq!(csv_imported[1].tx_type, TransactionType::Sell);

    // JSON roundtrip
    let mut json_buf = Vec::new();
    ioexport::export_json(&mut json_buf, &original).unwrap();
    let json_imported = ioexport::import_json(Cursor::new(json_buf)).unwrap();
    assert_eq!(json_imported.len(), 2);
    assert_eq!(json_imported[0].notes, "Compra mensual");
    assert_eq!(json_imported[1].fee_clp, dec("150"));
}

#[test]
fn coingecko_provider_fetches_prices_searches_and_handles_rate_limit() {
    // Servidor HTTP local efímero para probar CoinGeckoProvider sin depender de Internet.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let server_handle = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 2048];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&req_buf[..n]);

            let response = if req.contains("GET /simple/price") && req.contains("ids=uniswap") {
                let body = r#"{"uniswap":{"clp":6750.5,"usd":7.12,"clp_24h_change":4.25}}"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else if req.contains("GET /search") {
                let body = r#"{"coins":[{"id":"uniswap","name":"Uniswap","symbol":"UNI","market_cap_rank":25}]}"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else {
                let body = r#"{"status":{"error_code":429}}"#;
                format!(
                    "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            };

            let _ = stream.write_all(response.as_bytes());
        }
    });

    let provider = CoinGeckoProvider::new_for_local_test(
        format!("http://{addr}"),
        Some(secrecy::SecretString::from("demo-key".to_string())),
    )
    .expect("loopback local test provider");

    let uni = Asset {
        id: "uniswap".into(),
        symbol: "UNI".into(),
        name: "Uniswap".into(),
        enabled: true,
        created_at: Utc::now(),
    };

    // 1. Cotización exitosa
    let quotes = provider.fetch_prices(&[uni]).unwrap();
    assert_eq!(quotes["uniswap"].price_clp, dec("6750.5"));
    assert_eq!(quotes["uniswap"].price_usd, dec("7.12"));

    // 2. Búsqueda de activos
    let results = provider.search_assets("uni").unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].symbol, "UNI");

    // 3. Manejo de HTTP 429
    let err = provider
        .fetch_prices(&[Asset {
            id: "rate-limited".into(),
            symbol: "RL".into(),
            name: "RL".into(),
            enabled: true,
            created_at: Utc::now(),
        }])
        .unwrap_err();
    assert!(matches!(err, ProviderError::RateLimited { .. }));

    server_handle.join().unwrap();
}

struct MockProvider {
    price_clp: Decimal,
    price_usd: Decimal,
}

impl PriceProvider for MockProvider {
    fn name(&self) -> &str {
        "coingecko"
    }

    fn fetch_prices(&self, assets: &[Asset]) -> Result<HashMap<String, PriceQuote>, ProviderError> {
        let now = Utc::now();
        let mut out = HashMap::new();
        for a in assets {
            out.insert(
                a.id.clone(),
                PriceQuote {
                    asset_id: a.id.clone(),
                    price_clp: self.price_clp,
                    price_usd: self.price_usd,
                    change_24h_pct: dec("3.2"),
                    provider: self.name().into(),
                    fetched_at: now,
                },
            );
        }
        Ok(out)
    }

    fn search_assets(&self, _query: &str) -> Result<Vec<AssetSearchResult>, ProviderError> {
        Ok(Vec::new())
    }
}

#[test]
fn poller_run_once_persists_snapshot_and_triggers_oneshot_alert() {
    let store = Store::open_in_memory().unwrap();
    let registry = ProviderRegistry::new();
    registry.register(Arc::new(MockProvider {
        price_clp: dec("8200"),
        price_usd: dec("8.60"),
    }));

    // Crear regla one-shot: avisar si UNI sube sobre $8.000 CLP.
    let rule_id = store
        .create_alert_rule(&AlertRule {
            id: 0,
            asset_id: "uniswap".into(),
            name: "UNI > 8000".into(),
            rule_type: RuleType::PriceAbove,
            currency: Currency::Clp,
            reference_mode: ReferenceMode::Manual,
            reference_price: Decimal::ZERO,
            threshold_value: dec("8000"),
            cooldown_minutes: 60,
            one_shot: true,
            enabled: true,
            last_triggered_at: None,
            created_at: Utc::now(),
        })
        .unwrap();

    let update = poller::run_once(&store, &registry, 10);
    assert!(update.error.is_none());
    assert_eq!(update.triggered_alerts.len(), 1);
    assert_eq!(update.triggered_alerts[0].rule.id, rule_id);

    // El snapshot quedó guardado en SQLite.
    let latest = store.get_latest_prices().unwrap();
    assert_eq!(latest["uniswap"].price_clp, dec("8200"));

    // La regla one-shot quedó deshabilitada y se registró el AlertEvent.
    let rules = store.list_alert_rules(false).unwrap();
    assert!(!rules[0].enabled);
    assert!(rules[0].last_triggered_at.is_some());
    assert_eq!(store.list_alert_events(10).unwrap().len(), 1);
}

#[test]
fn single_instance_guard_prevents_multiple_instances_and_releases_on_drop() {
    use crypto_seguimiento::platform::SingleInstanceGuard;

    let key = "CryptoSeguimiento_TestUniqueInstance";
    let first = SingleInstanceGuard::acquire_named(key)
        .expect("acquire first")
        .expect("first instance must succeed");

    // Una segunda adquisición con la misma clave debe ser rechazada.
    let second = SingleInstanceGuard::acquire_named(key).expect("acquire second");
    assert!(
        second.is_none(),
        "no debe permitirse una segunda instancia activa simultánea"
    );

    // Al liberar la primera instancia, una nueva ejecución vuelve a permitirse.
    drop(first);
    let third = SingleInstanceGuard::acquire_named(key).expect("acquire third");
    assert!(
        third.is_some(),
        "tras cerrar la instancia previa debe poder iniciarse nuevamente"
    );
}

#[test]
fn resolve_transaction_amounts_computes_quantity_from_clp_total_and_unit_price() {
    // Caso principal: $100.000 CLP comprados a $6.500 CLP/UNI -> 15.38461538 UNI
    let (qty, unit, total) =
        portfolio::resolve_transaction_amounts(None, Some(dec("6500")), Some(dec("100000")))
            .expect("debe calcular cantidad desde CLP y precio unitario");
    assert_eq!(qty, dec("15.38461538"));
    assert_eq!(unit, dec("6500"));
    assert_eq!(total, dec("100000"));

    // Cantidad + precio unitario -> Total CLP
    let (qty2, unit2, total2) =
        portfolio::resolve_transaction_amounts(Some(dec("10")), Some(dec("6450")), None)
            .expect("debe calcular total CLP");
    assert_eq!(qty2, dec("10"));
    assert_eq!(unit2, dec("6450"));
    assert_eq!(total2, dec("64500"));

    // Cantidad + Total CLP -> Precio unitario CLP
    let (qty3, unit3, total3) =
        portfolio::resolve_transaction_amounts(Some(dec("20")), None, Some(dec("130000")))
            .expect("debe calcular precio unitario");
    assert_eq!(qty3, dec("20"));
    assert_eq!(unit3, dec("6500"));
    assert_eq!(total3, dec("130000"));

    // Menos de 2 campos -> error descriptivo
    assert!(portfolio::resolve_transaction_amounts(None, Some(dec("6500")), None).is_err());
    assert!(
        portfolio::resolve_transaction_amounts(None, Some(dec("0")), Some(dec("100000"))).is_err()
    );
}

#[test]
fn window_close_decision_respects_background_setting_force_close_and_tray_presence() {
    use crypto_seguimiento::ui::lifecycle::{CloseDecision, resolve_close_decision};

    // Sin solicitud de cierre -> None.
    assert_eq!(
        resolve_close_decision(false, false, false, true, true),
        CloseDecision::None
    );

    // Con "seguir ejecutando al cerrar" activo y tray disponible -> ocultar en bandeja.
    assert_eq!(
        resolve_close_decision(true, false, false, true, true),
        CloseDecision::HideToTray
    );

    // Con "seguir ejecutando al cerrar" desactivado -> terminar proceso al cerrar (X).
    assert_eq!(
        resolve_close_decision(true, false, false, false, true),
        CloseDecision::ExitProcess
    );

    // Al pulsar "Salir" desde el tray (force_close = true), debe salir aunque minimize_to_tray sea true.
    assert_eq!(
        resolve_close_decision(true, false, true, true, true),
        CloseDecision::ExitProcess
    );

    // Si no hay System Tray disponible, nunca debe ocultarse sin salida posible.
    assert_eq!(
        resolve_close_decision(true, false, false, true, false),
        CloseDecision::ExitProcess
    );
}

#[test]
fn hidden_tray_actions_restore_window_toggle_alerts_refresh_and_quit_cleanly() {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use crypto_seguimiento::platform::TrayAction;
    use crypto_seguimiento::poller::PollerCommand;
    use crypto_seguimiento::ui::lifecycle::{
        CloseDecision, WindowWakeOps, handle_tray_callback, resolve_close_decision,
    };

    struct MockWindowOps {
        shown: AtomicUsize,
        close_requested: AtomicUsize,
        repaints: AtomicUsize,
    }

    impl WindowWakeOps for MockWindowOps {
        fn show_and_focus(&self) {
            self.shown.fetch_add(1, Ordering::SeqCst);
        }
        fn request_close(&self) {
            self.close_requested.fetch_add(1, Ordering::SeqCst);
        }
        fn request_repaint(&self) {
            self.repaints.fetch_add(1, Ordering::SeqCst);
        }
    }

    let store = Store::open_in_memory().unwrap();
    let force_close = AtomicBool::new(false);
    let win = MockWindowOps {
        shown: AtomicUsize::new(0),
        close_requested: AtomicUsize::new(0),
        repaints: AtomicUsize::new(0),
    };
    let sent_cmds: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let send_poller = |cmd: PollerCommand| {
        let tag = match cmd {
            PollerCommand::RefreshNow => "refresh",
            PollerCommand::SetInterval(_) => "interval",
            PollerCommand::Stop => "stop",
        };
        sent_cmds.lock().unwrap().push(tag);
    };

    // 1. Abrir ventana desde bandeja estando oculta -> llama show_and_focus + repaint.
    handle_tray_callback(
        TrayAction::OpenWindow,
        &win,
        &force_close,
        &store,
        &send_poller,
    );
    assert_eq!(win.shown.load(Ordering::SeqCst), 1);
    assert!(!force_close.load(Ordering::SeqCst));

    // 2. Actualizar precios desde bandeja estando oculta -> envía RefreshNow al poller.
    handle_tray_callback(
        TrayAction::RefreshNow,
        &win,
        &force_close,
        &store,
        &send_poller,
    );
    assert_eq!(*sent_cmds.lock().unwrap(), vec!["refresh"]);

    // 3. Pausar alertas desde bandeja estando oculta -> persiste inmediatamente en SQLite.
    assert!(!store.get_settings().unwrap().alerts_paused);
    handle_tray_callback(
        TrayAction::ToggleAlerts,
        &win,
        &force_close,
        &store,
        &send_poller,
    );
    assert!(store.get_settings().unwrap().alerts_paused);

    // 4. Salir desde bandeja estando oculta -> marca force_close, detiene poller, pide cierre
    //    y la decisión de cierre resultante es ExitProcess (no HideToTray).
    handle_tray_callback(TrayAction::Quit, &win, &force_close, &store, &send_poller);
    assert!(force_close.load(Ordering::SeqCst));
    assert_eq!(win.close_requested.load(Ordering::SeqCst), 1);
    assert_eq!(*sent_cmds.lock().unwrap(), vec!["refresh", "stop"]);
    assert_eq!(
        resolve_close_decision(true, false, force_close.load(Ordering::SeqCst), true, true),
        CloseDecision::ExitProcess
    );
    assert_eq!(win.repaints.load(Ordering::SeqCst), 4);
}

#[test]
fn embedded_app_icon_is_optimized_and_decodes_cleanly_at_all_target_sizes() {
    use crypto_seguimiento::platform::{
        APP_ICON_PNG, load_app_icon_rgba, load_app_icon_rgba_resized,
    };

    // build.rs genera un PNG compacto de 256x256 a partir de assets/icon.ico.
    assert!(!APP_ICON_PNG.is_empty());
    assert!(
        APP_ICON_PNG.len() < 512 * 1024,
        "el ícono runtime embebido debería pesar < 512 KB, pesa {} bytes",
        APP_ICON_PNG.len()
    );

    let (orig_rgba, w, h) = load_app_icon_rgba().expect("decodificar ícono runtime");
    assert_eq!((w, h), (256, 256));
    assert_eq!(orig_rgba.len(), (256 * 256 * 4) as usize);

    // Tamaño para bandeja del sistema y cabecera UI (64x64).
    let (tray_rgba, tw, th) = load_app_icon_rgba_resized(64).expect("redimensionar a 64x64");
    assert_eq!((tw, th), (64, 64));
    assert_eq!(tray_rgba.len(), (64 * 64 * 4) as usize);
}

#[test]
fn ui_scale_settings_clamp_out_of_bounds_values() {
    use crypto_seguimiento::domain::{MAX_UI_SCALE_PCT, MIN_UI_SCALE_PCT};

    let store = Store::open_in_memory().unwrap();

    // Valor demasiado bajo -> acotado a MIN_UI_SCALE_PCT (80%).
    let low = Settings {
        ui_scale_pct: 20,
        ..Settings::default()
    };
    store.save_settings(&low).unwrap();
    let loaded_low = store.get_settings().unwrap();
    assert_eq!(loaded_low.ui_scale_pct, MIN_UI_SCALE_PCT);
    assert!((loaded_low.ui_scale_factor() - 0.80).abs() < f32::EPSILON);

    // Valor demasiado alto -> acotado a MAX_UI_SCALE_PCT (200%).
    let high = Settings {
        ui_scale_pct: 999,
        ..Settings::default()
    };
    store.save_settings(&high).unwrap();
    let loaded_high = store.get_settings().unwrap();
    assert_eq!(loaded_high.ui_scale_pct, MAX_UI_SCALE_PCT);
    assert!((loaded_high.ui_scale_factor() - 2.00).abs() < f32::EPSILON);
}

#[cfg(not(target_os = "windows"))]
#[test]
fn poller_background_loop_updates_tray_tooltip_without_ui_frames() {
    use std::sync::mpsc;
    use std::time::Duration as StdDuration;

    use crypto_seguimiento::platform::TrayTooltipHandle;
    use crypto_seguimiento::poller::PollerHandle;

    let store = Store::open_in_memory().unwrap();
    let registry = ProviderRegistry::new();
    registry.register(Arc::new(MockProvider {
        price_clp: dec("7350"),
        price_usd: dec("7.75"),
    }));

    let tooltip_handle = TrayTooltipHandle::default();
    let (tx, rx) = mpsc::channel();
    let mut handle = PollerHandle::start(
        store,
        registry,
        10,
        tx,
        Some(tooltip_handle.clone()),
        Arc::new(|| {}),
    );

    // Esperar el primer ciclo automático del hilo en segundo plano.
    let update = rx
        .recv_timeout(StdDuration::from_secs(5))
        .expect("el poller debe completar el ciclo inicial");
    assert!(update.error.is_none());

    let tip = tooltip_handle.last_tooltip();
    assert!(
        tip.contains("UNI: $7.350 CLP ($7.75)"),
        "el tooltip del tray debe actualizarse en segundo plano sin UI; recibido: {tip}"
    );
    handle.stop();
}

#[test]
fn font_scale_slider_only_commits_after_release_not_while_dragging() {
    use crypto_seguimiento::ui::lifecycle::should_commit_scale_slider;

    // Mientras se arrastra: NO aplicar zoom (solo actualiza el % en pantalla).
    assert!(!should_commit_scale_slider(
        true, false, false, false, 145, 100
    ));
    assert!(!should_commit_scale_slider(
        true, true, false, false, 145, 100
    ));

    // Al soltar el deslizador con un valor nuevo: SÍ aplicar zoom.
    assert!(should_commit_scale_slider(
        false, true, false, false, 145, 100
    ));

    // Al soltar en el mismo valor ya aplicado: no reaplicar innecesariamente.
    assert!(!should_commit_scale_slider(
        false, true, false, false, 100, 100
    ));

    // Al confirmar escribiendo el número en el slider (lost_focus): SÍ aplicar.
    assert!(should_commit_scale_slider(
        false, false, true, false, 125, 100
    ));

    // Al hacer clic directo sobre un punto de la barra: SÍ aplicar.
    assert!(should_commit_scale_slider(
        false, false, false, true, 130, 100
    ));
}

#[test]
fn app_version_matches_expected_release() {
    assert_eq!(crypto_seguimiento::APP_VERSION, "0.3.0");
    assert_eq!(crypto_seguimiento::APP_VERSION, env!("CARGO_PKG_VERSION"));
    assert_eq!(
        crypto_seguimiento::app_window_title(),
        "Crypto Seguimiento v0.3.0 — Precios y Portafolio CLP"
    );
    assert_eq!(
        crypto_seguimiento::APP_REPOSITORY_URL,
        "https://github.com/gNOR-mu/Crypto-seguimiento"
    );
}

#[cfg(unix)]
#[test]
fn unix_platform_helpers_generate_valid_autostart_and_notification_payloads() {
    use std::path::Path;

    use crypto_seguimiento::platform::{self, unix};

    assert!(platform::autostart_supported());
    assert!(!platform::dpapi_supported());

    let desktop = unix::format_linux_desktop_entry(Path::new("/usr/local/bin/crypto-seguimiento"));
    assert!(desktop.contains("[Desktop Entry]"));
    assert!(desktop.contains("Exec=\"/usr/local/bin/crypto-seguimiento\""));
    assert!(desktop.contains("X-GNOME-Autostart-enabled=true"));

    let plist = unix::format_macos_launch_agent_plist(Path::new(
        "/Applications/Crypto Seguimiento.app/Contents/MacOS/crypto-seguimiento",
    ));
    assert!(plist.contains("<string>cl.cryptoseguimiento.app</string>"));
    assert!(plist.contains("Crypto Seguimiento.app"));
    assert!(plist.contains("<key>RunAtLoad</key>"));

    let escaped = unix::escape_applescript_string("Alerta \"UNI\"\n+5%\\ok");
    assert_eq!(escaped, "Alerta \\\"UNI\\\" +5%\\\\ok");

    let buf = [0x42u8; 32];
    let locked = platform::lock_memory(buf.as_ptr(), buf.len());
    if locked {
        platform::unlock_memory(buf.as_ptr(), buf.len());
    }
}

#[test]
fn tray_tooltip_shows_unrealized_pnl_only_when_holding_asset() {
    use crypto_seguimiento::platform::tooltip::format_tray_tooltip_with_positions;

    let now = Utc::now();
    let uni = Asset {
        id: "uniswap".into(),
        symbol: "UNI".into(),
        name: "Uniswap".into(),
        enabled: true,
        created_at: now,
    };
    let btc = Asset {
        id: "bitcoin".into(),
        symbol: "BTC".into(),
        name: "Bitcoin".into(),
        enabled: true,
        created_at: now,
    };

    let mut latest = HashMap::new();
    latest.insert(
        "uniswap".into(),
        PriceSnapshot {
            id: 1,
            asset_id: "uniswap".into(),
            price_clp: dec("7000"),
            price_usd: dec("7.50"),
            change_24h_pct: dec("4.0"),
            provider: "coingecko".into(),
            fetched_at: now,
        },
    );
    latest.insert(
        "bitcoin".into(),
        PriceSnapshot {
            id: 2,
            asset_id: "bitcoin".into(),
            price_clp: dec("90000000"),
            price_usd: dec("95000"),
            change_24h_pct: dec("1.0"),
            provider: "coingecko".into(),
            fetched_at: now,
        },
    );

    let txs = vec![Transaction {
        id: 1,
        asset_id: "uniswap".into(),
        symbol: "UNI".into(),
        tx_type: TransactionType::Buy,
        quantity: dec("10"),
        unit_price_clp: dec("6000"),
        unit_price_usd: dec("6.30"),
        total_clp: dec("60000"),
        fee_clp: Decimal::ZERO,
        usd_clp_rate: dec("950"),
        notes: String::new(),
        occurred_at: now,
        created_at: now,
    }];

    let assets = vec![uni.clone(), btc.clone()];
    let summary = portfolio::calculate(&assets, &txs, &latest);

    let tip = format_tray_tooltip_with_positions(&assets, &latest, &summary.positions, Some(now));
    assert!(
        utf16_len(&tip) <= MAX_WINDOWS_TOOLTIP_UTF16,
        "tooltip excedió 127 UTF-16: len={}, texto={tip}",
        utf16_len(&tip)
    );
    assert!(
        tip.contains("🟢 G/P +$10.000 (+16.67%)"),
        "debe mostrar G/P positiva con indicador verde para UNI; recibido: {tip}"
    );
    let btc_line = tip
        .lines()
        .find(|line| line.starts_with("BTC:"))
        .expect("debe incluir línea de BTC");
    assert!(
        !btc_line.contains("G/P"),
        "no debe mostrar G/P si no tiene holdings de BTC; recibido: {btc_line}"
    );

    // Pérdida no realizada debe mostrar indicador rojo.
    latest.get_mut("uniswap").unwrap().price_clp = dec("5000");
    let loss_summary = portfolio::calculate(&assets, &txs, &latest);
    let loss_tip =
        format_tray_tooltip_with_positions(&assets, &latest, &loss_summary.positions, Some(now));
    assert!(utf16_len(&loss_tip) <= MAX_WINDOWS_TOOLTIP_UTF16);
    assert!(
        loss_tip.contains("🔴 G/P -$10.000 (-16.67%)"),
        "debe mostrar G/P negativa con indicador rojo para UNI; recibido: {loss_tip}"
    );
}

#[test]
fn alert_notification_includes_unrealized_pnl_only_when_holding_asset() {
    let now = Utc::now();
    let uni = Asset {
        id: "uniswap".into(),
        symbol: "UNI".into(),
        name: "Uniswap".into(),
        enabled: true,
        created_at: now,
    };
    let btc = Asset {
        id: "bitcoin".into(),
        symbol: "BTC".into(),
        name: "Bitcoin".into(),
        enabled: true,
        created_at: now,
    };
    let mut assets = HashMap::new();
    assets.insert(uni.id.clone(), uni.clone());
    assets.insert(btc.id.clone(), btc.clone());

    let mut quotes = HashMap::new();
    quotes.insert(
        "uniswap".into(),
        PriceQuote {
            asset_id: "uniswap".into(),
            price_clp: dec("5500"),
            price_usd: dec("5.80"),
            change_24h_pct: dec("-5.0"),
            provider: "mock".into(),
            fetched_at: now,
        },
    );
    quotes.insert(
        "bitcoin".into(),
        PriceQuote {
            asset_id: "bitcoin".into(),
            price_clp: dec("90000000"),
            price_usd: dec("95000"),
            change_24h_pct: dec("1.0"),
            provider: "mock".into(),
            fetched_at: now,
        },
    );

    let mut latest = HashMap::new();
    latest.insert(
        "uniswap".into(),
        PriceSnapshot {
            id: 1,
            asset_id: "uniswap".into(),
            price_clp: dec("5500"),
            price_usd: dec("5.80"),
            change_24h_pct: dec("-5.0"),
            provider: "mock".into(),
            fetched_at: now,
        },
    );
    let txs = vec![Transaction {
        id: 1,
        asset_id: "uniswap".into(),
        symbol: "UNI".into(),
        tx_type: TransactionType::Buy,
        quantity: dec("10"),
        unit_price_clp: dec("6000"),
        unit_price_usd: dec("6.30"),
        total_clp: dec("60000"),
        fee_clp: Decimal::ZERO,
        usd_clp_rate: dec("950"),
        notes: String::new(),
        occurred_at: now,
        created_at: now,
    }];
    let summary = portfolio::calculate(&[uni, btc], &txs, &latest);
    let pos_map: HashMap<String, _> = summary
        .positions
        .into_iter()
        .map(|p| (p.asset.id.clone(), p))
        .collect();

    let rules = vec![
        AlertRule {
            id: 1,
            asset_id: "uniswap".into(),
            name: "UNI baja".into(),
            rule_type: RuleType::PriceBelow,
            currency: Currency::Clp,
            reference_mode: ReferenceMode::Manual,
            reference_price: Decimal::ZERO,
            threshold_value: dec("5600"),
            cooldown_minutes: 0,
            one_shot: false,
            enabled: true,
            last_triggered_at: None,
            created_at: now,
        },
        AlertRule {
            id: 2,
            asset_id: "bitcoin".into(),
            name: "BTC sube".into(),
            rule_type: RuleType::PriceAbove,
            currency: Currency::Clp,
            reference_mode: ReferenceMode::Manual,
            reference_price: Decimal::ZERO,
            threshold_value: dec("85000000"),
            cooldown_minutes: 0,
            one_shot: false,
            enabled: true,
            last_triggered_at: None,
            created_at: now,
        },
    ];

    let triggered = alerts::evaluate(&rules, &quotes, &pos_map, &assets, now);
    assert_eq!(triggered.len(), 2);

    let uni_alert = triggered
        .iter()
        .find(|t| t.rule.asset_id == "uniswap")
        .unwrap();
    assert!(
        uni_alert
            .message
            .contains("G/P no realizada: -$5.000 CLP (-8.33%)"),
        "alerta de UNI debe incluir pérdida no realizada; recibido: {}",
        uni_alert.message
    );

    let btc_alert = triggered
        .iter()
        .find(|t| t.rule.asset_id == "bitcoin")
        .unwrap();
    assert!(
        !btc_alert.message.contains("G/P no realizada"),
        "alerta de BTC sin holdings no debe incluir G/P; recibido: {}",
        btc_alert.message
    );
}

#[test]
fn saved_simulations_persist_filter_and_delete_by_asset() {
    use crypto_seguimiento::domain::SavedSimulation;

    let store = Store::open_in_memory().expect("open memory sqlite");
    let now = Utc::now();

    store
        .upsert_asset(&Asset {
            id: "bitcoin".into(),
            symbol: "BTC".into(),
            name: "Bitcoin".into(),
            enabled: true,
            created_at: now,
        })
        .unwrap();

    let make_sim = |asset_id: &str, symbol: &str, target: &str, profit: &str| SavedSimulation {
        id: 0,
        asset_id: asset_id.into(),
        symbol: symbol.into(),
        quantity_to_sell: dec("10"),
        target_price: dec(target),
        price_currency: Currency::Clp,
        effective_price_clp: dec(target),
        fee_percent: dec("1.5"),
        fee_fixed_clp: Decimal::ZERO,
        gross_proceeds_clp: dec("65000"),
        estimated_fee_clp: dec("975"),
        net_proceeds_clp: dec("64025"),
        proportional_cost_clp: dec("50000"),
        net_profit_clp: dec(profit),
        net_profit_pct: dec("28.05"),
        remaining_holdings: dec("5"),
        created_at: now,
    };

    let uni_1 = store
        .create_saved_simulation(&make_sim("uniswap", "UNI", "6500", "14025"))
        .unwrap();
    let uni_2 = store
        .create_saved_simulation(&make_sim("uniswap", "UNI", "7500", "24025"))
        .unwrap();
    let btc_1 = store
        .create_saved_simulation(&make_sim("bitcoin", "BTC", "90000000", "500000"))
        .unwrap();

    assert_eq!(store.list_saved_simulations(None, 50).unwrap().len(), 3);
    assert_eq!(
        store
            .list_saved_simulations(Some("uniswap"), 50)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        store
            .list_saved_simulations(Some("bitcoin"), 50)
            .unwrap()
            .len(),
        1
    );

    // Eliminar una simulación individual de UNI.
    store.delete_saved_simulation(uni_1).unwrap();
    let uni_remaining = store.list_saved_simulations(Some("uniswap"), 50).unwrap();
    assert_eq!(uni_remaining.len(), 1);
    assert_eq!(uni_remaining[0].id, uni_2);

    // Eliminar todo el historial de UNI no debe afectar las simulaciones de BTC.
    let deleted_uni = store.delete_saved_simulations_by_asset("uniswap").unwrap();
    assert_eq!(deleted_uni, 1);
    assert!(
        store
            .list_saved_simulations(Some("uniswap"), 50)
            .unwrap()
            .is_empty()
    );

    let btc_remaining = store.list_saved_simulations(Some("bitcoin"), 50).unwrap();
    assert_eq!(btc_remaining.len(), 1);
    assert_eq!(btc_remaining[0].id, btc_1);
}
