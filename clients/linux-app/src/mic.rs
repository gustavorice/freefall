//! The microphone while the talk keys are held: the desktop's own recorder
//! (`parecord`, `pw-record` or `arecord`) writes 24 kHz mono PCM16 to a
//! pipe, read on a thread. No audio library is linked: the recorder that
//! the sound server ships talks to it.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_app_core::voice::{self, MicError};

/// The recorders tried, best first, each with the arguments for raw 24 kHz
/// mono little-endian PCM16 on stdout.
pub const RECORDERS: &[(&str, &[&str])] = &[
    // PulseAudio, and PipeWire through pipewire-pulse.
    (
        "parecord",
        &[
            "--raw",
            "--format=s16le",
            "--rate=24000",
            "--channels=1",
            "--latency-msec=20",
        ],
    ),
    // PipeWire's own (a WAV header comes first on some versions: skipped).
    (
        "pw-record",
        &["--rate", "24000", "--channels", "1", "--format", "s16", "-"],
    ),
    // ALSA, also routed to PipeWire or PulseAudio by their ALSA plugins.
    (
        "arecord",
        &["-q", "-t", "raw", "-f", "S16_LE", "-r", "24000", "-c", "1"],
    ),
];

/// The bytes before the samples: none for raw PCM, the whole header when
/// the recorder wrote a WAV file. None while more bytes are needed.
pub fn header_len(start: &[u8]) -> Option<usize> {
    if start.len() < 4 {
        return None;
    }
    if &start[..4] != b"RIFF" {
        return Some(0);
    }
    // RIFF, size, WAVE, then chunks: id (4), size (4, little endian), data.
    let mut at = 12;
    loop {
        if start.len() < at + 8 {
            return None;
        }
        let id = &start[at..at + 4];
        let size = u32::from_le_bytes([start[at + 4], start[at + 5], start[at + 6], start[at + 7]]) as usize;
        if id == b"data" {
            return Some(at + 8);
        }
        at += 8 + size + (size & 1);
        if at > 1 << 16 {
            return Some(start.len()); // not a header we know: drop what came
        }
    }
}

/// Raw little-endian bytes to samples; an odd byte waits for its pair.
pub fn samples(bytes: &[u8]) -> (Vec<i16>, usize) {
    let whole = bytes.len() & !1;
    let s = bytes[..whole]
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    (s, whole)
}

struct Shared {
    pcm: Mutex<Vec<i16>>,
    /// f64 bits: the last block's level and the loudest so far.
    level: AtomicU64,
    peak: AtomicU64,
    ended: AtomicBool,
}

pub struct Recorder {
    child: Child,
    shared: Arc<Shared>,
    reader: Option<JoinHandle<()>>,
    started: Instant,
}

impl Recorder {
    /// Start the first recorder this computer has.
    pub fn start() -> Result<Recorder, MicError> {
        let mut last: Option<MicError> = None;
        for (program, args) in RECORDERS {
            match Recorder::start_with(program, args) {
                Ok(r) => return Ok(r),
                // A recorder that is there but failed says more than one
                // that is not installed.
                Err(MicError::Missing) if last.is_some() => {}
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or(MicError::Missing))
    }

    /// Start `program`: Missing when it is not installed, Other when it
    /// stops at once (no device, no permission), with its words.
    pub fn start_with(program: &str, args: &[&str]) -> Result<Recorder, MicError> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => MicError::Missing,
                _ => MicError::Other(format!("{program}: {e}")),
            })?;
        let mut out = child.stdout.take().ok_or(MicError::Missing)?;
        let shared = Arc::new(Shared {
            pcm: Mutex::new(Vec::new()),
            level: AtomicU64::new(0f64.to_bits()),
            peak: AtomicU64::new(0f64.to_bits()),
            ended: AtomicBool::new(false),
        });
        let s = shared.clone();
        let reader = std::thread::Builder::new()
            .name("freefall-mic".into())
            .spawn(move || {
                let mut head: Vec<u8> = Vec::new();
                let mut skip: Option<usize> = None;
                let mut carry: Vec<u8> = Vec::new();
                let mut buf = [0u8; 4096];
                let block = (voice::RATE / 50) as usize; // 20 ms
                let mut pending: Vec<i16> = Vec::new();
                loop {
                    let n = match out.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut bytes: Vec<u8> = if skip.is_none() {
                        head.extend_from_slice(&buf[..n]);
                        match header_len(&head) {
                            None => continue,
                            Some(len) => {
                                skip = Some(len);
                                head.split_off(len.min(head.len()))
                            }
                        }
                    } else {
                        buf[..n].to_vec()
                    };
                    if !carry.is_empty() {
                        carry.append(&mut bytes);
                        bytes = std::mem::take(&mut carry);
                    }
                    let (got, used) = samples(&bytes);
                    carry = bytes[used..].to_vec();
                    pending.extend_from_slice(&got);
                    while pending.len() >= block {
                        let rest = pending.split_off(block);
                        let level = voice::level(&pending);
                        s.level.store(level.to_bits(), Ordering::Relaxed);
                        if level > f64::from_bits(s.peak.load(Ordering::Relaxed)) {
                            s.peak.store(level.to_bits(), Ordering::Relaxed);
                        }
                        if let Ok(mut pcm) = s.pcm.lock() {
                            pcm.extend_from_slice(&pending);
                        }
                        pending = rest;
                    }
                }
                if let Ok(mut pcm) = s.pcm.lock() {
                    pcm.extend_from_slice(&pending);
                }
                s.ended.store(true, Ordering::SeqCst);
            })
            .map_err(|e| MicError::Other(e.to_string()))?;
        let mut r = Recorder {
            child,
            shared,
            reader: Some(reader),
            started: Instant::now(),
        };
        // A recorder with no device or no permission stops at once.
        std::thread::sleep(Duration::from_millis(60));
        if let Ok(Some(status)) = r.child.try_wait()
            && !status.success()
        {
            let mut err = String::new();
            if let Some(mut e) = r.child.stderr.take() {
                let _ = e.read_to_string(&mut err);
            }
            let why = err
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .unwrap_or("")
                .to_string();
            r.finish_now();
            let lower = why.to_lowercase();
            return Err(if lower.contains("busy") {
                MicError::Busy
            } else if lower.contains("no such") || lower.contains("not found") || lower.contains("no device") {
                MicError::Missing
            } else {
                MicError::Other(format!(
                    "{program}: {}",
                    if why.is_empty() { status.to_string() } else { why }
                ))
            });
        }
        Ok(r)
    }

    /// The level of the last 20 ms, 0 to 1.
    pub fn level(&self) -> f64 {
        f64::from_bits(self.shared.level.load(Ordering::Relaxed))
    }

    /// Recorded as long as the brain takes, or the recorder stopped.
    pub fn full(&self) -> bool {
        self.started.elapsed().as_secs_f64() >= voice::MAX_SECONDS || self.shared.ended.load(Ordering::SeqCst)
    }

    fn finish_now(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }

    /// Stop and hand over what was recorded, with its loudest block.
    pub fn finish(mut self) -> (Vec<i16>, f64) {
        self.finish_now();
        let pcm = self
            .shared
            .pcm
            .lock()
            .map(|mut p| std::mem::take(&mut *p))
            .unwrap_or_default();
        (pcm, f64::from_bits(self.shared.peak.load(Ordering::Relaxed)))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.finish_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_pcm_has_no_header_and_wav_skips_to_its_data() {
        assert_eq!(header_len(b"ab"), None);
        assert_eq!(header_len(&[1, 2, 3, 4, 5]), Some(0));
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&[0; 16]);
        assert_eq!(header_len(&wav), None, "more bytes needed");
        wav.extend_from_slice(b"LIST");
        wav.extend_from_slice(&3u32.to_le_bytes());
        wav.extend_from_slice(&[0; 4]); // 3 bytes and the pad byte
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(header_len(&wav), Some(wav.len()));
        wav.extend_from_slice(&[1, 0]);
        assert_eq!(header_len(&wav), Some(wav.len() - 2));
    }

    #[test]
    fn bytes_become_samples_and_an_odd_byte_waits() {
        let (s, used) = samples(&[0x01, 0x00, 0xff, 0x7f, 0x00, 0x80, 0x05]);
        assert_eq!(s, [1, i16::MAX, i16::MIN]);
        assert_eq!(used, 6);
    }

    #[test]
    fn a_recorder_that_is_not_installed_is_missing() {
        assert!(matches!(
            Recorder::start_with("freefall-no-such-recorder", &[]),
            Err(MicError::Missing)
        ));
    }

    /// A stand-in recorder: `sh` writes a WAV header and a loud tone.
    #[test]
    fn a_recording_is_read_with_its_level() {
        if Command::new("sh").arg("-c").arg("true").status().is_err() {
            return;
        }
        // 0.3 s of a square wave at +-8000 after a short WAV header.
        let script = "printf 'RIFF\\0\\0\\0\\0WAVEdata\\377\\377\\377\\377'; \
            i=0; while [ $i -lt 3600 ]; do printf '\\100\\037\\300\\340'; i=$((i+1)); done; sleep 5";
        let r = Recorder::start_with("sh", &["-c", script]).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while r.shared.pcm.lock().unwrap().len() < 7200 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(r.level() > 0.5, "{}", r.level());
        let (pcm, peak) = r.finish();
        assert_eq!(pcm.len(), 7200);
        assert_eq!(&pcm[..2], &[8000, -8000]);
        assert!(peak > 0.5 && voice::judge(pcm.len(), peak).is_ok());
    }

    #[test]
    fn a_recorder_that_fails_at_once_says_why() {
        let r = Recorder::start_with("sh", &["-c", "echo 'Device or resource busy' >&2; exit 1"]);
        assert!(matches!(r, Err(MicError::Busy)), "{:?}", r.err());
        let r = Recorder::start_with("sh", &["-c", "echo 'cannot open audio' >&2; exit 2"]);
        assert!(
            matches!(&r, Err(MicError::Other(w)) if w.contains("cannot open audio")),
            "{:?}",
            r.err()
        );
    }
}
