//! Shared test log capture helpers for top-level integration tests.

#![allow(dead_code)]

use std::io;
use std::sync::{Arc, Mutex, OnceLock};

use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
pub struct SharedBuf(pub Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    pub fn contents(&self) -> String {
        let bytes = self.0.lock().map(|g| g.clone()).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("poisoned"))?
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedBuf {
    type Writer = SharedBuf;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Installs the redacting subscriber process-wide once, at TRACE, so logs from Tokio worker
/// threads and from every test in the binary land in one buffer.
pub fn log_capture() -> &'static SharedBuf {
    static BUF: OnceLock<SharedBuf> = OnceLock::new();
    BUF.get_or_init(|| {
        let buf = SharedBuf::default();
        let subscriber =
            zplatform::logging::build_redacting_subscriber(buf.clone(), LevelFilter::TRACE);
        assert!(
            tracing::subscriber::set_global_default(subscriber).is_ok(),
            "one global subscriber"
        );
        buf
    })
}
