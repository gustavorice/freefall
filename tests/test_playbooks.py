import asyncio

import pytest

from freefall.brain import playbooks
from freefall.providers.fake import FakeProvider

from brain_host import as_brain_host
from test_server import ack, client, send, until


@pytest.mark.parametrize(
    "text",
    [
        "otimiza meu computador",
        "Otimizar o PC",
        "meu notebook tá muito lento",
        "deixa o pc mais rápido",
        "limpa o windows",
        "faz uma faxina no computador",
        "o computador está travando",
        "melhora o desempenho",
        "speed up my computer",
        "optimise this laptop",
        "clean up my PC",
        "my machine is slow",
        "meu pc tá muito pesado",
        "esse notebook tá uma carroça",
        "o computador tá lagando",
    ],
)
def test_a_request_to_speed_up_the_computer_gets_the_whole_job(text):
    playbook = playbooks.for_request(text, "windows")
    assert playbook and "task add line for each step" in playbook
    for page in (
        "storagesense",
        "storagepolicies",
        "startupapps",
        "powersleep",
        "easeofaccess-visualeffects",
        "windowsupdate",
    ):
        assert f'"ms-settings:{page}"' in playbook
    assert "never Downloads or the Recycle Bin" in playbook and "never restart" in playbook


@pytest.mark.parametrize(
    "text",
    [
        "abre o YouTube",
        "pesquisa um jogo na Steam",
        "limpa a conversa",
        "me recomenda um jogo",
        "escreve oi no bloco de notas",
        "esse arquivo é pesado demais pro email",
    ],
)
def test_other_requests_get_no_playbook(text):
    assert playbooks.for_request(text, "windows") is None


def test_the_playbook_is_written_for_windows_only():
    assert playbooks.for_request("otimiza meu computador", "macos") is None
    assert playbooks.for_request("otimiza meu computador", "linux") is None


@pytest.mark.parametrize("platform, gets", [("windows", True), ("macos", False)])
def test_the_planner_sees_the_playbook_on_windows(monkeypatch, platform, gets):
    as_brain_host(monkeypatch, platform)
    seen = []

    class Planner(FakeProvider):
        async def stream(self, messages, **kw):
            seen.append(messages[1].content)
            yield 'done "ok"'

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())

    async def run():
        async with client(platform=platform) as (ws, _):
            for text in ("otimiza meu computador", "me recomenda um jogo"):
                await send(ws, "input.text.append", text=text)
                await ack(ws, (await until(ws, "computer.commands"))["cmds"][0])
                await until(ws, "task.updated", state="done", title=text)

    asyncio.run(run())
    assert len(seen) == 2
    assert ("Playbook, only if the user asks to speed up" in seen[0]) == gets
    assert "Playbook" not in seen[1]
