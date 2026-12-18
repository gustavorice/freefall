//! The Linux app's words: the shared ones ([`freefall_app_core::text`]),
//! with Linux's own where those name Windows or its icon by the clock, and
//! what only this app says ([`Extra`]).

use freefall_app_core::text::{EN, PT, Text};

use crate::xdg;

pub const EN_LINUX: Text = Text {
    hotkey_none: "Other programs use Ctrl+Space and Ctrl+Shift+Space: click the drop to talk to me.",
    mic_missing: "No microphone I can use. Plug one in, and check it in your system's Sound settings.",
    silent: "I heard nothing. Is the microphone on and not muted (Sound settings)?",
    already_running: "Freefall is already running: the drop is in the corner of the screen. Right-click it for the menu.",
    stopped_lost: "Stopped: I could no longer see the keyboard and mouse.",
    key_saved: "key saved on this computer ✓",
    shown_only: "That was only a preview. To let me do it: right-click the drop > Drive.",
    no_python: "The brain needs the Python that comes in the Freefall AppImage: start Freefall from its AppImage.",
    no_brain: "No Freefall brain found. Start Freefall from its AppImage, or in Settings point to a Freefall folder with its .venv.",
    no_monitor: "I cannot watch for Esc twice here (on Wayland: a stop shortcut), so I can only show what I would do. Pick “Show only”.",
    shortcut: "Hold Ctrl+Space anywhere and speak; let go to send. Or click the drop, speak, and click it again. Esc twice stops.",
    ..EN
};

pub const PT_LINUX: Text = Text {
    hotkey_none: "Outros programas usam Ctrl+Espaço e Ctrl+Shift+Espaço: clique na gota para falar comigo.",
    mic_missing: "Não achei um microfone que eu possa usar. Conecte um e confira nas configurações de Som do sistema.",
    silent: "Não ouvi nada. O microfone está ligado e sem mudo (configurações de Som)?",
    already_running: "O Freefall já está aberto: a gota fica no canto da tela. Clique nela com o botão direito para o menu.",
    stopped_lost: "Parei: deixei de ver o teclado e o mouse.",
    key_saved: "chave salva neste computador ✓",
    shown_only: "Foi só uma prévia. Para eu fazer de verdade: botão direito na gota > Dirigir.",
    no_python: "O cérebro precisa do Python que vem no AppImage do Freefall: abra o Freefall pelo AppImage.",
    no_brain: "Não achei o cérebro do Freefall. Abra o Freefall pelo AppImage, ou em Ajustes aponte uma pasta do Freefall com .venv.",
    no_monitor: "Não consigo vigiar o Esc duas vezes aqui (no Wayland: um atalho de parar), então só posso mostrar o que faria. Escolha “Só mostrar”.",
    shortcut: "Segure Ctrl+Espaço em qualquer lugar e fale; solte para enviar. Ou clique na gota, fale e clique de novo. Esc duas vezes para.",
    ..PT
};

/// What only the Linux app says: clicking the drop, the menu, the Settings
/// page in the browser.
pub struct Extra {
    /// How to talk when no keys could be taken (or on Wayland).
    pub click_hint: &'static str,
    /// While it listens after a click on the drop.
    pub click_to_send: &'static str,
    pub right_click: &'static str,
    pub settings_opened: &'static str,
    /// `{}`: the page's address.
    pub settings_failed: &'static str,
    pub no_display: &'static str,
    /// `{}`: why.
    pub keys_failed: &'static str,
    /// No question box on this computer: the Settings page asks instead.
    pub consent_in_page: &'static str,
    pub page_note: &'static str,
    pub saved: &'static str,
    pub paste_key: &'static str,
    pub keep_key: &'static str,
    pub voice_keys: &'static str,
    pub drive_note: &'static str,
    pub expired: &'static str,
}

pub const EN_EXTRA: Extra = Extra {
    click_hint: "Click the drop and speak; click it again to send",
    click_to_send: "Listening… click the drop to send.",
    right_click: "Right-click the drop for the menu",
    settings_opened: "Settings opened in your browser.",
    settings_failed: "I could not open the browser for Settings. Open this address: {}",
    no_display: "Freefall needs a graphical session (X11, or Wayland with XWayland).",
    keys_failed: "I could not save the key: {}",
    consent_in_page: "To allow Drive mode, tick it in Settings (opened in your browser).",
    page_note: "This page lives only on this computer. Saved keys are never shown again: leave a key empty to keep it.",
    saved: "Saved ✓ You can close this tab.",
    paste_key: "paste the key here",
    keep_key: "saved: leave empty to keep it",
    voice_keys: "Voice keys",
    drive_note: "In Drive mode Freefall uses your real mouse and keyboard. Esc twice, or moving the mouse, stops it; it asks before anything risky (send, delete, buy); while it works, the AI you picked receives images of your screen.",
    expired: "This Settings page has closed. Open Settings again from the drop's menu.",
};

pub const PT_EXTRA: Extra = Extra {
    click_hint: "Clique na gota e fale; clique de novo para enviar",
    click_to_send: "Ouvindo… clique na gota para enviar.",
    right_click: "Botão direito na gota abre o menu",
    settings_opened: "Abri os Ajustes no seu navegador.",
    settings_failed: "Não consegui abrir o navegador para os Ajustes. Abra este endereço: {}",
    no_display: "O Freefall precisa de uma sessão gráfica (X11, ou Wayland com XWayland).",
    keys_failed: "Não consegui salvar a chave: {}",
    consent_in_page: "Para permitir o modo Dirigir, marque a opção em Ajustes (abri no navegador).",
    page_note: "Esta página só existe neste computador. As chaves salvas não aparecem de novo: deixe uma chave vazia para mantê-la.",
    saved: "Salvo ✓ Pode fechar esta aba.",
    paste_key: "cole a chave aqui",
    keep_key: "salva: deixe vazio para manter",
    voice_keys: "Chaves da voz",
    drive_note: "No modo Dirigir o Freefall usa o seu mouse e o seu teclado de verdade. Esc duas vezes, ou mexer no mouse, para tudo; ele pede confirmação antes de algo arriscado (enviar, apagar, comprar); enquanto trabalha, a IA escolhida recebe imagens da sua tela.",
    expired: "Esta página de Ajustes fechou. Abra Ajustes de novo pelo menu da gota.",
};

/// Portuguese when the session's language is (`pt_BR.UTF-8`, `pt_PT`, `pt`).
pub fn for_locale(locale: &str) -> (&'static Text, &'static Extra) {
    if xdg::portuguese(locale) {
        (&PT_LINUX, &PT_EXTRA)
    } else {
        (&EN_LINUX, &EN_EXTRA)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_word_on_linux_sends_the_user_to_windows() {
        for t in [&EN_LINUX, &PT_LINUX] {
            for s in [
                t.hotkey_none,
                t.mic_missing,
                t.silent,
                t.already_running,
                t.stopped_lost,
                t.key_saved,
                t.shown_only,
                t.no_python,
                t.no_brain,
                t.shortcut,
            ] {
                assert!(
                    !s.contains("Windows") && !s.contains("relógio") && !s.contains("clock"),
                    "{s}"
                );
            }
        }
        assert_eq!(for_locale("pt_BR.UTF-8").0.hint, "Segure Ctrl+Espaço e fale");
        assert_eq!(for_locale("en_US.UTF-8").1.saved, EN_EXTRA.saved);
        assert!(EN_EXTRA.settings_failed.contains("{}") && PT_EXTRA.settings_failed.contains("{}"));
    }
}
