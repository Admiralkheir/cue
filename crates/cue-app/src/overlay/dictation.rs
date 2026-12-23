//! Turn one spoken phrase into a question draft with the installed Windows recognizer.

#[cfg(target_os = "windows")]
pub(super) use windows_speech::Session;

pub(super) const fn is_supported() -> bool {
    cfg!(target_os = "windows")
}

/// The Windows language id a recognizer understands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SpokenLanguage(u16);

impl SpokenLanguage {
    pub(super) const ENGLISH: Self = Self(0x409);

    /// SAPI lists ids in hexadecimal, the main one first, like `409;9`.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    fn parse(attribute: &str) -> Option<Self> {
        let id = attribute.split(';').next()?.trim();
        u16::from_str_radix(id, 16).ok().map(Self)
    }

    /// The languages Microsoft makes desktop recognizers for, and Turkish.
    pub(super) fn name(self, turkish: bool) -> Option<&'static str> {
        let (english_name, turkish_name) = match self.0 & 0x3ff {
            0x04 => ("Chinese", "Çince"),
            0x07 => ("German", "Almanca"),
            0x09 => ("English", "İngilizce"),
            0x0a => ("Spanish", "İspanyolca"),
            0x0c => ("French", "Fransızca"),
            0x11 => ("Japanese", "Japonca"),
            0x1f => ("Turkish", "Türkçe"),
            _ => return None,
        };
        Some(if turkish { turkish_name } else { english_name })
    }
}

/// The language the installed recognizer understands. Slow; keep it off the UI thread.
pub(super) fn spoken_language() -> Option<SpokenLanguage> {
    #[cfg(target_os = "windows")]
    return windows_speech::spoken_language();
    #[cfg(not(target_os = "windows"))]
    None
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Error(&'static str, &'static str);

impl Error {
    pub(super) fn message(self, turkish: bool) -> &'static str {
        if turkish { self.1 } else { self.0 }
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) struct Session;

#[cfg(not(target_os = "windows"))]
impl Session {
    pub(super) fn start() -> Result<Self, Error> {
        Err(Error(
            "Voice input is available on Windows. You can type your question here.",
            "Sesli giriş Windows'ta kullanılabilir. Sorunu buraya yazabilirsin.",
        ))
    }

    pub(super) fn poll(&self) -> Option<Result<String, Error>> {
        None
    }
}

#[cfg(target_os = "windows")]
mod windows_speech {
    use std::ffi::c_void;
    use std::ptr::null;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::E_ACCESSDENIED;
    use windows::Win32::Media::Speech::{
        ISpRecoContext, ISpRecoResult, ISpRecognizer, SPAO_NONE, SPEI_END_SR_STREAM,
        SPEI_RECOGNITION, SPEI_RESERVED1, SPEI_RESERVED2, SPET_LPARAM_IS_OBJECT,
        SPET_LPARAM_IS_POINTER, SPET_LPARAM_IS_STRING, SPET_LPARAM_IS_TOKEN, SPEVENT, SPLO_STATIC,
        SPPR_ALL_ELEMENTS, SPRS_ACTIVE, SPRST_ACTIVE, SPRST_INACTIVE, SPRST_INACTIVE_WITH_PURGE,
        SpInprocRecognizer, SpMMAudioIn,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::core::{HRESULT, IUnknown, Interface, PCWSTR, PWSTR, w};

    use super::{Error, SpokenLanguage};

    const RECOGNITION_FAILED: Error = Error(
        "Windows couldn't process the speech. Try again or type your question.",
        "Windows konuşmayı işleyemedi. Yeniden dene veya sorunu yaz.",
    );
    const NO_RECOGNIZER: Error = Error(
        "Cue needs an installed Microsoft desktop speech recognizer. Check the Windows speech language or type your question.",
        "Cue için yüklü bir Microsoft masaüstü konuşma tanıyıcısı gerekiyor. Windows konuşma dilini kontrol et veya sorunu yaz.",
    );
    const MICROPHONE_ACCESS: Error = Error(
        "Windows blocked microphone access. Check Settings → Privacy & security → Microphone and allow desktop apps.",
        "Windows mikrofon erişimini engelledi. Ayarlar → Gizlilik ve güvenlik → Mikrofon bölümünde masaüstü uygulamalarına izin ver.",
    );
    const MICROPHONE_UNAVAILABLE: Error = Error(
        "Windows couldn't use the microphone. Check the input device and desktop app microphone access in Windows Settings.",
        "Windows mikrofonu kullanamadı. Windows Ayarları'nda giriş aygıtını ve masaüstü uygulamalarının mikrofon erişimini kontrol et.",
    );
    const NO_SPEECH: Error = Error(
        "No speech was recognized. Try one short question in your Windows speech language.",
        "Konuşma tanınamadı. Windows konuşma dilinde kısa bir soru söylemeyi dene.",
    );
    const ALREADY_LISTENING: Error = Error(
        "The previous dictation is still closing. Try again in a moment.",
        "Önceki sesli giriş hâlâ kapanıyor. Birazdan yeniden dene.",
    );
    const MAX_LISTEN_TIME: Duration = Duration::from_secs(20);
    const CANCEL_INTERVAL_MS: u32 = 100;

    // Cancellation can return to the overlay before SAPI releases the microphone.
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    pub(in super::super) struct Session {
        result: Receiver<Result<String, Error>>,
        cancelled: Arc<AtomicBool>,
    }

    impl Session {
        pub(in super::super) fn start() -> Result<Self, Error> {
            if ACTIVE.swap(true, Ordering::AcqRel) {
                return Err(ALREADY_LISTENING);
            }
            let active_session = ActiveSession;
            let (send, result) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = Arc::clone(&cancelled);
            thread::Builder::new()
                .name("cue-dictation".into())
                .spawn(move || {
                    let result = recognize_question(&worker_cancelled);
                    drop(active_session);
                    if !worker_cancelled.load(Ordering::Acquire) {
                        let _ = send.send(result);
                    }
                })
                .map_err(|_| RECOGNITION_FAILED)?;
            Ok(Self { result, cancelled })
        }

        pub(in super::super) fn poll(&self) -> Option<Result<String, Error>> {
            match self.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(RECOGNITION_FAILED)),
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            self.cancelled.store(true, Ordering::Release);
        }
    }

    struct ActiveSession;

    impl Drop for ActiveSession {
        fn drop(&mut self) {
            ACTIVE.store(false, Ordering::Release);
        }
    }

    struct ComApartment;

    impl Drop for ComApartment {
        fn drop(&mut self) {
            // SAFETY: The worker initialized COM on this thread and has released its objects.
            unsafe { CoUninitialize() };
        }
    }

    pub(super) fn spoken_language() -> Option<SpokenLanguage> {
        // SAFETY: The COM objects are created, used and released on this thread, before the
        // apartment is. The returned string is owned by `com_string`.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            let _apartment = ComApartment;
            let recognizer: ISpRecognizer =
                CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER).ok()?;
            let attributes = recognizer
                .GetRecognizer()
                .ok()?
                .OpenKey(w!("Attributes"))
                .ok()?;
            let language = attributes.GetStringValue(w!("Language")).ok()?;
            SpokenLanguage::parse(&com_string(language).ok()?)
        }
    }

    fn recognize_question(cancelled: &AtomicBool) -> Result<String, Error> {
        if cancelled.load(Ordering::Acquire) {
            return Err(NO_SPEECH);
        }

        // SAFETY: All COM objects are created, used and released on this worker. Any out
        // pointers passed to SAPI either refer to initialized storage or are optional nulls.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|_| RECOGNITION_FAILED)?;
            let _apartment = ComApartment;
            let recognizer: ISpRecognizer =
                CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER)
                    .map_err(|_| NO_RECOGNIZER)?;
            let token = recognizer.GetRecognizer().map_err(|_| NO_RECOGNIZER)?;
            let attributes = token.OpenKey(w!("Attributes")).map_err(|_| NO_RECOGNIZER)?;
            let vendor = attributes
                .GetStringValue(w!("Vendor"))
                .map_err(|_| NO_RECOGNIZER)?;
            if !com_string(vendor)?.eq_ignore_ascii_case("Microsoft") {
                return Err(NO_RECOGNIZER);
            }

            recognizer
                .SetRecoState(SPRST_INACTIVE)
                .map_err(|_| NO_RECOGNIZER)?;
            let context = recognizer.CreateRecoContext().map_err(|_| NO_RECOGNIZER)?;
            // AdaptationOn applies to this recognizer instance. SAPI can otherwise learn
            // from dictation, even when no audio is retained in its recognition results.
            recognizer
                .SetPropertyNum(w!("AdaptationOn"), 0)
                .map_err(|_| NO_RECOGNIZER)?;
            context
                .SetAudioOptions(SPAO_NONE, null(), null())
                .map_err(|_| RECOGNITION_FAILED)?;
            context
                .SetNotifyWin32Event()
                .map_err(|_| RECOGNITION_FAILED)?;
            // SPFEI includes these reserved bits in every event mask.
            let events = (1 << SPEI_RECOGNITION.0)
                | (1 << SPEI_END_SR_STREAM.0)
                | (1 << SPEI_RESERVED1.0)
                | (1 << SPEI_RESERVED2.0);
            context
                .SetInterest(events, events)
                .map_err(|_| RECOGNITION_FAILED)?;
            let grammar = context.CreateGrammar(1).map_err(|_| NO_RECOGNIZER)?;
            grammar
                .LoadDictation(PCWSTR::null(), SPLO_STATIC)
                .map_err(|_| NO_RECOGNIZER)?;

            if cancelled.load(Ordering::Acquire) {
                return Err(NO_SPEECH);
            }
            let audio: IUnknown = CoCreateInstance(&SpMMAudioIn, None, CLSCTX_INPROC_SERVER)
                .map_err(|error| microphone_error(error.code()))?;
            recognizer
                .SetInput(&audio, true)
                .map_err(|error| microphone_error(error.code()))?;
            if cancelled.load(Ordering::Acquire) {
                return Err(NO_SPEECH);
            }
            grammar
                .SetDictationState(SPRS_ACTIVE)
                .map_err(|_| RECOGNITION_FAILED)?;
            recognizer
                .SetRecoState(SPRST_ACTIVE)
                .map_err(|error| microphone_error(error.code()))?;

            let result = wait_for_phrase(&context, cancelled);
            let _ = recognizer.SetRecoState(SPRST_INACTIVE_WITH_PURGE);
            result
        }
    }

    fn microphone_error(code: HRESULT) -> Error {
        if code == E_ACCESSDENIED {
            MICROPHONE_ACCESS
        } else {
            MICROPHONE_UNAVAILABLE
        }
    }

    fn wait_for_phrase(context: &ISpRecoContext, cancelled: &AtomicBool) -> Result<String, Error> {
        let deadline = Instant::now() + MAX_LISTEN_TIME;
        while !cancelled.load(Ordering::Acquire) && Instant::now() < deadline {
            let mut event = SPEVENT::default();
            let mut fetched = 0;
            // SAFETY: The context belongs to this COM thread. GetEvents writes at most one
            // record and transfers ownership of its payload when fetched is nonzero.
            unsafe {
                context
                    .WaitForNotifyEvent(CANCEL_INTERVAL_MS)
                    .map_err(|_| RECOGNITION_FAILED)?;
                context
                    .GetEvents(1, &mut event, &mut fetched)
                    .map_err(|_| RECOGNITION_FAILED)?;
                if fetched != 0 {
                    return event_result(event);
                }
            }
        }
        Err(NO_SPEECH)
    }

    // SAFETY: The caller owns the event returned by SAPI's GetEvents.
    unsafe fn event_result(event: SPEVENT) -> Result<String, Error> {
        let id = event._bitfield & 0xffff;
        let kind = ((event._bitfield as u32) >> 16) as i32;
        let payload = event.lParam.0 as *mut c_void;
        // SAFETY: The event id and payload type determine which SAPI allocation to release.
        unsafe {
            if id == SPEI_RECOGNITION.0 && kind == SPET_LPARAM_IS_OBJECT.0 && !payload.is_null() {
                let result = ISpRecoResult::from_raw(payload);
                let mut text = PWSTR::null();
                let whole_phrase = SPPR_ALL_ELEMENTS.0 as u32;
                result
                    .GetText(whole_phrase, whole_phrase, true, &mut text, None)
                    .map_err(|_| RECOGNITION_FAILED)?;
                let text = com_string(text)?;
                let text = text.trim();
                if text.is_empty() {
                    return Err(NO_SPEECH);
                }
                return Ok(text.to_owned());
            }
            if id == SPEI_END_SR_STREAM.0 {
                return Err(microphone_error(HRESULT(event.lParam.0 as i32)));
            }
            if !payload.is_null() {
                if kind == SPET_LPARAM_IS_OBJECT.0 || kind == SPET_LPARAM_IS_TOKEN.0 {
                    drop(IUnknown::from_raw(payload));
                } else if kind == SPET_LPARAM_IS_POINTER.0 || kind == SPET_LPARAM_IS_STRING.0 {
                    CoTaskMemFree(Some(payload));
                }
            }
        }
        Err(RECOGNITION_FAILED)
    }

    // SAFETY: The caller owns a null-terminated string allocated by SAPI with CoTaskMemAlloc.
    unsafe fn com_string(text: PWSTR) -> Result<String, Error> {
        if text.is_null() {
            return Err(RECOGNITION_FAILED);
        }
        // SAFETY: SAPI returns a valid string and the matching COM allocator frees it.
        unsafe {
            let result = text.to_string().map_err(|_| RECOGNITION_FAILED);
            CoTaskMemFree(Some(text.0.cast()));
            result
        }
    }
}
