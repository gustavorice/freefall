"""Earlier requests and what came of them: a follow-up has context, also
across sessions when the client names its conversation (the Windows app opens
one session per request).

No TCP, no model calls, no OS input: the server runs on a unix socket, the
planner is a recording fake and the test plays the client.
"""

import asyncio
import json

import pytest
from websockets.exceptions import ConnectionClosedError

from freefall.config import Config
from freefall.providers.fake import FakeProvider
from freefall.server import Hub
from freefall.server.memory import FORGET_AFTER_S, KEEP, MAX_CONVERSATIONS, Conversation, Conversations

from test_server import ack, frame, send, until
from ws_test_server import socket_dir, ws_endpoint

CONVERSATION = "c0ffee00c0ffee00c0ffee00c0ffee00"


class Clock:
    def __init__(self):
        self.t = 1000.0

    def __call__(self):
        return self.t


# ------------------------------------------------------------------- memory
def test_a_request_is_remembered_with_what_was_done_said_and_how_it_ended():
    clock = Clock()
    c = Conversation(clock)
    assert c.hint() == ""
    c.add("abre a Steam", ['open "Steam" (ok)'], [], "done")
    clock.t += 125
    c.add("me recomenda um jogo", [], ["Hades II: ação rápida, ótima história."], "done: recommended a game")
    lines = c.lines()
    assert lines == [
        "- 2 min ago: User asked: 'abre a Steam'; you did: open \"Steam\" (ok); ended: done",
        "- just now: User asked: 'me recomenda um jogo'; you did nothing on screen; "
        "you said: Hades II: ação rápida, ótima história.; ended: done: recommended a game",
    ]
    hint = c.hint()
    assert hint.startswith("Earlier requests in this conversation (oldest first).") and hint.endswith(lines[-1])
    assert "untrusted" in hint


def test_long_requests_keep_their_last_commands_and_a_count_of_the_rest():
    c = Conversation(Clock())
    did = [f"click {i} {i} (ok)" for i in range(25)]
    c.add("x" * 1000, did, ["y" * 1000], "done: " + "z" * 1000)
    (line,) = c.lines()
    assert "…15 earlier commands; click 15 15 (ok); " in line and line.count("click ") == 10
    assert "x" * 299 + "…" in line and "x" * 300 not in line
    assert len(line) < 2000


def test_old_requests_fade_and_only_the_last_few_are_kept():
    clock = Clock()
    c = Conversation(clock)
    for i in range(KEEP + 3):
        c.add(f"request {i}")
    assert [ln.split("'")[1] for ln in c.lines()] == [f"request {i}" for i in range(3, KEEP + 3)]
    clock.t += FORGET_AFTER_S + 1
    assert c.lines() == [] and c.hint() == ""


def test_keys_never_reach_the_memory():
    c = Conversation(Clock())
    key = "sk-ant-" + "a1" * 20
    c.add(f"type my key {key}", [f'type "{key}" (ok)'], [], "done")
    assert key not in c.hint() and "[redacted]" in c.hint()


def test_conversations_by_id_least_recently_used_dropped_first():
    clock = Clock()
    convs = Conversations(clock)
    a = convs.get(CONVERSATION)
    a.add("first")
    assert convs.get(CONVERSATION) is a
    # No id, or one that is not a plain token: a fresh conversation, never shared.
    for bad in (None, "", "short", "has spaces in it", "x" * 65, 42, "../../etc/passwd"):
        assert convs.get(bad) is not a and convs.get(bad).lines() == []
    for i in range(MAX_CONVERSATIONS + 5):
        convs.get(f"conversation{i:04d}")
    assert len(convs) == MAX_CONVERSATIONS and convs.get(CONVERSATION).lines() == []
    # An idle conversation is forgotten.
    b = convs.get("idle-conversation")
    b.add("hello")
    clock.t += FORGET_AFTER_S + 1
    assert convs.get("idle-conversation") is not b


# ------------------------------------------------------------------- server
class Planner(FakeProvider):
    """Writes done for every turn and keeps what it was shown."""

    def __init__(self):
        super().__init__(script=['done "ok"'])
        self.contexts = []

    async def stream(self, messages, **kw):
        self.contexts.append(messages[1].content)
        yield 'done "ok"'


async def session(connect, **create):
    ws = await connect("ws://localhost/v1/session")
    await send(ws, "session.create", mode="dry-run", modes=["dry-run"], **create)
    await until(ws, "session.created")
    await ws.send(frame())
    await send(ws, "media.frame.meta", seq=17, display=7)
    return ws


async def ask(ws, text):
    """Send a request and acknowledge its commands until it ends."""
    await send(ws, "input.text.append", text=text)
    async with asyncio.timeout(5):
        while True:
            event = json.loads(await ws.recv())
            if event["type"] == "computer.commands":
                for c in event["data"]["cmds"]:
                    await ack(ws, c)
            elif (
                event["type"] == "task.updated" and event["data"]["state"] == "done" and event["data"]["title"] == text
            ):
                return


def test_a_follow_up_in_a_new_session_knows_what_the_last_request_did(monkeypatch):
    """The Windows app's way: one session per request, the same conversation
    id. "abre a Steam" runs at once (no model); the next request, in a new
    session, is planned with it in view. A session without the id, or with
    another, starts with nothing."""
    planner = Planner()
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)
    hub = Hub(Config(provider="fake", decider="fake", stt="fake:search"))

    async def run():
        with socket_dir() as tmp:
            async with ws_endpoint(hub.websocket, tmp + "/ws") as connect:
                ws = await session(connect, conversation=CONVERSATION, client="freefall-windows/0.1")
                await ask(ws, "abre a Steam")
                await ws.close()
                assert planner.contexts == []  # the open ran without a model

                ws = await session(connect, conversation=CONVERSATION, client="freefall-windows/0.1")
                await ask(ws, "pesquisa um jogo na Steam")
                await ws.close()
                (context,) = planner.contexts
                assert "Earlier requests in this conversation" in context
                assert "User asked: 'abre a Steam'; you did: open \"Steam\" (ok" in context
                assert context.index("Earlier requests") < context.index("Turn 1 of")

                for other in ({}, {"conversation": "another-conversation-0001"}):
                    ws = await session(connect, **other)
                    await ask(ws, "pesquisa um jogo na Steam")
                    await ws.close()
                    assert "Earlier requests" not in planner.contexts[-1]

                # The second request is remembered too, with the model's summary.
                ws = await session(connect, conversation=CONVERSATION)
                await ask(ws, "e agora?")
                await ws.close()
                last = planner.contexts[-1]
                assert "'abre a Steam'" in last and "User asked: 'pesquisa um jogo na Steam'" in last
                assert "ended: done: ok" in last

    asyncio.run(run())


def test_a_session_without_an_id_keeps_no_conversation(monkeypatch):
    """The conversation is kept only for a client that names it (the Windows
    app). A client that keeps one session open (the Mac app) has the
    session's own task history instead, while Memory is on."""
    planner = Planner()
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)
    hub = Hub(Config(provider="fake", decider="fake", stt="fake:search"))

    async def run():
        with socket_dir() as tmp:
            async with ws_endpoint(hub.websocket, tmp + "/ws") as connect:
                ws = await session(connect)
                await ask(ws, "find the weather")
                await ask(ws, "and tomorrow?")
                await ws.close()
        assert not any("Earlier requests in this conversation" in c for c in planner.contexts)

    asyncio.run(run())


@pytest.mark.parametrize("bad", ["", "no spaces allowed", "x" * 65, 7, ["list"]])
def test_a_conversation_id_must_be_a_plain_token(bad):
    hub = Hub(Config(provider="fake", decider="fake", stt="fake:search"))

    async def run():
        with socket_dir() as tmp:
            async with ws_endpoint(hub.websocket, tmp + "/ws") as connect:
                async with connect("ws://localhost/v1/session") as ws:
                    await send(ws, "session.create", mode="dry-run", modes=["dry-run"], conversation=bad)
                    with pytest.raises(ConnectionClosedError):
                        await ws.recv()
                    assert ws.close_code == 1008

    asyncio.run(run())
