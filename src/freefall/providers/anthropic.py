"""Anthropic Messages API (streaming SSE) over httpx."""

from __future__ import annotations

import re
from typing import AsyncIterator, Sequence

from ._http import sse_json
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

API_VERSION = "2023-06-01"
# Claude 5 models reason before they answer unless told otherwise, and that
# reasoning counts toward max_tokens ahead of the visible reply: this much
# more keeps the reply whole.
THINKING_ROOM = 1536
# At an effort above "low" (a request's first, planning turn) the reasoning
# runs longer. max_tokens is a ceiling, not a charge.
PLANNING_ROOM = 4096


def _claude(model: str) -> tuple[str, int, int] | None:
    m = re.fullmatch(r"claude-(haiku|sonnet|opus|fable|mythos)-(\d+)(?:-(\d+))?", model)
    return (m.group(1), int(m.group(2)), int(m.group(3) or 0)) if m else None


def thinks_by_default(model: str) -> bool:
    c = _claude(model)
    return c is not None and c[1] >= 5


def default_effort(model: str) -> str | None:
    """Lowest-latency effort for a control loop, on the models that take
    `output_config.effort` (Claude 5, Opus 4.5 to 4.8, Sonnet 4.6): less
    reasoning before each step. Earlier models reject the field."""
    c = _claude(model)
    if c is None:
        return None
    family, major, minor = c
    if major >= 5 or (major == 4 and (family == "opus" and minor >= 5 or family == "sonnet" and minor >= 6)):
        return "low"
    return None


def build_payload(
    model: str, messages: list[Message], images: Sequence[Frame], max_tokens: int, effort: str | None = None
) -> dict:
    """`effort` replaces the default effort on the models that take one."""
    system = "\n\n".join(m.content for m in messages if m.role == "system")
    convo: list[dict] = []
    for m in messages:
        if m.role == "system":
            continue
        convo.append({"role": m.role, "content": [{"type": "text", "text": m.content}]})
    if images:
        if not convo or convo[-1]["role"] != "user":
            convo.append({"role": "user", "content": []})
        blocks = [
            {"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.b64()}} for f in images
        ]
        # Images before the text of the last user turn, as Anthropic recommends.
        convo[-1]["content"] = blocks + convo[-1]["content"]
    effort = (effort or default_effort(model)) if default_effort(model) else None
    if thinks_by_default(model):
        max_tokens += THINKING_ROOM if effort in (None, "low") else PLANNING_ROOM
    payload = {"model": model, "max_tokens": max_tokens, "messages": convo, "stream": True}
    if system:
        payload["system"] = system
    if effort:
        payload["output_config"] = {"effort": effort}
    return payload


class AnthropicProvider:
    supports_images = True
    supports_audio_in = False
    takes_effort = True  # stream(effort=...): the brain asks for more on a planning turn

    def __init__(self, model: str, api_key: str | None, base_url: str):
        self.model = model
        self.name = f"anthropic:{model}"
        self._key = api_key
        self.base_url = base_url
        self.timing = StreamTiming()

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
        effort: str | None = None,
    ) -> AsyncIterator[str]:
        if not self._key:
            raise ProviderError("no Anthropic API key (set ANTHROPIC_API_KEY)")
        self.timing = StreamTiming()
        headers = {"x-api-key": self._key, "anthropic-version": API_VERSION, "content-type": "application/json"}
        payload = build_payload(self.model, messages, images, max_tokens, effort)
        async for ev in sse_json(
            f"{self.base_url}/messages",
            headers=headers,
            payload=payload,
            timing=self.timing,
            base_url=self.base_url,
            model_spec=self.name,
        ):
            kind = ev.get("type")
            if kind == "content_block_delta":
                delta = ev.get("delta")
                if not isinstance(delta, dict):
                    raise ProviderError("Anthropic sent an invalid content block delta")
                if delta.get("type") != "text_delta":
                    continue
                text = delta.get("text")
                if not isinstance(text, str):
                    raise ProviderError("Anthropic sent an invalid content block delta")
                if text:
                    self.timing.mark_token()
                    yield text
            elif kind == "message_start":
                usage = ev.get("message", {}).get("usage", {})
                self.timing.input_tokens = usage.get("input_tokens")
            elif kind == "message_delta":
                self.timing.output_tokens = ev.get("usage", {}).get("output_tokens")
                delta = ev.get("delta") or {}
                if delta.get("stop_reason") == "refusal":
                    raise ProviderError("Claude declined this step (refusal); try rewording the task or another model")
                if delta.get("stop_reason") == "max_tokens":
                    self.timing.truncated = True
            elif kind == "error":
                raise ProviderError(f"Anthropic error: {ev.get('error', {}).get('type', 'unknown')}")
            elif kind == "message_stop":
                self.timing.mark_done()
                return
        raise ProviderError("Anthropic stream ended before message_stop")


def create(model: str, config) -> AnthropicProvider:
    return AnthropicProvider(model, config.api_key("anthropic"), config.base_url("anthropic"))
