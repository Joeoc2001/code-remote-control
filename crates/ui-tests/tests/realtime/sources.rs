use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use bytes::Bytes;
use crc_protocol::TerminalSize;
use crc_server::agents::{LogLines, TerminalAttachment, TerminalControl};
use crc_ui_tests::stub::Streams;
use futures_util::{StreamExt, stream};
use parking_lot::Mutex;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub type Chunks<Chunk> = UnboundedSender<anyhow::Result<Chunk>>;

pub fn channel<Chunk: Send + 'static>() -> (Chunks<Chunk>, stream::BoxStream<'static, anyhow::Result<Chunk>>) {
    let (sender, receiver) = unbounded_channel();
    let chunks = stream::unfold(receiver, |mut receiver| async move { Some((receiver.recv().await?, receiver)) });
    (sender, chunks.boxed())
}

pub struct FakeTerminal {
    output: Mutex<Option<Chunks<Bytes>>>,
    input: Mutex<Vec<String>>,
    sizes: Mutex<Vec<TerminalSize>>,
    disposed: AtomicBool,
}

impl FakeTerminal {
    pub fn attach(size: TerminalSize) -> (Arc<Self>, TerminalAttachment) {
        let (sender, output) = channel();
        let terminal = Arc::new(FakeTerminal {
            output: Mutex::new(Some(sender)),
            input: Mutex::default(),
            sizes: Mutex::new(vec![size]),
            disposed: AtomicBool::new(false),
        });
        (terminal.clone(), TerminalAttachment { output, control: terminal })
    }

    pub fn print(&self, output: impl Into<Bytes>) {
        self.output.lock().as_ref().expect("the terminal is open").send(Ok(output.into())).ok();
    }

    pub fn end(&self) {
        self.output.lock().take();
    }

    pub fn input(&self) -> Vec<String> {
        self.input.lock().clone()
    }

    pub fn sizes(&self) -> Vec<TerminalSize> {
        self.sizes.lock().clone()
    }

    pub fn is_disposed(&self) -> bool {
        self.disposed.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl TerminalControl for FakeTerminal {
    async fn write(&self, data: Bytes) -> anyhow::Result<()> {
        self.input.lock().push(String::from_utf8(data.to_vec())?);
        Ok(())
    }

    async fn resize(&self, size: TerminalSize) -> anyhow::Result<()> {
        self.sizes.lock().push(size);
        Ok(())
    }

    async fn exit_reason(&self) -> anyhow::Result<String> {
        Ok("tmux exited".to_string())
    }

    async fn dispose(&self) -> anyhow::Result<()> {
        self.disposed.store(true, Ordering::SeqCst);
        self.end();
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeStreams {
    terminals: Mutex<Vec<Arc<FakeTerminal>>>,
    logs: Mutex<Vec<Chunks<Vec<String>>>>,
}

impl FakeStreams {
    pub fn terminals(&self) -> Vec<Arc<FakeTerminal>> {
        self.terminals.lock().clone()
    }

    pub fn terminal(&self, index: usize) -> Arc<FakeTerminal> {
        self.terminals.lock()[index].clone()
    }

    pub fn opened_logs(&self) -> usize {
        self.logs.lock().len()
    }

    pub fn log_is_released(&self) -> bool {
        self.logs.lock()[0].is_closed()
    }

    pub fn log(&self, lines: &[&str]) {
        self.logs.lock()[0].send(Ok(lines.iter().map(|line| line.to_string()).collect())).unwrap();
    }

    pub fn end_log(&self) {
        self.logs.lock().remove(0);
    }
}

#[async_trait]
impl Streams for FakeStreams {
    async fn attach_terminal(&self, _container_id: &str, size: TerminalSize) -> anyhow::Result<TerminalAttachment> {
        let (terminal, attachment) = FakeTerminal::attach(size);
        self.terminals.lock().push(terminal);
        Ok(attachment)
    }

    async fn open_log_lines(&self, _container_id: &str) -> anyhow::Result<LogLines> {
        let (sender, lines) = channel();
        self.logs.lock().push(sender);
        Ok(lines)
    }
}
