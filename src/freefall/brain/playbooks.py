"""Recipes for requests a model, left to itself, does too little of.

"Otimiza meu computador" was one step (temporary files), then done. A
playbook names the whole job on one platform: which pages to open, what is
safe to change, what to leave alone and what to tell the user. It goes into
the planner's context, every turn, for the requests it matches. It is worded
as a condition ("only if the user asks to..."), so a request that matches by
accident ("otimiza esse texto") loses nothing.
"""

from __future__ import annotations

import re

# Speeding up the computer: words that say so on their own, or a cleanup or
# slowness word with the machine named ("o pc tá pesado"). Portuguese and
# English.
_SPEED = re.compile(
    r"otimiz|aceler|optimi[sz]|speed\s*(?:\w+\s+){0,2}up|tune[\s-]?up|mais\s+r[aá]pid|\blent[oa]s?\b|"
    r"devagar|travand|travad[oa]|desempenho|performance|\bslow",
    re.I,
)
_CLEAN = re.compile(r"limp|faxina|clean|\bpesad[oa]\b|carro[cç]a|\blag(?:ad[oa]|ando|gy)?\b|sluggish", re.I)
_MACHINE = re.compile(r"\b(pc|computador|windows|notebook|m[aá]quina|sistema|laptop|computer|machine|desktop)\b", re.I)

WINDOWS_SPEED_UP = """\
Playbook, only if the user asks to speed up, optimize or clean up this computer. Do the whole job, not one step: write a task add line for each step below, in the user's language, then work through them in order, a few commands per turn, with task done after each. Skip a step that does not apply, and say why.
1. Temporary files: open "ms-settings:storagesense", click Temporary files, wait for the sizes, tick Temporary files, Thumbnails, Delivery Optimization Files, DirectX Shader Cache and Windows Update Cleanup (never Downloads or the Recycle Bin unless asked), click Remove files and confirm. Note the space freed.
2. Storage Sense: open "ms-settings:storagepolicies" and turn Storage Sense on, so temporary files are cleaned up on their own.
3. Startup apps: open "ms-settings:startupapps", sort by startup impact, and turn off the apps with high or medium impact that are not security, drivers, audio, input devices or cloud sync (antivirus, Realtek, NVIDIA, AMD, Intel, touchpad, OneDrive). Note each one you turn off.
4. Power and effects: open "ms-settings:powersleep" and set Power mode to Best performance (on a laptop, tell the user it uses more battery); open "ms-settings:easeofaccess-visualeffects" and turn off Transparency effects and Animation effects.
5. Updates: open "ms-settings:windowsupdate" and click Check for updates. Let downloads run; never restart the computer.
6. What is heavy now: press ctrl+shift+esc, sort Processes by Memory and then by CPU, note the top apps, end nothing, and close Task Manager.
Labels show in the language of Windows; in Portuguese: Arquivos temporários, Remover arquivos, Sensor de Armazenamento, Aplicativos de inicialização, Modo de energia, Melhor desempenho, Efeitos de transparência, Efeitos de animação, Verificar se há atualizações, Gerenciador de Tarefas.
At the end, say in two or three sentences, in the user's language, what you did (space freed, apps turned off, settings changed), what you found (heavy apps, little free disk), and what you could do next with their OK, such as uninstalling an app they do not use. Then done."""


def for_request(text: str, platform: str) -> str | None:
    """The playbook for a request on `platform`, or None."""
    if platform != "windows":
        return None
    if _SPEED.search(text) or (_CLEAN.search(text) and _MACHINE.search(text)):
        return WINDOWS_SPEED_UP
    return None
