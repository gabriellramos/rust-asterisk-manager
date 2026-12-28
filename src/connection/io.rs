use crate::manager::WeakManager;
use crate::LOG_TARGET;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

// `Sync`, as the futures and the streams of the crate have always been.
pub(crate) type Reader = Box<dyn AsyncRead + Send + Sync + Unpin>;
pub(crate) type Writer = Box<dyn AsyncWrite + Send + Sync + Unpin>;

/// A message on its way to the connection.
pub(crate) struct Outgoing {
    pub(crate) message: String,
    /// Set by whoever comes first: the writer, to send the message, or the
    /// sender, to give up on it.
    pub(crate) taken: Arc<AtomicBool>,
}

pub(crate) fn spawn_writer_task(
    writer: Writer,
    write_rx: mpsc::Receiver<Outgoing>,
    stop: CancellationToken,
) {
    tokio::spawn(async move {
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = write_messages(writer, write_rx) => {}
        }
    });
}

pub(crate) async fn write_messages(mut writer: Writer, mut write_rx: mpsc::Receiver<Outgoing>) {
    while let Some(outgoing) = write_rx.recv().await {
        if outgoing.taken.swap(true, Ordering::SeqCst) {
            continue;
        }
        // Without a flush, TLS may keep a part of the message.
        let message = outgoing.message.as_bytes();
        if writer.write_all(message).await.is_err() || writer.flush().await.is_err() {
            break;
        }
    }
    // Tells the server that the connection is over.
    let _ = writer.shutdown().await;
}

/// Reads until the connection is lost, and reports it after the dispatcher has
/// delivered every message, which is when `dispatched` is cancelled.
pub(crate) fn spawn_reader_task(
    reader: Reader,
    dispatch_tx: mpsc::Sender<String>,
    manager: WeakManager,
    connection_id: u64,
    dispatched: CancellationToken,
    stop: CancellationToken,
) {
    let read = async move {
        let reason = read_messages(reader, dispatch_tx).await;
        log::warn!(target: LOG_TARGET, "AMI connection lost: {reason}");
        dispatched.cancelled().await;
        manager.connection_lost(connection_id, reason).await;
        // Not when the heartbeat declares the loss: a slow server may still answer.
        let mut inner = manager.inner.lock().await;
        inner.fail_pending_responses(connection_id);
    };
    tokio::spawn(async move {
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = read => {}
        }
    });
}

/// Returns why it stopped.
async fn read_messages(reader: Reader, dispatch_tx: mpsc::Sender<String>) -> String {
    let mut buf_reader = BufReader::new(reader);
    loop {
        let mut message_block = String::new();
        loop {
            let mut line_bytes = Vec::new();
            match buf_reader.read_until(b'\n', &mut line_bytes).await {
                Ok(0) => return "Connection lost during read (EOF from server)".to_string(),
                Err(e) => return format!("Connection lost during read (I/O error: {e})"),
                Ok(_) => {
                    let line = String::from_utf8_lossy(&line_bytes);
                    let is_end = line.as_bytes() == b"\r\n";
                    message_block.push_str(&line);
                    if is_end {
                        break;
                    }
                }
            }
        }

        if !message_block.trim().is_empty() && dispatch_tx.send(message_block).await.is_err() {
            return "Dispatcher channel closed".to_string();
        }
    }
}
