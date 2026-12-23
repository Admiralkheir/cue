//! Play an answer on demand using the installed Windows desktop voice.

use cue_core::Language;

#[cfg(target_os = "windows")]
pub(super) use windows_speech::Playback;

pub(super) const SUPPORTED: bool = cfg!(target_os = "windows");

/// Tells a Turkish answer from an English one by the letters only Turkish has. A lone name in
/// an English answer isn't enough.
pub(super) fn looks_turkish(text: &str) -> bool {
    let (mut words, mut turkish) = (0, 0);
    for word in text.split_whitespace() {
        words += 1;
        turkish += usize::from(word.contains(['ğ', 'Ğ', 'ş', 'Ş', 'ı', 'İ']));
    }
    turkish > 0 && turkish * 8 >= words
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ReadAloudError(&'static str, &'static str);

impl ReadAloudError {
    pub(super) fn user_message(self, language: Language) -> &'static str {
        match language {
            Language::English => self.0,
            Language::Turkish => self.1,
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) struct Playback;

#[cfg(not(target_os = "windows"))]
impl Playback {
    pub(super) fn start(_text: String, _turkish: bool) -> Result<Self, ReadAloudError> {
        Err(ReadAloudError(
            "Read aloud is available on Windows.",
            "Sesli okuma Windows'ta kullanılabilir.",
        ))
    }

    pub(super) fn poll(&self) -> Option<Result<(), ReadAloudError>> {
        None
    }
}

#[cfg(target_os = "windows")]
mod windows_speech {
    use std::ptr::null_mut;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::thread;

    use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::Media::Speech::{
        ISpObjectToken, ISpObjectTokenCategory, ISpVoice, SPCAT_VOICES, SPF_ASYNC, SPF_IS_NOT_XML,
        SPF_PURGEBEFORESPEAK, SPVOICESTATUS, SpObjectTokenCategory, SpVoice,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Threading::WaitForSingleObject;
    use windows::core::{PCWSTR, w};

    use super::ReadAloudError;

    const PLAYBACK_FAILED: ReadAloudError = ReadAloudError(
        "Windows couldn't read this answer aloud. Check your audio output and try again.",
        "Windows bu yanıtı sesli okuyamadı. Ses çıkışını kontrol edip yeniden dene.",
    );
    const NO_VOICE: ReadAloudError = ReadAloudError(
        "Cue needs a Microsoft desktop voice. Check the default voice in Windows speech settings.",
        "Cue için bir Microsoft masaüstü sesi gerekiyor. Windows konuşma ayarlarında varsayılan sesi kontrol et.",
    );
    const NO_TURKISH_VOICE: ReadAloudError = ReadAloudError(
        "Windows has no Turkish voice to read this answer with. Add one in Windows Settings → Time & language → Speech.",
        "Windows'ta bu yanıtı okuyacak Türkçe ses yok. Windows Ayarları → Zaman ve dil → Konuşma bölümünden ekleyebilirsiniz.",
    );
    /// Where Windows Settings installs voices. SAPI only looks here when asked to.
    const SETTINGS_VOICES: PCWSTR =
        w!("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech_OneCore\\Voices");
    const TURKISH_VOICE: PCWSTR = w!("Vendor=Microsoft;Language=41F");
    const ALREADY_PLAYING: ReadAloudError = ReadAloudError(
        "The previous playback is still stopping. Try again in a moment.",
        "Önceki sesli okuma hâlâ durduruluyor. Birazdan yeniden dene.",
    );
    const CANCEL_INTERVAL_MS: u32 = 50;

    // The worker can still be releasing its voice after the overlay stops playback.
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    pub(in super::super) struct Playback {
        result: Receiver<Result<(), ReadAloudError>>,
        cancelled: Arc<AtomicBool>,
    }

    impl Playback {
        /// `turkish` answers need a Turkish voice; others use the default one.
        pub(in super::super) fn start(text: String, turkish: bool) -> Result<Self, ReadAloudError> {
            if ACTIVE.swap(true, Ordering::AcqRel) {
                return Err(ALREADY_PLAYING);
            }
            let active = ActivePlayback;
            let (send, result) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = Arc::clone(&cancelled);
            thread::Builder::new()
                .name("cue-read-aloud".into())
                .spawn(move || {
                    let result = speak_answer(&text, turkish, &worker_cancelled);
                    drop(active);
                    let _ = send.send(result);
                })
                .map_err(|_| PLAYBACK_FAILED)?;
            Ok(Self { result, cancelled })
        }

        pub(in super::super) fn poll(&self) -> Option<Result<(), ReadAloudError>> {
            match self.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(PLAYBACK_FAILED)),
            }
        }
    }

    impl Drop for Playback {
        fn drop(&mut self) {
            self.cancelled.store(true, Ordering::Release);
        }
    }

    struct ActivePlayback;

    impl Drop for ActivePlayback {
        fn drop(&mut self) {
            ACTIVE.store(false, Ordering::Release);
        }
    }

    struct ComApartment;

    impl Drop for ComApartment {
        fn drop(&mut self) {
            // SAFETY: This thread initialized COM and released its COM objects first.
            unsafe { CoUninitialize() };
        }
    }

    /// The first installed voice with these attributes in one of SAPI's voice lists.
    ///
    /// # Safety
    /// COM must be initialized on this thread, and outlive the token.
    unsafe fn find_voice(list: PCWSTR, attributes: PCWSTR) -> Option<ISpObjectToken> {
        // SAFETY: Both strings are static. `Next` writes at most the one token it's given.
        unsafe {
            let category: ISpObjectTokenCategory =
                CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_INPROC_SERVER).ok()?;
            category.SetId(list, false).ok()?;
            let voices = category.EnumTokens(attributes, PCWSTR::null()).ok()?;
            let mut voice = None;
            voices.Next(1, &mut voice, None).ok()?;
            voice
        }
    }

    fn speak_answer(
        text: &str,
        turkish: bool,
        cancelled: &AtomicBool,
    ) -> Result<(), ReadAloudError> {
        if cancelled.load(Ordering::Acquire) {
            return Ok(());
        }

        // An embedded NUL from a provider must not truncate the rest of the answer.
        let text: Vec<u16> = text
            .encode_utf16()
            .map(|unit| if unit == 0 { u16::from(b' ') } else { unit })
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: SAPI objects and the voice's completion event stay on this worker. The
        // null-terminated text outlives the voice object.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|_| PLAYBACK_FAILED)?;
            let _apartment = ComApartment;
            let voice: ISpVoice =
                CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER).map_err(|_| NO_VOICE)?;
            let token = if turkish {
                [SPCAT_VOICES, SETTINGS_VOICES]
                    .into_iter()
                    .find_map(|list| find_voice(list, TURKISH_VOICE))
                    .ok_or(NO_TURKISH_VOICE)?
            } else {
                voice.GetVoice().map_err(|_| NO_VOICE)?
            };
            let attributes = token.OpenKey(w!("Attributes")).map_err(|_| NO_VOICE)?;
            let vendor = attributes
                .GetStringValue(w!("Vendor"))
                .map_err(|_| NO_VOICE)?;
            if vendor.is_null() {
                return Err(NO_VOICE);
            }
            let vendor_name = vendor.to_string();
            CoTaskMemFree(Some(vendor.0.cast()));
            if !vendor_name.is_ok_and(|name| name.eq_ignore_ascii_case("Microsoft")) {
                return Err(NO_VOICE);
            }
            voice.SetVoice(&token).map_err(|_| NO_VOICE)?;

            #[cfg(test)]
            {
                // Even the opt-in Windows smoke test cannot play through a real device.
                let sink: windows::core::IUnknown = CoCreateInstance(
                    &windows::Win32::Media::Speech::SpMemoryStream,
                    None,
                    CLSCTX_INPROC_SERVER,
                )
                .map_err(|_| PLAYBACK_FAILED)?;
                voice.SetOutput(&sink, true).map_err(|_| PLAYBACK_FAILED)?;
            }
            if cancelled.load(Ordering::Acquire) {
                return Ok(());
            }

            voice
                .Speak(
                    PCWSTR(text.as_ptr()),
                    (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32,
                    None,
                )
                .map_err(|_| PLAYBACK_FAILED)?;
            let done = voice.SpeakCompleteEvent();
            while !cancelled.load(Ordering::Acquire) {
                match WaitForSingleObject(done, CANCEL_INTERVAL_MS) {
                    WAIT_OBJECT_0 => {
                        let mut status = SPVOICESTATUS::default();
                        voice
                            .GetStatus(&mut status, null_mut())
                            .map_err(|_| PLAYBACK_FAILED)?;
                        return status.hrLastResult.ok().map_err(|_| PLAYBACK_FAILED);
                    }
                    WAIT_TIMEOUT => continue,
                    _ => break,
                }
            }
            voice
                .Speak(
                    PCWSTR::null(),
                    (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32,
                    None,
                )
                .map_err(|_| PLAYBACK_FAILED)?;
            if cancelled.load(Ordering::Acquire) {
                Ok(())
            } else {
                Err(PLAYBACK_FAILED)
            }
        }
    }
}

#[cfg(test)]
mod language_tests {
    use super::looks_turkish;

    #[test]
    fn tells_turkish_answers_from_english_ones() {
        for text in [
            "340 altının var.",
            "Şimdi iksir iç, sonra gümüş kapıya dön.",
        ] {
            assert!(looks_turkish(text), "{text}");
        }
        for text in [
            "",
            "Drink a potion, then go back to the silver door.",
            "Talk to Işık at the north gate, then follow the river to the old mill.",
            "Trink zuerst den Trank für mehr Leben.",
        ] {
            assert!(!looks_turkish(text), "{text}");
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires an installed Microsoft desktop voice"]
    fn windows_can_synthesize_an_answer_into_memory() {
        let player = Playback::start("Test. <break/> Start.\0 End.".into(), false).unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(result) = player.poll() {
                result.unwrap();
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}
