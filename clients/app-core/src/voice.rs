//! Push to talk, the parts that are not the OS's: the format the brain
//! takes, how loud a block is, and whether a recording is worth sending.

/// 24 kHz mono PCM16, what the brain transcribes.
pub const RATE: u32 = 24_000;
/// The brain takes two minutes at most; stop a little before.
pub const MAX_SECONDS: f64 = 110.0;
/// Shorter than this, the keys were tapped, not held to speak.
pub const MIN_SECONDS: f64 = 0.3;
/// Never louder than this (about -47 dBFS): nothing was said.
pub const SILENT_PEAK: f64 = 0.08;

/// Why a recording gives nothing to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Empty {
    TooShort,
    Silent,
}

/// Whether to send a recording of `samples` whose loudest block had
/// `peak` ([`level`]).
pub fn judge(samples: usize, peak: f64) -> Result<(), Empty> {
    if (samples as f64) < MIN_SECONDS * RATE as f64 {
        return Err(Empty::TooShort);
    }
    if peak < SILENT_PEAK {
        return Err(Empty::Silent);
    }
    Ok(())
}

/// How loud a block is, 0 to 1: -50 dBFS (RMS) is 0, -10 dBFS is 1.
pub fn level(block: &[i16]) -> f64 {
    if block.is_empty() {
        return 0.0;
    }
    let sum: f64 = block.iter().map(|&s| (s as f64) * (s as f64)).sum();
    let rms = (sum / block.len() as f64).sqrt() / 32768.0;
    if rms <= 0.0 {
        return 0.0;
    }
    ((20.0 * rms.log10() + 50.0) / 40.0).clamp(0.0, 1.0)
}

/// Why the microphone could not record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicError {
    /// No microphone, or none this app may use.
    Missing,
    /// Another app holds it.
    Busy,
    /// Anything else, as the system put it.
    Other(String),
}

impl MicError {
    /// From a waveIn result; `what` names the call that failed.
    pub fn from_mm(what: &str, code: u32) -> MicError {
        match code {
            2 | 6 => MicError::Missing, // MMSYSERR_BADDEVICEID, MMSYSERR_NODRIVER
            4 => MicError::Busy,        // MMSYSERR_ALLOCATED
            32 => MicError::Other(format!("{what}: 24 kHz mono is not offered")),
            _ => MicError::Other(format!("{what}: error {code}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_spoken_recording_is_sent_and_taps_and_silence_are_not() {
        let tone: Vec<i16> = (0..2400).map(|i| ((i as f64 * 0.05).sin() * 8000.0) as i16).collect();
        let speech = level(&tone);
        assert!(speech > 0.5, "{speech}");
        assert_eq!(level(&[0; 480]), 0.0);
        assert!(level(&[3; 480]) < SILENT_PEAK); // the noise floor of a quiet room
        assert_eq!(level(&[i16::MAX; 480]), 1.0);
        assert_eq!(judge(RATE as usize, speech), Ok(()));
        assert_eq!(judge(RATE as usize / 10, speech), Err(Empty::TooShort));
        assert_eq!(judge(RATE as usize * 3, 0.01), Err(Empty::Silent));
    }

    #[test]
    fn a_missing_or_busy_microphone_is_named_and_the_rest_keeps_its_code() {
        assert_eq!(MicError::from_mm("waveInOpen", 2), MicError::Missing);
        assert_eq!(MicError::from_mm("waveInOpen", 6), MicError::Missing);
        assert_eq!(MicError::from_mm("waveInOpen", 4), MicError::Busy);
        assert_eq!(
            MicError::from_mm("waveInStart", 7),
            MicError::Other("waveInStart: error 7".into())
        );
    }
}
