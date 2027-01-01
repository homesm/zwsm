//! zwsm-emulator: a Z-Wave controller emulator for trying zwsm without a radio.
//!
//! ```text
//! zwsm-emulator [--port 4999] [--control 4998] [--home E5D245BF]
//! ```
//! zwsm connects to `tcp://127.0.0.1:4999`; text commands on the control port make the virtual
//! nodes report (`help` lists them). `--home` gives the emulated network another home ID, so that
//! several emulators stand for several buildings.

use std::process::ExitCode;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use zwsm_emulator::Emulator;

fn arg(name: &str, default: u16) -> u16 {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn home_arg() -> Option<u32> {
    let args: Vec<String> = std::env::args().collect();
    let v = args
        .iter()
        .position(|a| a == "--home")
        .and_then(|i| args.get(i + 1))?;
    u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        eprintln!("cannot start the runtime");
        return ExitCode::FAILURE;
    };
    rt.block_on(async {
        let port = arg("--port", 4999);
        let control = arg("--control", 4998);
        let emu = Emulator::demo();
        if let Some(home) = home_arg() {
            emu.lock().home_id = home;
        }
        let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await else {
            eprintln!("cannot listen on 127.0.0.1:{port}");
            return ExitCode::FAILURE;
        };
        let Ok(ctl) = tokio::net::TcpListener::bind(("127.0.0.1", control)).await else {
            eprintln!("cannot listen on 127.0.0.1:{control}");
            return ExitCode::FAILURE;
        };
        println!("Z-Wave controller emulator: tcp://127.0.0.1:{port}; control: 127.0.0.1:{control}");
        let e2 = emu.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = ctl.accept().await else {
                    continue;
                };
                let e3 = e2.clone();
                tokio::spawn(async move {
                    let (r, mut w) = sock.into_split();
                    let mut lines = BufReader::new(r).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let answer = e3.control(&line);
                        if w.write_all(format!("{answer}\n").as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        emu.serve(listener).await;
        ExitCode::SUCCESS
    })
}
