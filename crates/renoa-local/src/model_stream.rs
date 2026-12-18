mod wire;

#[cfg(test)]
use std::time::Duration;
use std::{
    future::Future as _,
    num::NonZeroU32,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::{Stream, StreamExt as _, stream};
use renoa_agent::{ModelError, ModelEvent, ModelEventStream, ModelRequest, ModelResponse};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use self::wire::{MODEL_TOTAL_DEADLINE, ReadExit, StreamDeadlines, StreamReadState};
use crate::{
    model_bridge::{
        BridgeAction, ModelBridgeConfig, OUTPUT_LIMIT, drain, join_output, model_error,
        stop_bridge_child,
    },
    model_worker::{ModelWorker, StreamWorkerFrame, WorkerStream},
    process::child_pid_raw,
};

pub(crate) fn stream_model(
    config: ModelBridgeConfig,
    max_output_tokens: NonZeroU32,
    request: &ModelRequest,
    cancellation: CancellationToken,
) -> ModelEventStream<'static> {
    let input = match serde_json::to_vec(&request) {
        Ok(input) => input,
        Err(error) => {
            return stream::once(async move { Err(model_error("encode model request", error)) })
                .boxed();
        }
    };
    let (sender, receiver) = mpsc::channel(1);
    let stream_cancellation = cancellation.clone();
    let task = tokio::spawn({
        let errors = sender.clone();
        async move {
            if let Err(error) =
                run_stream(config, max_output_tokens, input, cancellation, sender).await
            {
                let _ = errors.send(Err(error)).await;
            }
        }
    });
    Box::pin(AdapterEventStream {
        receiver,
        cancellation: stream_cancellation,
        task: Some(task),
    })
}

struct AdapterEventStream {
    receiver: mpsc::Receiver<Result<ModelEvent, ModelError>>,
    cancellation: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Stream for AdapterEventStream {
    type Item = Result<ModelEvent, ModelError>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.receiver.poll_recv(context) {
            Poll::Ready(Some(event)) => Poll::Ready(Some(event)),
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => {
                let Some(task) = self.task.as_mut() else {
                    return Poll::Ready(None);
                };
                match Pin::new(task).poll(context) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(Ok(())) => {
                        self.task = None;
                        Poll::Ready(None)
                    }
                    Poll::Ready(Err(error)) => {
                        self.task = None;
                        Poll::Ready(Some(Err(ModelError::new(format!(
                            "model adapter stream task failed: {error}"
                        )))))
                    }
                }
            }
        }
    }
}

impl Drop for AdapterEventStream {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

async fn run_stream(
    config: ModelBridgeConfig,
    max_output_tokens: NonZeroU32,
    input: Vec<u8>,
    cancellation: CancellationToken,
    sender: mpsc::Sender<Result<ModelEvent, ModelError>>,
) -> Result<(), ModelError> {
    if let Some(worker) = config.worker() {
        return run_worker_stream(
            worker,
            &config,
            max_output_tokens,
            &input,
            &cancellation,
            &sender,
        )
        .await;
    }
    run_oneshot_stream(config, max_output_tokens, input, cancellation, sender).await
}

async fn run_worker_stream(
    worker: &ModelWorker,
    config: &ModelBridgeConfig,
    max_output_tokens: NonZeroU32,
    input: &[u8],
    cancellation: &CancellationToken,
    sender: &mpsc::Sender<Result<ModelEvent, ModelError>>,
) -> Result<(), ModelError> {
    let mut stream = worker
        .open_stream(config, max_output_tokens, input, cancellation)
        .await?;
    let total_deadline = tokio::time::Instant::now() + MODEL_TOTAL_DEADLINE;
    let read = read_records_from(
        RecordSource::<tokio::io::Empty>::Worker(&mut stream),
        cancellation,
        sender,
        StreamDeadlines::production(total_deadline),
    )
    .await;
    match read {
        Ok(ReadExit::Finished(terminal)) => {
            stream.finish();
            publish_terminal(sender, *terminal).await;
            Ok(())
        }
        Ok(ReadExit::Cancelled {
            may_have_dispatched,
        }) => {
            stream.cancel_and_wait().await;
            let error = ModelError::cancelled("model request was cancelled");
            Err(if may_have_dispatched {
                error.with_unknown_outcome()
            } else {
                error
            })
        }
        Ok(ReadExit::ReceiverClosed) => {
            stream.cancel_and_wait().await;
            Ok(())
        }
        Err(error) => {
            stream.cancel_and_wait().await;
            Err(error)
        }
    }
}

async fn run_oneshot_stream(
    config: ModelBridgeConfig,
    max_output_tokens: NonZeroU32,
    input: Vec<u8>,
    cancellation: CancellationToken,
    sender: mpsc::Sender<Result<ModelEvent, ModelError>>,
) -> Result<(), ModelError> {
    let mut child = config
        .command(BridgeAction::Stream, Some(max_output_tokens))
        .spawn()
        .map_err(|error| model_error("start model adapter", error))?;
    let pid = child_pid_raw(&child)
        .map_err(|error| ModelError::new(format!("model adapter ownership failed: {error}")))?;
    let (Some(mut stdin), Some(stdout), Some(stderr_pipe)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = stop_bridge_child(&mut child, pid).await;
        return Err(ModelError::new(
            "model adapter standard I/O pipes are unavailable",
        ));
    };
    let writer = tokio::spawn(async move { stdin.write_all(&input).await });
    let stderr = drain(stderr_pipe);
    let total_deadline = tokio::time::Instant::now() + MODEL_TOTAL_DEADLINE;
    let read = read_records(
        stdout,
        &cancellation,
        &sender,
        StreamDeadlines::production(total_deadline),
    )
    .await;
    let terminal = match read {
        Ok(ReadExit::Finished(terminal)) => terminal,
        Ok(ReadExit::Cancelled {
            may_have_dispatched,
        }) => {
            stop_bridge_child(&mut child, pid).await?;
            drain_after_stop(writer, stderr).await;
            let error = ModelError::cancelled("model request was cancelled");
            return Err(if may_have_dispatched {
                error.with_unknown_outcome()
            } else {
                error
            });
        }
        Ok(ReadExit::ReceiverClosed) => {
            stop_bridge_child(&mut child, pid).await?;
            drain_after_stop(writer, stderr).await;
            return Ok(());
        }
        Err(error) => {
            stop_bridge_child(&mut child, pid).await?;
            drain_after_stop(writer, stderr).await;
            return Err(error);
        }
    };
    // Publish completed and error records before touching the child. Cleanup
    // remains owned by this task, but cannot delay or replace the terminal
    // record already available to the consumer.
    publish_terminal(&sender, *terminal).await;
    drop(sender);
    let _ = stop_bridge_child(&mut child, pid).await;
    drain_after_stop(writer, stderr).await;
    Ok(())
}

async fn publish_terminal(
    sender: &mpsc::Sender<Result<ModelEvent, ModelError>>,
    terminal: Result<ModelResponse, ModelError>,
) {
    match terminal {
        Ok(response) => {
            let _ = sender.send(Ok(ModelEvent::Completed { response })).await;
        }
        Err(error) => {
            let _ = sender.send(Err(error)).await;
        }
    }
}

enum IncomingRecord {
    RawLine(Vec<u8>),
    ParsedValue {
        bytes: usize,
        value: serde_json::Value,
    },
}

enum RecordSource<'a, R> {
    OneShot(tokio::io::Lines<BufReader<tokio::io::Take<R>>>),
    Worker(&'a mut WorkerStream),
}

impl<R: tokio::io::AsyncRead + Unpin> RecordSource<'_, R> {
    async fn next_record(&mut self) -> Result<Option<IncomingRecord>, ModelError> {
        match self {
            Self::OneShot(lines) => lines
                .next_line()
                .await
                .map(|line| line.map(|text| IncomingRecord::RawLine(text.into_bytes())))
                .map_err(|error| model_error("read model adapter stream", error)),
            Self::Worker(stream) => match stream.next_frame().await {
                Some(Ok(StreamWorkerFrame::Record { bytes, value })) => {
                    Ok(Some(IncomingRecord::ParsedValue { bytes, value }))
                }
                Some(Ok(StreamWorkerFrame::End)) | None => Ok(None),
                Some(Err(error)) => Err(error),
            },
        }
    }
}

async fn read_records(
    stdout: impl tokio::io::AsyncRead + Unpin,
    cancellation: &CancellationToken,
    sender: &mpsc::Sender<Result<ModelEvent, ModelError>>,
    deadlines: StreamDeadlines,
) -> Result<ReadExit, ModelError> {
    let output_limit = u64::try_from(OUTPUT_LIMIT + 1).expect("16 MiB fits in u64");
    let lines = BufReader::new(stdout.take(output_limit)).lines();
    read_records_from(
        RecordSource::OneShot(lines),
        cancellation,
        sender,
        deadlines,
    )
    .await
}

async fn read_records_from<R: tokio::io::AsyncRead + Unpin>(
    mut source: RecordSource<'_, R>,
    cancellation: &CancellationToken,
    sender: &mpsc::Sender<Result<ModelEvent, ModelError>>,
    deadlines: StreamDeadlines,
) -> Result<ReadExit, ModelError> {
    let mut state = StreamReadState::new(deadlines);
    loop {
        let line = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                return Ok(if let Some(terminal) = state.terminal.take() {
                    ReadExit::Finished(terminal)
                } else {
                    ReadExit::Cancelled {
                        may_have_dispatched: state.may_have_dispatched(),
                    }
                });
            }
            () = sender.closed() => {
                return Ok(ReadExit::ReceiverClosed);
            }
            () = tokio::time::sleep_until(state.deadlines.total) => {
                return Err(ModelError::timeout(
                    "model invocation exceeded its 30-minute total deadline",
                ));
            }
            () = tokio::time::sleep_until(state.deadlines.first_output), if !state.first_output_seen => {
                return Err(ModelError::timeout(
                    "model produced no output within its 30-minute first-output deadline",
                ));
            }
            () = tokio::time::sleep_until(state.idle_deadline) => {
                return Err(ModelError::timeout(
                    "model stream was idle for 30 minutes",
                ));
            }
            line = source.next_record() => match line {
                Ok(line) => line,
                Err(error) => {
                    return Err(if state.may_have_dispatched() {
                        error.with_unknown_outcome()
                    } else {
                        error
                    });
                }
            },
        };
        let Some(record) = line else {
            break;
        };
        let event = match record {
            IncomingRecord::RawLine(bytes) => state.accept_line(&bytes)?,
            IncomingRecord::ParsedValue { bytes, value } => {
                state.accept_parsed_value(bytes, value)?
            }
        };
        if let Some(event) = event
            && let Some(exit) = forward_delta(sender, cancellation, event).await
        {
            return Ok(exit);
        }
        // A terminal completed/error record is authoritative. Do not keep
        // waiting for EOF — a hung adapter would otherwise sit until idle
        // timeout and replace the valid terminal with a timeout error.
        if state.terminal.is_some() {
            return state.finish();
        }
    }
    state.finish()
}

async fn forward_delta(
    sender: &mpsc::Sender<Result<ModelEvent, ModelError>>,
    cancellation: &CancellationToken,
    event: ModelEvent,
) -> Option<ReadExit> {
    tokio::select! {
        biased;
        () = cancellation.cancelled() => Some(ReadExit::Cancelled {
            may_have_dispatched: true,
        }),
        () = sender.closed() => Some(ReadExit::ReceiverClosed),
        result = sender.send(Ok(event)) => result.err().map(|_| ReadExit::ReceiverClosed),
    }
}

async fn drain_after_stop(
    writer: tokio::task::JoinHandle<std::io::Result<()>>,
    stderr: tokio::task::JoinHandle<std::io::Result<crate::model_bridge::CapturedOutput>>,
) {
    let _ = writer.await;
    let _ = join_output(stderr, "stderr").await;
}

#[cfg(test)]
#[path = "model_stream_tests.rs"]
mod tests;
