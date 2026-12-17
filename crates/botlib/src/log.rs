//! Bot library log file port of `code/botlib/l_log.c`.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// Log file state mirroring botlib's global `logfile_t`.
#[derive(Debug, Default)]
pub struct LogFile {
    filename: String,
    file: Option<File>,
    num_writes: u32,
}

impl LogFile {
    /// Create a closed log file.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Open `filename` under `directory` for binary/truncate writing.
    ///
    /// Mirrors the checks in `Log_Open`: returns `Ok(false)` when disabled,
    /// empty filename, or already open; otherwise truncates/creates the file
    /// and returns `Ok(true)`.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error if creating or truncating the file
    /// fails.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C LibVarValue(\"log\", \"0\") on/off switch"
    )]
    pub fn open(
        &mut self,
        directory: Option<&Path>,
        filename: &str,
        enabled: bool,
    ) -> io::Result<bool> {
        if !enabled || filename.is_empty() || self.file.is_some() {
            return Ok(false);
        }
        let path = match directory {
            Some(dir) => dir.join(filename),
            None => Path::new(filename).to_path_buf(),
        };
        self.file = Some(
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(path)?,
        );
        self.filename = filename.to_string();
        Ok(true)
    }

    /// Close the log file, mirroring `Log_Close`.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error if flushing before close fails.
    pub fn close(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
        }
        Ok(())
    }

    /// Close the log file if open, mirroring `Log_Shutdown`.
    pub fn shutdown(&mut self) {
        let _ = self.close();
    }

    /// Write plain text without timestamp, mirroring `Log_Write`.
    pub fn write(&mut self, text: &str) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.write_all(text.as_bytes());
            let _ = file.flush();
        }
    }

    /// Write timestamped text with the exact C format fields and `\r\n`.
    ///
    /// Preserves the C `Log_WriteTimeStamped` quirk where minutes and seconds
    /// are total minutes/seconds (not modulo 60/60).
    pub fn write_time_stamped(&mut self, time: f32, text: &str) {
        if let Some(file) = self.file.as_mut() {
            let hours = (time / 60.0 / 60.0).floor();
            let minutes = (time / 60.0).floor();
            let seconds = time.floor();
            let hundredths = (time * 100.0).floor() - time.floor() * 100.0;
            let line = format!(
                "{}   {:02.0}:{:02.0}:{:02.0}:{:02.0}   {}\r\n",
                self.num_writes, hours, minutes, seconds, hundredths, text
            );
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
            self.num_writes = self.num_writes.saturating_add(1);
        }
    }

    /// Flush buffered data, mirroring `Log_Flush`.
    pub fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }

    /// Whether a log file is currently open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.file.is_some()
    }

    /// Current log filename (empty before opening).
    #[must_use]
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// Number of timestamped lines written.
    #[must_use]
    pub fn num_writes(&self) -> u32 {
        self.num_writes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ioq3_botlib_log_{}_{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn disabled_or_empty_open_does_nothing() {
        let dir = temp_dir("disabled");
        let mut log = LogFile::new();
        assert!(!log.open(Some(&dir), "x.log", false).expect("open disabled"));
        assert!(!log.open(Some(&dir), "", true).expect("open empty"));
        assert!(!log.is_open());
        assert_eq!(log.filename(), "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_and_timestamps_log() {
        let dir = temp_dir("write");
        let mut log = LogFile::new();
        assert!(log.open(Some(&dir), "bot.log", true).expect("open log"));
        assert!(log.is_open());
        assert_eq!(log.filename(), "bot.log");
        log.write("plain");
        log.write_time_stamped(65.25, "tick");
        log.write_time_stamped(3661.5, "later");
        log.flush();
        assert_eq!(log.num_writes(), 2);
        let bytes = fs::read(dir.join("bot.log")).expect("read log");
        let text = String::from_utf8(bytes).expect("utf8");
        assert_eq!(
            text,
            "plain0   00:01:65:25   tick\r\n1   01:61:3661:50   later\r\n"
        );
        assert!(
            !log.open(Some(&dir), "other.log", true)
                .expect("already open")
        );
        log.close().expect("close");
        assert!(!log.is_open());
        assert!(log.open(Some(&dir), "second.log", true).expect("reopen"));
        assert_eq!(log.filename(), "second.log");
        log.shutdown();
        assert!(!log.is_open());
        let _ = fs::remove_dir_all(&dir);
    }
}
