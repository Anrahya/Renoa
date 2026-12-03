use std::{env, ffi::OsString, path::PathBuf, process::ExitCode};

use renoa_cli_node::{CliNode, NodeError, config::NodeConfig, enroll};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "usage:
  renoa-cli-node serve <config-file> <device-credentials-file> <state-directory>
  renoa-cli-node enroll <coordinator-endpoint> <enrollment-file> <device-credentials-output>";

enum Operation {
    Serve {
        config: PathBuf,
        credentials: PathBuf,
        state_directory: PathBuf,
    },
    Enroll {
        endpoint: String,
        enrollment: PathBuf,
        output: PathBuf,
    },
}

impl Operation {
    fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, NodeError> {
        let _program = args.next();
        let op = args
            .next()
            .and_then(|v| v.into_string().ok())
            .ok_or_else(usage)?;
        let parsed = match op.as_str() {
            "serve" => Self::Serve {
                config: next_path(&mut args)?,
                credentials: next_path(&mut args)?,
                state_directory: next_path(&mut args)?,
            },
            "enroll" => Self::Enroll {
                endpoint: next_string(&mut args)?,
                enrollment: next_path(&mut args)?,
                output: next_path(&mut args)?,
            },
            _ => return Err(usage()),
        };
        if args.next().is_some() {
            return Err(usage());
        }
        Ok(parsed)
    }
}

fn next_path(args: &mut impl Iterator<Item = OsString>) -> Result<PathBuf, NodeError> {
    args.next().map(PathBuf::from).ok_or_else(usage)
}

fn next_string(args: &mut impl Iterator<Item = OsString>) -> Result<String, NodeError> {
    args.next()
        .and_then(|v| v.into_string().ok())
        .filter(|v| !v.is_empty())
        .ok_or_else(usage)
}

fn usage() -> NodeError {
    NodeError::Configuration(USAGE.to_owned())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("renoa-cli-node error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), NodeError> {
    match Operation::parse(env::args_os())? {
        Operation::Serve {
            config,
            credentials,
            state_directory,
        } => {
            let config = NodeConfig::load(&config)?;
            let credentials = enroll::load_credentials(&credentials)?;
            let node = CliNode::open(config, credentials, &state_directory)?;
            let mut signals = ShutdownSignals::install()?;
            let shutdown = CancellationToken::new();
            let stop = shutdown.clone();
            let signal_task = tokio::spawn(async move {
                signals.wait().await;
                stop.cancel();
            });
            let result = node.run(shutdown).await;
            signal_task.abort();
            result
        }
        Operation::Enroll {
            endpoint,
            enrollment,
            output,
        } => {
            let mut signals = ShutdownSignals::install()?;
            let result = tokio::select! {
                biased;
                () = signals.wait() => {
                    Err(NodeError::Transport("enrollment interrupted".to_owned()))
                }
                res = enroll::enroll(&endpoint, &enrollment, &output) => res,
            };
            result?;
            println!("{{\"status\":\"enrolled\"}}");
            Ok(())
        }
    }
}

struct ShutdownSignals {
    sigint: Signal,
    sigterm: Option<Signal>,
}

impl ShutdownSignals {
    fn install() -> Result<Self, NodeError> {
        let sigint = signal(SignalKind::interrupt()).map_err(|error| {
            NodeError::Configuration(format!("cannot install SIGINT handler: {error}"))
        })?;
        let sigterm = signal(SignalKind::terminate()).ok();
        Ok(Self { sigint, sigterm })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = self.sigint.recv() => {}
            () = async {
                if let Some(ref mut stream) = self.sigterm {
                    stream.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
}
