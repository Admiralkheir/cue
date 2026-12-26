//! Cue has one display language across its windows. Views often already hold the Hub
//! lock, so reading a label must not try to acquire it again.
use std::sync::atomic::{AtomicBool, Ordering};

use cue_core::{HintLevel, Language, ProviderAccount, ProviderKind, TextSize};

static TURKISH: AtomicBool = AtomicBool::new(false);

pub fn set_language(language: Language) {
    TURKISH.store(language == Language::Turkish, Ordering::Relaxed);
    crate::tray::refresh_menu();
}

pub fn tr(english: &'static str, turkish: &'static str) -> &'static str {
    if TURKISH.load(Ordering::Relaxed) {
        turkish
    } else {
        english
    }
}

pub fn elapsed_label(duration: std::time::Duration) -> String {
    let seconds = format!("{:.1}", duration.as_secs_f64());
    if TURKISH.load(Ordering::Relaxed) {
        format!("{} sn", seconds.replace('.', ","))
    } else {
        format!("{seconds} s")
    }
}

pub fn text_size_label(size: TextSize) -> &'static str {
    tr(
        size.label(),
        match size {
            TextSize::Small => "Küçük",
            TextSize::Normal => "Normal",
            TextSize::Large => "Büyük",
            TextSize::ExtraLarge => "Çok büyük",
        },
    )
}

pub fn hint_level_label(level: HintLevel) -> &'static str {
    match level {
        HintLevel::Hint => tr("Hint", "İpucu"),
        HintLevel::Guide => tr("Guide", "Yol göster"),
        HintLevel::Full => tr("Full", "Tam çözüm"),
    }
}

pub fn provider_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Ollama => tr("Ollama (local)", "Ollama (yerel)"),
        kind => kind.display_name(),
    }
}

/// EVREN can reject even model discovery until the account's terms are accepted.
pub fn evren_error(err: &cue_core::providers::ProviderError) -> String {
    use cue_core::providers::ProviderError;
    match err {
        ProviderError::MissingKey | ProviderError::Http { status: 401, .. } => tr(
            "Check your EVREN LLM inference API key.",
            "EVREN LLM Çıkarım anahtarınızı kontrol edin.",
        ),
        ProviderError::Http { status: 403, .. } => tr(
            "Check access and review the LLM terms in EVREN, then refresh the provider in Cue.",
            "EVREN’de erişim izninizi ve LLM kullanım koşullarını kontrol edip Cue’da sağlayıcıyı yenileyin.",
        ),
        ProviderError::Http { status: 429, .. } => tr(
            "EVREN request limit reached. Check your quota and try again later.",
            "EVREN istek sınırına ulaşıldı. Kotanızı kontrol edip daha sonra tekrar deneyin.",
        ),
        ProviderError::Configuration(_) => tr(
            "Check the EVREN connection, refresh the model list and select a vision model.",
            "EVREN bağlantısını kontrol edin, model listesini yenileyip görsel destekli bir model seçin.",
        ),
        _ => return err.to_string(),
    }.to_owned()
}

pub fn account_label(account: &ProviderAccount) -> &str {
    account
        .label
        .as_deref()
        .unwrap_or_else(|| provider_label(account.kind))
}
