"""The planner prompt for Linux and Windows clients: their OS's words, and
only the commands those clients can do (they act through accessibility,
without the pointer)."""
import pytest

from freefall.brain.prompt import GUIDE_PROMPT, POINT_PROMPT, SYSTEM_PROMPT, platform_of, system_prompt
from freefall.commands import NORM1000, PIXELS, parse_all


def test_the_client_name_says_the_platform():
    assert platform_of("freefall-linux/0.1") == "linux"
    assert platform_of(" Freefall-Linux /2.0") == "linux"
    assert platform_of("freefall-windows/0.1") == "windows"
    assert platform_of("Freefall-Windows") == "windows"
    for other in ("Freefall.app/0.2", "freefall-linuxish/1", "freefall-windows-x/1", "", None, 7):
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
@pytest.mark.parametrize("platform, os_name", [("linux", "Linux"), ("windows", "Windows")])
def test_the_accessibility_prompts_offer_only_what_the_client_does(space, platform, os_name):
    prompt = system_prompt(space, pointer=True, elements=True, platform=platform)
    assert f"operates a {os_name} computer" in prompt
    for other in ("macOS", "Mac", "cmd", "Spotlight", "option", "Linux" if platform == "windows" else "Windows"):
        assert other not in prompt
    # Refused by these clients: never offered.
    for refused in ("\nmove X Y", "\ndouble X Y", "\ndrag X1", "\nscroll X Y", "\nhold ", "[left|right|middle]",
                    "\\n for newline", "right click, drag or scroll"):
        assert refused not in prompt
    for offered in ("\nclick X Y ", '\ntype "text"', "\npress return ", "\ninspect X Y W H", "\nwait MS",
                    '\ndone "summary"', "\npress #N", '\ntype #N "text"', '\npoint "Click'):
        assert offered in prompt
    assert ("0-1000 grid" in prompt) == (space == NORM1000)


def test_the_windows_prompt_is_the_linux_one_in_windows_words():
    linux = system_prompt(pointer=True, elements=True, platform="linux")
    windows = system_prompt(pointer=True, elements=True, platform="windows")
    assert "ribbon" in windows and "header bar" not in windows
    assert len(windows.splitlines()) == len(linux.splitlines())
    assert system_prompt(platform="unknown") == system_prompt()


def test_the_linux_examples_parse():
    lines = parse_all('click 10 20\ntype "hello"\npress return\nwait 300\ndone "ok"\n', width=100, height=100)
    assert [c.verb for c in lines] == ["click", "type", "press", "wait", "done"]


@pytest.mark.parametrize("platform", ["linux", "windows"])
def test_the_guide_prompt_says_computer(platform):
    guide = system_prompt(guide=True, elements=True, platform=platform)
    assert "on their computer" in guide and "Mac" not in guide
    assert guide.replace("on their computer", "on their Mac") == system_prompt(guide=True, elements=True)


@pytest.mark.parametrize("space", [PIXELS, NORM1000])
def test_windows_bound_to_no_app_drives_the_pointer_and_keys_and_opens_by_name(space):
    prompt = system_prompt(space, platform="windows", whole_screen=True)
    assert "operates a Windows computer" in prompt
    for offered in ("\nmove X Y", "\ndouble X Y", "\ndrag X1", "\nscroll X Y", "\nhold KEY", '\nopen "name"',
                    "press ctrl+l", "Never press win+l", "alt+tab"):
        assert offered in prompt
    # No Mac words, no Mac keys, and nothing the client cannot do.
    for absent in ("macOS", "Mac", "Spotlight", "cmd+", "\\n for newline", "hold mouse", "menu bar (in drive"):
        assert absent not in prompt
    # Text is pasted whole, new lines included: Enter is for submitting.
    assert "all at once; \\n for a new line; press enter to submit" in prompt
    assert ("0-1000 grid" in prompt) == (space == NORM1000)
    # The examples it gives are lines the parser takes.
    lines = parse_all(
        'open "WhatsApp"\nopen "youtube.com"\nopen "https://www.youtube.com/results?search_query=lofi"\n'
        "press ctrl+l\npress enter\npress ctrl+shift+t\npress win\n",
        width=100, height=100,
    )
    assert [c.verb for c in lines] == ["open"] * 3 + ["press"] * 4
    # Bound to one app (background), it stays the accessibility prompt; the
    # other platforms never get it.
    assert system_prompt(space, platform="windows") == system_prompt(space, platform="windows", whole_screen=False)
    assert '\nopen "name"' not in system_prompt(space, platform="windows")
    assert system_prompt(space, platform="linux", whole_screen=True) == system_prompt(space, platform="linux")
    assert system_prompt(space, whole_screen=True) == system_prompt(space)


@pytest.mark.parametrize("platform", [None, "linux", "windows"])
@pytest.mark.parametrize("whole_screen", [False, True])
def test_long_text_is_typed_in_parts_that_fit_a_reply(platform, whole_screen):
    prompt = system_prompt(PIXELS, platform=platform, whole_screen=whole_screen)
    assert "in parts of at most 1000 characters, one type line per turn" in prompt
