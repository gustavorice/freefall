"""The planner prompt for Linux clients: Linux words, and only the commands
the Linux client can do (it acts through accessibility, without the pointer)."""
import pytest

from freefall.brain.prompt import GUIDE_PROMPT, POINT_PROMPT, SYSTEM_PROMPT, platform_of, system_prompt
from freefall.commands import NORM1000, PIXELS, parse_all


def test_the_client_name_says_the_platform():
    assert platform_of("freefall-linux/0.1") == "linux"
    assert platform_of(" Freefall-Linux /2.0") == "linux"
    for other in ("Freefall.app/0.2", "freefall-windows/0.1", "freefall-linuxish/1", "", None, 7):
        assert platform_of(other) == "macos"


@pytest.mark.parametrize("space", [PIXELS, NORM1000])
@pytest.mark.parametrize("pointer", [False, True])
@pytest.mark.parametrize("elements", [False, True])
def test_the_macos_prompt_is_unchanged(space, pointer, elements):
    assert system_prompt(space, pointer=pointer, elements=elements, platform="macos") == system_prompt(
        space, pointer=pointer, elements=elements
    )
    assert system_prompt().startswith(SYSTEM_PROMPT) and system_prompt(guide=True).startswith(GUIDE_PROMPT)
    assert system_prompt(pointer=True).endswith(POINT_PROMPT)


@pytest.mark.parametrize("space", [PIXELS, NORM1000])
def test_the_linux_prompt_offers_only_what_the_client_does(space):
    linux = system_prompt(space, pointer=True, elements=True, platform="linux")
    assert "operates a Linux computer" in linux
    for mac in ("macOS", "Mac", "cmd", "Spotlight", "option"):
        assert mac not in linux
    # Refused by the Linux client: never offered.
    for refused in ("\nmove X Y", "\ndouble X Y", "\ndrag X1", "\nscroll X Y", "\nhold ", "[left|right|middle]",
                    "\\n for newline", "right click, drag or scroll"):
        assert refused not in linux
    for offered in ("\nclick X Y ", '\ntype "text"', "\npress return ", "\ninspect X Y W H", "\nwait MS",
                    '\ndone "summary"', "\npress #N", '\ntype #N "text"', '\npoint "Click'):
        assert offered in linux
    assert ("0-1000 grid" in linux) == (space == NORM1000)


def test_the_linux_examples_parse():
    lines = parse_all('click 10 20\ntype "hello"\npress return\nwait 300\ndone "ok"\n', width=100, height=100)
    assert [c.verb for c in lines] == ["click", "type", "press", "wait", "done"]


def test_the_linux_guide_prompt_says_computer():
    guide = system_prompt(guide=True, elements=True, platform="linux")
    assert "on their computer" in guide and "Mac" not in guide
    assert guide.replace("on their computer", "on their Mac") == system_prompt(guide=True, elements=True)
