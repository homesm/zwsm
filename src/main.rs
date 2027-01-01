//! zwsm: Z-Wave system manager.
//!
//! ```text
//! zwsm [serve] [--config FILE] [--data DIR]
//! zwsm import-keys SETTINGS.json [--network ID] [--config FILE] [--data DIR]
//! zwsm module --endpoint SOCKET --data DIR [--memory-mib N]       (feature homesm-module)
//! zwsm --version
//! ```

mod api;
mod app;
mod config;
#[cfg(feature = "homesm-module")]
mod module;
#[cfg(feature = "mqtt")]
mod mqtt;
mod search;
mod store;
#[cfg(feature = "ui")]
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use tracing::{error, info};

struct Args {
    role: String,
    config: Option<PathBuf>,
    data: PathBuf,
    network: Option<String>,
    rest: Vec<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut role = String::from("serve");
    let mut config = None;
    let mut data = std::env::var_os("ZWSM_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("zwsm-data"));
    let mut rest = Vec::new();
    let mut network = None;
    let mut it = std::env::args().skip(1);
    let mut first = true;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config = Some(PathBuf::from(it.next().ok_or("--config needs a file")?)),
            "--data" => data = PathBuf::from(it.next().ok_or("--data needs a folder")?),
            "--network" => network = Some(it.next().ok_or("--network needs a network id")?),
            "--version" | "-V" => role = "version".into(),
            "--help" | "-h" => role = "help".into(),
            r if first && !r.starts_with('-') => role = r.to_string(),
            other => rest.push(other.to_string()),
        }
        first = false;
    }
    Ok(Args {
        role,
        config,
        data,
        network,
        rest,
    })
}

const HELP: &str = "zwsm — Z-Wave system manager

usage:
  zwsm [serve] [--config FILE] [--data DIR]
      runs the networks: the HTTP API and web UI, and MQTT when enabled
  zwsm import-keys SETTINGS.json [--network ID] [--config FILE] [--data DIR]
      takes a zwave-js-ui settings.json over into a network of zwsm.toml: its keys, its
      controller's port and its MQTT prefix (as the network's base topic); without --network,
      the only network, or a new network `zwave`
  zwsm search [ADDRESS] [--config FILE] [--data DIR]
      looks for Z-Wave controllers: USB ports (asked who they are), SLZB and SMHUB devices on
      the network (as they report their radios), or only ADDRESS (host:port, a serial port, or
      a device's address), which is asked
  zwsm module --endpoint SOCKET --data DIR [--memory-mib N]
      runs as HomeSM's Z-Wave module (HomeSM starts it; builds with the homesm-module feature)
  zwsm --version

The data folder (default ./zwsm-data, or ZWSM_DATA) holds zwsm.toml and zwsm.sqlite.";

fn main() -> ExitCode {
    // The HomeSM module role reads HomeSM's module arguments, not zwsm's.
    let argv: Vec<String> = std::env::args().collect();
    if argv.get(1).map(String::as_str) == Some("module") {
        #[cfg(feature = "homesm-module")]
        return module::run(&argv[2..]);
        #[cfg(not(feature = "homesm-module"))]
        {
            eprintln!("this zwsm was built without the homesm-module feature");
            return ExitCode::from(2);
        }
    }
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let config_path = args.config.clone().unwrap_or_else(|| args.data.join("zwsm.toml"));
    match args.role.as_str() {
        "version" => {
            println!("zwsm {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "help" => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        "import-keys" => import_keys(&args, &config_path),
        "search" => search_command(&args, &config_path),
        "serve" => serve(args, config_path),
        other => {
            eprintln!("unknown command {other}\n\n{HELP}");
            ExitCode::from(2)
        }
    }
}

/// `zwsm search`: what a search finds, one controller a line.
fn search_command(args: &Args, config_path: &std::path::Path) -> ExitCode {
    let configured: Vec<search::Configured> = config::Config::load(config_path)
        .map(|c| {
            c.networks
                .iter()
                .map(|n| search::Configured {
                    id: n.id.clone(),
                    port: n.port.clone(),
                    home_id: None,
                })
                .collect()
        })
        .unwrap_or_default();
    let address = args.rest.first().cloned();
    let filter = std::env::var("ZWSM_LOG").unwrap_or_else(|_| "warn".into());
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_new(&filter)
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_target(false)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let report = rt.block_on(search::search(search::Options { address }, &configured));
    if report.controllers.is_empty() {
        println!("No Z-Wave controller found.");
    }
    for f in report.controllers.iter().chain(&report.others) {
        let mut line = format!(
            "{:<44} {:<11} {}",
            f.port,
            format!("{:?}", f.status).to_lowercase(),
            f.name
        );
        if let Some(i) = &f.identity {
            line.push_str(&format!(
                " · home ID 0x{:08x}, {} device{}, {} {}",
                i.home_id,
                i.nodes,
                if i.nodes == 1 { "" } else { "s" },
                i.library_type,
                i.library_version
            ));
        }
        if let Some(n) = &f.network {
            line.push_str(&format!(
                " · network {n}{}",
                if f.moved { " (at another port)" } else { "" }
            ));
        }
        if let Some(d) = &f.detail {
            line.push_str(&format!(" · {d}"));
        }
        println!("{line}");
    }
    let scan = |s: search::Scan| format!("{s:?}").to_lowercase();
    println!("(USB: {}, network: {})", scan(report.usb), scan(report.network));
    ExitCode::SUCCESS
}

fn import_keys(args: &Args, config_path: &std::path::Path) -> ExitCode {
    let Some(file) = args.rest.first() else {
        eprintln!("import-keys needs zwave-js-ui's settings.json");
        return ExitCode::from(2);
    };
    let result = (|| -> Result<String, String> {
        let json = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        let found = app::from_zwave_js_ui(&json).map_err(|e| e.0)?;
        std::fs::create_dir_all(&args.data).map_err(|e| e.to_string())?;
        let mut cfg = config::Config::load(config_path).map_err(|e| e.0)?;
        let id = match (&args.network, cfg.networks.len()) {
            (Some(id), _) => id.clone(),
            (None, 1) => cfg.networks[0].id.clone(),
            (None, 0) => "zwave".to_string(),
            (None, _) => return Err("zwsm.toml has several networks: name one with --network".into()),
        };
        if cfg.network(&id).is_none() {
            cfg.networks.push(config::NetworkConfig::new(&id, "Z-Wave", ""));
        }
        let mqtt_prefix = found.mqtt_prefix.clone();
        if let Some(n) = cfg.networks.iter_mut().find(|n| n.id == id) {
            n.security = found.security;
            if n.port.trim().is_empty() {
                n.port = found.port;
            }
        }
        if !mqtt_prefix.is_empty() && !cfg.mqtt.base_topics.contains_key(&id) {
            cfg.mqtt.base_topics.insert(id.clone(), mqtt_prefix);
        }
        cfg.save(config_path).map_err(|e| e.0)?;
        Ok(id)
    })();
    match result {
        Ok(id) => {
            println!("network {id}: keys written to {}", config_path.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn serve(args: Args, config_path: PathBuf) -> ExitCode {
    let cfg = match config::Config::load(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let filter = std::env::var("ZWSM_LOG").unwrap_or_else(|_| cfg.log.level.clone());
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_new(&filter)
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        // Colours only on a terminal; a log file or a service log gets plain text.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    // One thread: the network's traffic is small; one thread uses the least memory.
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(run(cfg, config_path, args.data))
}

async fn run(cfg: config::Config, config_path: PathBuf, data: PathBuf) -> ExitCode {
    info!(version = env!("CARGO_PKG_VERSION"), config = %config_path.display(), "zwsm starting");
    let listen = cfg.api.listen;
    let app = match app::App::start(cfg, config_path, data).await {
        Ok(a) => a,
        Err(e) => {
            error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match tokio::net::TcpListener::bind(listen).await {
        Ok(l) => l,
        Err(e) => {
            error!("cannot listen on {listen}: {e}");
            return ExitCode::FAILURE;
        }
    };
    info!(%listen, "API and web UI");
    let router = api::router(app.clone());
    let server = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    );
    let server = tokio::spawn(async move {
        if let Err(e) = server.await {
            error!("the API server stopped: {e}");
        }
    });
    #[cfg(feature = "mqtt")]
    if app.mqtt.enabled {
        tokio::spawn(mqtt::run(app.clone()));
    }
    shutdown_signal().await;
    info!("stopping");
    server.abort();
    app.shutdown().await;
    ExitCode::SUCCESS
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
