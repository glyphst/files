use std::io::Write;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Minimum time to keep `arboard::Clipboard` alive after the last write before dropping on app exit.
/// Exceeds `arboard`'s 100ms Linux X11 quick-drop warning threshold and lets clipboard managers sync.
const CLIPBOARD_DROP_GRACE: Duration = Duration::from_millis(150);

/// Encode bytes into standard RFC 4648 base64 (pure Rust, zero extra crate deps).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Build a standard OSC 52 clipboard escape sequence (`ESC ] 52 ; c ; <base64> BEL`).
pub fn osc52_sequence(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", encode_base64(text.as_bytes()))
}

/// Write an OSC 52 clipboard sequence directly to the terminal stream.
pub fn write_osc52(text: &str, out: &mut impl Write) {
    let seq = osc52_sequence(text);
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Persistent, non-blocking OS clipboard handle for the TUI session.
///
/// On Linux (X11/Wayland), clipboard contents are served by the owning `arboard::Clipboard` instance;
/// dropping it immediately after `set_text()` both loses clipboard ownership and prints a raw warning
/// directly to `stderr` (`eprintln!`) that corrupts the Ratatui alternate screen.
///
/// Keeping ONE persistent `arboard::Clipboard` alive on a dedicated background thread fixes both:
/// - Copy calls never block the UI loop.
/// - Other X11/Wayland applications can paste reliably for the entire session.
/// - Dropping `SystemClipboard` AFTER `TuiTerminal` leaves the alternate screen cleanly (with a brief
///   grace delay only if a copy occurred right before quitting) guarantees zero stderr TUI corruption.
pub struct SystemClipboard {
    tx: Option<Sender<String>>,
    handle: Option<JoinHandle<()>>,
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClipboard {
    pub fn new() -> Self {
        Self::spawn(true)
    }

    /// Test-only constructor that runs the background channel lifecycle without touching the host OS clipboard.
    #[cfg(test)]
    pub(crate) fn new_noop_for_test() -> Self {
        Self::spawn(false)
    }

    fn spawn(enable_arboard: bool) -> Self {
        let (tx, rx) = mpsc::channel::<String>();
        let handle = thread::Builder::new()
            .name("glyphst-clipboard".into())
            .spawn(move || {
                let mut cb: Option<arboard::Clipboard> = None;
                let mut last_write: Option<Instant> = None;

                while let Ok(text) = rx.recv() {
                    if !enable_arboard {
                        last_write = Some(Instant::now());
                        continue;
                    }
                    if cb.is_none() {
                        cb = arboard::Clipboard::new().ok();
                    }
                    if let Some(ref mut clipboard) = cb
                        && clipboard.set_text(text).is_ok()
                    {
                        last_write = Some(Instant::now());
                    }
                }

                // If the user copied and immediately quit, wait out the brief grace window
                // before dropping `arboard::Clipboard` so clipboard managers receive the data
                // and `arboard` never emits its `< 100ms` quick-drop warning.
                if let Some(t) = last_write
                    && enable_arboard
                    && cb.is_some()
                {
                    let elapsed = t.elapsed();
                    if elapsed < CLIPBOARD_DROP_GRACE {
                        thread::sleep(CLIPBOARD_DROP_GRACE - elapsed);
                    }
                }
                drop(cb);
            })
            .ok();

        Self {
            tx: Some(tx),
            handle,
        }
    }

    /// Queue `text` to the persistent OS clipboard worker AND emit OSC 52 to `out`.
    pub fn copy(&self, text: &str, out: &mut impl Write) {
        write_osc52(text, out);
        if let Some(ref tx) = self.tx {
            let _ = tx.send(text.to_string());
        }
    }
}

impl Drop for SystemClipboard {
    fn drop(&mut self) {
        // Close channel first so the background thread exits its recv loop.
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_osc52_encoding() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"/tmp/test.rs"), "L3RtcC90ZXN0LnJz");
        assert_eq!(
            osc52_sequence("/tmp/test.rs"),
            "\x1b]52;c;L3RtcC90ZXN0LnJz\x07"
        );
    }

    #[test]
    fn persistent_system_clipboard_handles_rapid_copies_and_clean_drop() {
        let cb = SystemClipboard::new_noop_for_test();
        let mut out = Vec::new();
        cb.copy("/tmp/a.png", &mut out);
        cb.copy("/tmp/b.png", &mut out);
        let written = String::from_utf8(out).unwrap();
        assert!(written.contains(&osc52_sequence("/tmp/a.png")));
        assert!(written.contains(&osc52_sequence("/tmp/b.png")));
        drop(cb);
    }
}
