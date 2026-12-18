//! The microphone while the user holds the shortcut: waveIn on its own
//! thread, 24 kHz mono 16-bit (what the brain takes), through the wave
//! mapper, which converts from whatever the device records. The level drives
//! the Drop's listening ring.

use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    CALLBACK_EVENT, HWAVEIN, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE, waveInAddBuffer,
    waveInClose, waveInOpen, waveInPrepareHeader, waveInReset, waveInStart, waveInUnprepareHeader,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::PCWSTR;

use crate::app::voice::{MAX_SECONDS, MicError, RATE, level};

/// Buffers of 30 ms, eight of them queued: the level moves smoothly and a
/// slow moment of the thread loses nothing.
const BUFFER_SAMPLES: usize = 720;
const BUFFERS: usize = 8;

pub struct Recorder {
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    peak: Arc<AtomicU32>,
    full: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Vec<i16>, MicError>>>,
}

impl Recorder {
    /// Open the default microphone and start recording. Fails when there
    /// is none, or Windows does not let this app use it.
    pub fn start() -> Result<Recorder, MicError> {
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0));
        let peak = Arc::new(AtomicU32::new(0));
        let full = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), MicError>>();
        let (s, l, p, f) = (stop.clone(), level.clone(), peak.clone(), full.clone());
        #[cfg(feature = "e2e-fixture")]
        if let Some(path) = std::env::var_os("FREEFALL_MIC_WAV") {
            let thread = std::thread::Builder::new()
                .name("freefall-mic".into())
                .spawn(move || play(std::path::PathBuf::from(path), s, l, p, f, ready_tx))
                .map_err(|e| MicError::Other(e.to_string()))?;
            let _ = ready_rx.recv();
            return Ok(Recorder {
                stop,
                level,
                peak,
                full,
                thread: Some(thread),
            });
        }
        let thread = std::thread::Builder::new()
            .name("freefall-mic".into())
            .spawn(move || record(s, l, p, f, ready_tx))
            .map_err(|e| MicError::Other(e.to_string()))?;
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Recorder {
                stop,
                level,
                peak,
                full,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err(MicError::Other("it did not start".into()))
            }
        }
    }

    /// The latest block's level, 0 to 1.
    pub fn level(&self) -> f64 {
        f32::from_bits(self.level.load(Ordering::Relaxed)) as f64
    }

    /// The loudest block so far.
    pub fn peak(&self) -> f64 {
        f32::from_bits(self.peak.load(Ordering::Relaxed)) as f64
    }

    /// The recording reached its longest: finish it now.
    pub fn full(&self) -> bool {
        self.full.load(Ordering::Relaxed)
    }

    /// Stop and take what was recorded.
    pub fn finish(mut self) -> Result<Vec<i16>, MicError> {
        self.stop.store(true, Ordering::SeqCst);
        match self.thread.take().map(|t| t.join()) {
            Some(Ok(r)) => r,
            _ => Err(MicError::Other("it stopped".into())),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn store(a: &AtomicU32, v: f64) {
    a.store((v as f32).to_bits(), Ordering::Relaxed);
}

/// The recording thread: open, queue the buffers, collect them in order
/// until told to stop, then hand back every sample.
fn record(
    stop: Arc<AtomicBool>,
    now: Arc<AtomicU32>,
    peak: Arc<AtomicU32>,
    full: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<Result<(), MicError>>,
) -> Result<Vec<i16>, MicError> {
    let event: HANDLE = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) } {
        Ok(e) => e,
        Err(e) => {
            let e = MicError::Other(format!("event: {e}"));
            let _ = ready.send(Err(e.clone()));
            return Err(e);
        }
    };
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let mut wave = HWAVEIN::default();
    let code = unsafe {
        waveInOpen(
            Some(&mut wave),
            WAVE_MAPPER,
            &format,
            Some(event.0 as usize),
            None,
            CALLBACK_EVENT,
        )
    };
    if code != 0 {
        unsafe {
            let _ = CloseHandle(event);
        }
        let e = MicError::from_mm("waveInOpen", code);
        let _ = ready.send(Err(e.clone()));
        return Err(e);
    }
    // Fixed addresses for the driver: the buffers and headers never move.
    let mut data: Vec<Box<[i16]>> = (0..BUFFERS)
        .map(|_| vec![0i16; BUFFER_SAMPLES].into_boxed_slice())
        .collect();
    let mut headers: Box<[WAVEHDR]> = (0..BUFFERS).map(|_| WAVEHDR::default()).collect();
    let hdr_size = size_of::<WAVEHDR>() as u32;
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut failed = None;
    for i in 0..BUFFERS {
        headers[i].lpData = windows::core::PSTR(data[i].as_mut_ptr() as *mut u8);
        headers[i].dwBufferLength = (BUFFER_SAMPLES * 2) as u32;
        let p = &mut headers[i] as *mut WAVEHDR;
        let code = unsafe { waveInPrepareHeader(wave, p, hdr_size) };
        if code != 0 {
            failed = Some(MicError::from_mm("waveInPrepareHeader", code));
            break;
        }
        let code = unsafe { waveInAddBuffer(wave, p, hdr_size) };
        if code != 0 {
            failed = Some(MicError::from_mm("waveInAddBuffer", code));
            break;
        }
        queue.push_back(i);
    }
    if failed.is_none() {
        let code = unsafe { waveInStart(wave) };
        if code != 0 {
            failed = Some(MicError::from_mm("waveInStart", code));
        }
    }
    if let Some(e) = failed {
        close(wave, &mut headers, event);
        let _ = ready.send(Err(e.clone()));
        return Err(e);
    }
    let _ = ready.send(Ok(()));

    let max = (MAX_SECONDS * RATE as f64) as usize;
    let mut samples: Vec<i16> = Vec::with_capacity(RATE as usize * 10);
    let mut loudest = 0.0f64;
    let mut take = |h: &WAVEHDR, samples: &mut Vec<i16>, data: &[i16]| {
        let n = (h.dwBytesRecorded as usize / 2).min(data.len());
        let block = &data[..n];
        let l = level(block);
        store(&now, l);
        if l > loudest {
            loudest = l;
            store(&peak, l);
        }
        samples.extend_from_slice(block);
    };
    loop {
        let stopping = stop.load(Ordering::SeqCst) || samples.len() >= max;
        if stopping {
            // Every queued buffer comes back marked done, with what it holds.
            unsafe {
                waveInReset(wave);
            }
            while let Some(i) = queue.pop_front() {
                let h = headers[i];
                take(&h, &mut samples, &data[i]);
            }
            break;
        }
        unsafe {
            WaitForSingleObject(event, 100);
        }
        while let Some(&i) = queue.front() {
            let h = headers[i];
            if h.dwFlags & WHDR_DONE == 0 {
                break;
            }
            queue.pop_front();
            take(&h, &mut samples, &data[i]);
            if samples.len() >= max {
                full.store(true, Ordering::SeqCst);
                continue;
            }
            let p = &mut headers[i] as *mut WAVEHDR;
            unsafe {
                (*p).dwBytesRecorded = 0;
            }
            if unsafe { waveInAddBuffer(wave, p, hdr_size) } == 0 {
                queue.push_back(i);
            }
        }
    }
    close(wave, &mut headers, event);
    drop(data);
    samples.truncate(max);
    Ok(samples)
}

/// End-to-end tests only (no sound card under Wine): "record" a 24 kHz mono
/// PCM16 WAV file in real time instead of the microphone.
#[cfg(feature = "e2e-fixture")]
fn play(
    path: std::path::PathBuf,
    stop: Arc<AtomicBool>,
    now: Arc<AtomicU32>,
    peak: Arc<AtomicU32>,
    full: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<Result<(), MicError>>,
) -> Result<Vec<i16>, MicError> {
    let bytes = std::fs::read(&path).map_err(|e| MicError::Other(format!("{}: {e}", path.display())))?;
    let pcm: Vec<i16> = bytes
        .get(44..)
        .unwrap_or_default()
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    let _ = ready.send(Ok(()));
    let mut out = Vec::new();
    let mut loudest = 0.0f64;
    for block in pcm.chunks(BUFFER_SAMPLES) {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
        let l = level(block);
        store(&now, l);
        if l > loudest {
            loudest = l;
            store(&peak, l);
        }
        out.extend_from_slice(block);
    }
    while !stop.load(Ordering::SeqCst) {
        store(&now, 0.0);
        std::thread::sleep(Duration::from_millis(30));
    }
    let _ = &full;
    Ok(out)
}

fn close(wave: HWAVEIN, headers: &mut [WAVEHDR], event: HANDLE) {
    let hdr_size = size_of::<WAVEHDR>() as u32;
    unsafe {
        waveInReset(wave);
        for h in headers.iter_mut() {
            waveInUnprepareHeader(wave, h as *mut WAVEHDR, hdr_size);
        }
        waveInClose(wave);
        let _ = CloseHandle(event);
    }
}
