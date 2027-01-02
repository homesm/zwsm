//! Stopping, starting and restarting a network on HomeSM's request (`docs/homesm-module.md`,
//! "Stopping and starting a network"): `operation.start` with `network_stop`, `network_start` or
//! `network_restart` and the network's id in `options.network`.
//!
//! A stop takes the network out of those that start with zwsm (`enabled = false` in
//! `zwsm.toml`), stops its driver and waits until the controller's port is closed, so another
//! program may open it; it stays stopped when the module or the machine starts again. A start
//! or a restart puts it back and ends once the controller is ready, or with why it is not.

use std::sync::Arc;
use std::time::Duration;

use homesm_protocol::{OpState, Operation, OperationKind};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;
use zwsm_driver::ControllerState;

use crate::app::{App, Net};

/// How long a start waits for the controller to be ready. The network goes on trying after it.
const START_WAIT: Duration = Duration::from_secs(60);
/// How long a stop waits, beyond the network's own stop, for the controller's port to close.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// What HomeSM asked of a network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Stop,
    Start,
    Restart,
}

impl Ask {
    pub fn of(kind: &OperationKind) -> Option<Ask> {
        match kind {
            OperationKind::NetworkStop => Some(Ask::Stop),
            OperationKind::NetworkStart => Some(Ask::Start),
            OperationKind::NetworkRestart => Some(Ask::Restart),
            _ => None,
        }
    }

    /// The operation's text while it runs.
    pub fn working(self, title: &str) -> String {
        match self {
            Ask::Stop => format!("Stopping the Z-Wave network {title}."),
            Ask::Start => format!("Starting the Z-Wave network {title}."),
            Ask::Restart => format!("Restarting the Z-Wave network {title}."),
        }
    }
}

fn done(op: &str, text: String) -> Operation {
    Operation::new(op, OpState::Done).progress(100.0).evidence(text)
}

fn failed(op: &str, text: String) -> Operation {
    Operation::new(op, OpState::Failed).error(super::clip(text))
}

/// Does what was asked of the network `id` and returns the operation's end.
pub async fn run(app: Arc<App>, id: String, title: String, op: String, ask: Ask) -> Operation {
    let enabled = app.config().network(&id).map(|n| n.enabled);
    let running = app.net(&id);
    match ask {
        Ask::Stop => {
            if enabled == Some(false) && running.is_none() {
                return done(&op, format!("The Z-Wave network {title} was stopped already."));
            }
            if let Err(e) = app.set_enabled(&id, false).await {
                return failed(&op, format!("The Z-Wave network {title} did not stop: {e}"));
            }
            // The network's own stop waits a few seconds for the port; this one says whether it
            // closed at all.
            if let Some(net) = running
                && !net.driver.shutdown(CLOSE_WAIT).await
            {
                return failed(
                    &op,
                    format!(
                        "The Z-Wave network {title} is stopped, but its controller's port did not close."
                    ),
                );
            }
            done(
                &op,
                format!(
                    "The Z-Wave network {title} is stopped and stays stopped until it is started; its controller is free."
                ),
            )
        }
        Ask::Start | Ask::Restart => {
            let state = running
                .as_ref()
                .map(|n| (n.fault().is_some(), n.driver.controller_state()));
            let result = match (ask, enabled, state) {
                (Ask::Start, Some(true), Some((false, ControllerState::Ready))) => {
                    return done(&op, format!("The Z-Wave network {title} runs already."));
                }
                // Starting already: it is waited for.
                (
                    Ask::Start,
                    Some(true),
                    Some((false, ControllerState::Connecting | ControllerState::Initializing)),
                ) => Ok(()),
                // Running but failed, or restarted: stopped and started again.
                (_, Some(true), Some(_)) => app.restart_network(&id).await,
                _ => app.set_enabled(&id, true).await,
            };
            if let Err(e) = result {
                return failed(&op, format!("The Z-Wave network {title} did not start: {e}"));
            }
            let Some(net) = app.net(&id) else {
                return failed(&op, format!("The Z-Wave network {title} did not start."));
            };
            match started(&net).await {
                Ok(()) => done(
                    &op,
                    format!(
                        "The Z-Wave network {title} runs; home ID 0x{:08x}.",
                        net.home_id()
                    ),
                ),
                Err(why) => failed(&op, why.text(&title)),
            }
        }
    }
}

/// Why a started network does not run.
enum NotStarted {
    /// The controller cannot be reached or did not answer, with the driver's words.
    NoAnswer(String),
    /// zwsm stopped it, with why (another network has its controller).
    Fault(String),
    /// Stopped meanwhile (another stop, the module's end).
    Stopped,
    /// Still trying when the wait ended.
    Slow,
}

impl NotStarted {
    fn text(&self, title: &str) -> String {
        match self {
            NotStarted::NoAnswer(said) => format!(
                "The controller did not answer, so the Z-Wave network {title} did not start: check that it is plugged in or switched on and can be reached. zwsm: {said}"
            ),
            NotStarted::Fault(why) => format!("The Z-Wave network {title} did not start: {why}."),
            NotStarted::Stopped => format!("The Z-Wave network {title} was stopped before it ran."),
            NotStarted::Slow => format!(
                "The controller of the Z-Wave network {title} was not ready within {} s; the network goes on trying.",
                START_WAIT.as_secs()
            ),
        }
    }
}

/// Waits until the network's controller is ready, at most `START_WAIT`.
async fn started(net: &Net) -> Result<(), NotStarted> {
    // Subscribed before the state is read, so that no change is missed.
    let mut events = net.driver.subscribe();
    let deadline = Instant::now() + START_WAIT;
    loop {
        if let Some(f) = net.fault() {
            return Err(NotStarted::Fault(f));
        }
        match net.driver.controller_state() {
            ControllerState::Ready => return Ok(()),
            ControllerState::Failed => {
                let said = net
                    .driver
                    .controller_detail()
                    .unwrap_or_else(|| "no reason was given".into());
                return Err(NotStarted::NoAnswer(said));
            }
            ControllerState::Stopped => return Err(NotStarted::Stopped),
            ControllerState::Connecting | ControllerState::Initializing => {}
        }
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Err(_) => return Err(NotStarted::Slow),
            Ok(Err(RecvError::Closed)) => return Err(NotStarted::Stopped),
            // Any event, or events missed: the state is read again.
            Ok(Ok(_) | Err(RecvError::Lagged(_))) => {}
        }
    }
}
