//! Everything the app says, in English and Portuguese: the system's display
//! language picks one. `{}` marks where a value goes ([`fill`]).

use super::drop::Words;
use super::voice::MicError;

pub struct Text {
    /// The companion's pill and confirmation.
    pub drop: Words,
    /// How to ask: the tray's tooltip, the first bubble, the menu's first line.
    pub hint: &'static str,
    /// The same with the other shortcut, when another program holds Ctrl+Space.
    pub hint_alt: &'static str,
    pub hint_stop: &'static str,
    pub hotkey_taken: &'static str,
    pub hotkey_none: &'static str,
    pub mic_missing: &'static str,
    pub mic_busy: &'static str,
    pub mic_failed: &'static str,
    pub no_voice: &'static str,
    pub too_short: &'static str,
    pub silent: &'static str,
    pub not_heard: &'static str,
    pub voice_failed: &'static str,
    pub already_running: &'static str,
    pub starting_brain: &'static str,
    pub installing_brain: &'static str,
    pub connecting: &'static str,
    pub done: &'static str,
    pub stopped: &'static str,
    pub stopped_lost: &'static str,
    pub took_over: &'static str,
    pub cancelled: &'static str,
    pub ended_badly: &'static str,
    pub mode: &'static str,
    /// Drive, Background, Show only: a name and what it means.
    pub modes: [(&'static str, &'static str); 3],
    pub drive_title: &'static str,
    pub drive_body: &'static str,
    pub settings: &'static str,
    pub stop: &'static str,
    pub quit: &'static str,
    pub settings_title: &'static str,
    pub ai: &'static str,
    pub model: &'static str,
    pub key: &'static str,
    pub endpoint: &'static str,
    pub key_saved: &'static str,
    pub key_missing: &'static str,
    pub key_none_needed: &'static str,
    pub get_key_at: &'static str,
    pub voice: &'static str,
    pub voice_auto: &'static str,
    pub voice_note: &'static str,
    pub voice_uses: &'static str,
    pub shortcut: &'static str,
    pub allow_drive: &'static str,
    pub save: &'static str,
    pub cancel: &'static str,
    pub other_vendor: &'static str,
    pub demo_vendor: &'static str,
    pub no_key: &'static str,
    pub no_endpoint: &'static str,
    pub no_model: &'static str,
    pub need_app: &'static str,
    pub drive_off: &'static str,
    pub no_monitor: &'static str,
    pub no_answer: &'static str,
    pub busy: &'static str,
    pub demo_dry_run: &'static str,
    /// After a task in Show only mode that would have acted.
    pub shown_only: &'static str,
    pub task_timeout: &'static str,
    /// The brain's run used all its turns (`max_turns`).
    pub out_of_steps: &'static str,
    /// The model said done; the screen did not show it (`unverified`).
    pub not_confirmed: &'static str,
    /// The AI service refused the key (HTTP 401 or 403).
    pub key_refused: &'static str,
    /// The AI service is busy or out of quota (HTTP 429, overloaded).
    pub ai_busy: &'static str,
    pub no_python: &'static str,
    pub install_failed: &'static str,
    pub brain_incomplete: &'static str,
    pub port_busy: &'static str,
    pub need_python: &'static str,
    pub brain_stopped: &'static str,
    pub brain_slow: &'static str,
    pub brain_unreachable: &'static str,
    pub brain_lost: &'static str,
    pub no_brain: &'static str,
    pub folder_no_venv: &'static str,
}

pub const EN: Text = Text {
    drop: super::drop::EN_WORDS,
    hint: "Hold Ctrl+Space and speak",
    hint_alt: "Hold Ctrl+Shift+Space and speak",
    hint_stop: "Esc twice stops it at any time",
    hotkey_taken: "Another program uses Ctrl+Space, so hold Ctrl+Shift+Space to talk to me.",
    hotkey_none: "Other programs use Ctrl+Space and Ctrl+Shift+Space: close them and start Freefall again.",
    mic_missing: "No microphone I can use. Plug one in, or allow it in Windows Settings > Privacy > Microphone.",
    mic_busy: "Another app is using the microphone. Close it and try again.",
    mic_failed: "I cannot use the microphone ({}).",
    no_voice: "To talk to me, save a free Gemini or Groq key in Settings: it turns your voice into text.",
    too_short: "Keep the keys down while you speak, then let go.",
    silent: "I heard nothing. Is the microphone on, and allowed in Privacy > Microphone?",
    not_heard: "I did not catch that. Hold Ctrl+Space and say it again.",
    voice_failed: "I could not turn your voice into text. Check the voice key in Settings.",
    already_running: "Freefall is already running: the drop and the icon are by the clock.",
    starting_brain: "Starting the brain…",
    installing_brain: "Installing the brain (first time only, 1 to 3 min)…",
    connecting: "Connecting…",
    done: "Done.",
    stopped: "Stopped.",
    stopped_lost: "Stopped: Windows stopped showing me the keyboard and mouse (an administrator window or the lock screen came in front).",
    took_over: "You used the mouse or keyboard, so I stopped.",
    cancelled: "Cancelled.",
    ended_badly: "Ended without finishing: {}",
    mode: "Mode",
    modes: [
        ("Drive", "uses your mouse and keyboard"),
        ("Background", "acts in the app without the mouse"),
        ("Show only", "shows what it would do, without acting"),
    ],
    drive_title: "Freefall: Drive mode",
    drive_body: "In Drive mode Freefall uses your real mouse and keyboard, like a person at the computer.\n\n\
        • To stop it: press Esc twice, or move the mouse.\n\
        • Before anything risky (send, delete, buy) it asks you first.\n\
        • While it works, the AI you picked receives images of your screen.\n\n\
        Allow Drive mode?",
    settings: "Settings…",
    stop: "Stop",
    quit: "Quit",
    settings_title: "Freefall settings",
    ai: "AI",
    model: "Model",
    key: "Key",
    endpoint: "Address",
    key_saved: "key saved in Windows ✓",
    key_missing: "no key yet",
    key_none_needed: "no key needed",
    get_key_at: "Get a key at",
    voice: "Voice",
    voice_auto: "Automatic",
    voice_note: "Turns your speech into text. Gemini and Groq have free keys.",
    voice_uses: "Uses the {} key above.",
    shortcut: "Hold Ctrl+Space anywhere and speak; let go to send. Esc twice stops.",
    allow_drive: "Allow Drive mode (mouse and keyboard)",
    save: "Save",
    cancel: "Cancel",
    other_vendor: "Other (OpenAI-compatible)",
    demo_vendor: "Demo (shows only)",
    no_key: "{} needs a key: open Settings and paste it.",
    no_endpoint: "Type the server's address in Settings.",
    no_model: "Type the model's name in Settings.",
    need_app: "Click the window of the app to act in, then ask again.",
    drive_off: "Drive mode is not allowed yet: allow it in Settings, or pick another mode.",
    no_monitor: "I cannot watch the keyboard for Esc twice here, so I can only show what I would do. Pick “Show only”.",
    no_answer: "The brain did not start the task.",
    busy: "The brain is busy; try again.",
    demo_dry_run: "The Demo model only shows what it would do. Pick a real AI in Settings, or “Show only”.",
    shown_only: "That was only a preview. To let me do it: Mode > Drive, in the icon by the clock.",
    task_timeout: "The task ran out of time.",
    out_of_steps: "I used all the steps I had.",
    not_confirmed: "I could not see on the screen that it worked.",
    key_refused: "The AI refused the key: check it in Settings.",
    ai_busy: "The AI is busy or out of quota; try again in a moment.",
    no_python: "To install the brain I need Python 3.11 or newer (3.12 or 3.13 is best). Install it from python.org/downloads, then ask again.",
    install_failed: "Installing the brain failed: {}. Details in {}",
    brain_incomplete: "The brain is incomplete ({}). Delete the folder {} and ask again.",
    port_busy: "Another program took the brain's port; ask again.",
    need_python: "The brain needs Python 3.11 or newer.",
    brain_stopped: "The brain stopped: {}",
    brain_slow: "The brain did not answer within {} s. See {}",
    brain_unreachable: "Cannot reach the brain: {}",
    brain_lost: "Lost the brain: {}",
    no_brain: "No Freefall brain found. In Settings, point to a Freefall folder with its .venv, or use the full app.",
    folder_no_venv: "The folder {} has no .venv with the brain installed.",
};

pub const PT: Text = Text {
    drop: Words {
        states: [
            "",
            "Ouvindo",
            "Pensando",
            "Trabalhando",
            "Esperando você",
            "Pausado",
            "Erro",
            "Pronto",
        ],
        cancel: "Cancelar",
        now: "Agora",
        in_s: "em {} s",
    },
    hint: "Segure Ctrl+Espaço e fale",
    hint_alt: "Segure Ctrl+Shift+Espaço e fale",
    hint_stop: "Esc duas vezes para a qualquer momento",
    hotkey_taken: "Outro programa usa Ctrl+Espaço, então segure Ctrl+Shift+Espaço para falar comigo.",
    hotkey_none: "Outros programas usam Ctrl+Espaço e Ctrl+Shift+Espaço: feche-os e abra o Freefall de novo.",
    mic_missing: "Não achei um microfone que eu possa usar. Conecte um ou permita em Configurações > Privacidade > Microfone.",
    mic_busy: "Outro app está usando o microfone. Feche-o e tente de novo.",
    mic_failed: "Não consegui usar o microfone ({}).",
    no_voice: "Para falar comigo, salve uma chave grátis do Gemini ou do Groq em Ajustes: ela transforma sua voz em texto.",
    too_short: "Mantenha as teclas apertadas enquanto fala e depois solte.",
    silent: "Não ouvi nada. O microfone está ligado e permitido em Privacidade > Microfone?",
    not_heard: "Não entendi. Segure Ctrl+Espaço e fale de novo.",
    voice_failed: "Não consegui transformar sua voz em texto. Confira a chave da voz em Ajustes.",
    already_running: "O Freefall já está aberto: a gota e o ícone ficam perto do relógio.",
    starting_brain: "Ligando o cérebro…",
    installing_brain: "Instalando o cérebro (só na primeira vez, 1 a 3 min)…",
    connecting: "Conectando…",
    done: "Pronto.",
    stopped: "Parado.",
    stopped_lost: "Parei: o Windows deixou de me mostrar o teclado e o mouse (uma janela de administrador ou a tela de bloqueio ficou na frente).",
    took_over: "Você usou o mouse ou o teclado, então parei.",
    cancelled: "Cancelado.",
    ended_badly: "Terminou sem concluir: {}",
    mode: "Modo",
    modes: [
        ("Dirigir", "usa o seu mouse e teclado"),
        ("Segundo plano", "age no app sem mexer no mouse"),
        ("Só mostrar", "mostra o que faria, sem agir"),
    ],
    drive_title: "Freefall: modo Dirigir",
    drive_body: "No modo Dirigir o Freefall usa o seu mouse e o seu teclado de verdade, como uma pessoa no computador.\n\n\
        • Para parar: aperte Esc duas vezes ou mexa no mouse.\n\
        • Antes de algo arriscado (enviar, apagar, comprar) ele pede confirmação.\n\
        • Enquanto trabalha, a IA escolhida recebe imagens da sua tela.\n\n\
        Permitir o modo Dirigir?",
    settings: "Ajustes…",
    stop: "Parar",
    quit: "Sair",
    settings_title: "Ajustes do Freefall",
    ai: "IA",
    model: "Modelo",
    key: "Chave",
    endpoint: "Endereço",
    key_saved: "chave salva no Windows ✓",
    key_missing: "sem chave ainda",
    key_none_needed: "não precisa de chave",
    get_key_at: "Pegue uma chave em",
    voice: "Voz",
    voice_auto: "Automática",
    voice_note: "Transforma sua fala em texto. Gemini e Groq têm chave grátis.",
    voice_uses: "Usa a chave de {} acima.",
    shortcut: "Segure Ctrl+Espaço em qualquer lugar e fale; solte para enviar. Esc duas vezes para.",
    allow_drive: "Permitir o modo Dirigir (mouse e teclado)",
    save: "Salvar",
    cancel: "Cancelar",
    other_vendor: "Outro (compatível com OpenAI)",
    demo_vendor: "Demonstração (só mostra)",
    no_key: "Falta a chave de {}: abra Ajustes e cole a chave.",
    no_endpoint: "Escreva o endereço do servidor em Ajustes.",
    no_model: "Escreva o nome do modelo em Ajustes.",
    need_app: "Clique na janela do app em que devo agir e peça de novo.",
    drive_off: "O modo Dirigir ainda não foi permitido: permita em Ajustes, ou escolha outro modo.",
    no_monitor: "Não consigo vigiar o teclado (Esc duas vezes) aqui, então só posso mostrar o que faria. Escolha “Só mostrar”.",
    no_answer: "O cérebro não começou a tarefa.",
    busy: "O cérebro está ocupado; tente de novo.",
    demo_dry_run: "O modelo Demonstração só mostra o que faria. Escolha uma IA de verdade em Ajustes, ou “Só mostrar”.",
    shown_only: "Foi só uma prévia. Para eu fazer de verdade: Modo > Dirigir, no ícone perto do relógio.",
    task_timeout: "A tarefa passou do tempo limite.",
    out_of_steps: "Usei todos os passos que tinha.",
    not_confirmed: "Não vi na tela que deu certo.",
    key_refused: "A IA recusou a chave: confira em Ajustes.",
    ai_busy: "A IA está ocupada ou sem cota; tente de novo daqui a pouco.",
    no_python: "Para instalar o cérebro preciso do Python 3.11 ou mais novo (de preferência 3.12 ou 3.13). Instale em python.org/downloads e peça de novo.",
    install_failed: "A instalação do cérebro falhou: {}. Detalhes em {}",
    brain_incomplete: "O cérebro está incompleto ({}). Apague a pasta {} e peça de novo.",
    port_busy: "Outro programa pegou a porta do cérebro; peça de novo.",
    need_python: "O cérebro precisa do Python 3.11 ou mais novo.",
    brain_stopped: "O cérebro parou: {}",
    brain_slow: "O cérebro não respondeu em {} s. Veja {}",
    brain_unreachable: "Não consegui falar com o cérebro: {}",
    brain_lost: "A conexão com o cérebro caiu: {}",
    no_brain: "Não achei o cérebro do Freefall. Em Ajustes, aponte uma pasta do Freefall com .venv, ou use o app completo.",
    folder_no_venv: "A pasta {} não tem um .venv com o cérebro instalado.",
};

/// Portuguese when Windows shows Portuguese (primary language 0x16).
pub fn for_language(lang_id: u16) -> &'static Text {
    if lang_id & 0x3ff == 0x16 { &PT } else { &EN }
}

/// Put `args` where the `{}` marks are, in order.
pub fn fill(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut args = args.iter();
    let mut rest = template;
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        out.push_str(args.next().copied().unwrap_or(""));
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

impl Text {
    pub fn vendor_name(&self, v: &super::settings::Vendor) -> &'static str {
        match v.id {
            "other" => self.other_vendor,
            "demo" => self.demo_vendor,
            _ => v.name,
        }
    }

    /// A brain `error` event in words.
    /// Why it cannot listen, in a few words.
    pub fn mic_error(&self, e: &MicError) -> String {
        match e {
            MicError::Missing => self.mic_missing.to_string(),
            MicError::Busy => self.mic_busy.to_string(),
            MicError::Other(why) => fill(self.mic_failed, &[why]),
        }
    }

    pub fn brain_error(&self, code: &str, message: &str) -> String {
        match code {
            "dry_run_only" => self.demo_dry_run.into(),
            "timeout" => self.task_timeout.into(),
            "max_turns" => self.out_of_steps.into(),
            "unverified" => self.not_confirmed.into(),
            "error" if ["HTTP 401", "HTTP 403"].iter().any(|c| message.contains(c)) => self.key_refused.into(),
            "error"
                if ["HTTP 429", "HTTP 529", "overloaded", "rate_limit"]
                    .iter()
                    .any(|c| message.contains(c)) =>
            {
                self.ai_busy.into()
            }
            "bad_event" => self.busy.into(),
            // The brain says "No speech heard" for silence, and audio_empty
            // for a tap too short to send any sound.
            "audio" if message == "No speech heard" => self.not_heard.into(),
            "audio" => self.voice_failed.into(),
            "audio_empty" => self.not_heard.into(),
            _ => message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_order_and_picks_portuguese() {
        assert_eq!(fill("a {} b {} c", &["1", "2"]), "a 1 b 2 c");
        assert_eq!(fill("{}{}", &["x"]), "x");
        assert_eq!(
            fill(PT.no_key, &["Groq"]),
            "Falta a chave de Groq: abra Ajustes e cole a chave."
        );
        assert_eq!(for_language(0x0416).hint, "Segure Ctrl+Espaço e fale"); // pt-BR
        assert_eq!(for_language(0x0816).drop.states[2], "Pensando"); // pt-PT
        assert_eq!(for_language(0x0409).hint, "Hold Ctrl+Space and speak");
        assert_eq!(PT.brain_error("timeout", "x"), PT.task_timeout);
        assert_eq!(
            PT.brain_error("max_turns", "Task used all its turns before it was done"),
            PT.out_of_steps
        );
        assert_eq!(PT.brain_error("unverified", "x"), PT.not_confirmed);
        let refused = "Task failed: ProviderError: HTTP 401 from api.anthropic.com: invalid x-api-key";
        assert_eq!(PT.brain_error("error", refused), PT.key_refused);
        assert_eq!(
            PT.brain_error("error", "Task failed: ProviderError: Anthropic error: overloaded_error"),
            PT.ai_busy
        );
        assert_eq!(
            PT.brain_error("error", "Task failed: ValueError: x"),
            "Task failed: ValueError: x"
        );
        assert_eq!(
            PT.brain_error("audio", "Cannot transcribe or start task"),
            PT.voice_failed
        );
        assert_eq!(PT.brain_error("audio_empty", "Heard nothing"), PT.not_heard);
        assert_eq!(PT.brain_error("audio", "No speech heard"), PT.not_heard);
        assert_eq!(PT.brain_error("instant", "it did not run"), "it did not run");
        assert!(PT.drop.in_s.contains("{}") && EN.drop.in_s.contains("{}"));
        assert_eq!(PT.mic_error(&MicError::Busy), PT.mic_busy);
        assert_eq!(
            EN.mic_error(&MicError::Other("waveInStart: error 7".into())),
            "I cannot use the microphone (waveInStart: error 7)."
        );
    }
}
