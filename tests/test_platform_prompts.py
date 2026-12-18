"""The planner prompts of the Windows app (capability `open`): bound to no
app (drive mode and its dry-run preview) it drives the real pointer and
keyboard and opens apps, sites and folders by name; bound to one app
(background mode) it acts through UI Automation only. Every other client
keeps its platform's prompt (test_platform.py)."""

import pytest

from freefall.brain.prompt import system_prompt
from freefall.commands import NORM1000, PIXELS, parse_all


@pytest.mark.parametrize("space", [PIXELS, NORM1000])
def test_windows_bound_to_no_app_drives_the_pointer_and_keys_and_opens_by_name(space):
    prompt = system_prompt(space, platform="windows", opener=True, whole_screen=True)
    assert "operates a Windows computer" in prompt
    for offered in (
        "\nmove X Y",
        "\ndouble X Y",
        "\ndrag X1",
        "\nscroll X Y",
        "\nhold KEY",
        '\nopen "name"',
        "press ctrl+l",
        "Never press win+l",
        "alt+tab",
        "ms-settings:storagesense",
    ):
        assert offered in prompt, offered
    for absent in ("macOS", "Spotlight", "cmd+", "\\n for newline"):
        assert absent not in prompt, absent
    # Text is pasted whole, new lines included: Enter is for submitting.
    assert "all at once; \\n for a new line; press enter to submit" in prompt
    assert ("0-1000 grid" in prompt) == (space == NORM1000)
    # The examples it gives are lines the parser takes.
    lines = parse_all(
        'open "WhatsApp"\nopen "youtube.com"\nopen "https://www.youtube.com/results?search_query=lofi"\n'
        'open "ms-settings:startupapps"\npress ctrl+l\npress enter\npress ctrl+shift+t\npress win\n',
        width=100,
        height=100,
    )
    assert [c.verb for c in lines] == ["open"] * 4 + ["press"] * 4


@pytest.mark.parametrize("space", [PIXELS, NORM1000])
def test_windows_bound_to_one_app_offers_only_what_ui_automation_does(space):
    prompt = system_prompt(space, pointer=True, elements=True, platform="windows", opener=True)
    assert "operates a Windows computer" in prompt
    # Refused by UI Automation input: never offered.
    for refused in (
        "\nmove X Y",
        "\ndouble X Y",
        "\ndrag X1",
        "\nscroll X Y",
        "\nhold ",
        "[left|right|middle]",
        "\\n for newline",
        '\nopen "name"',
    ):
        assert refused not in prompt, refused
    for offered in ("\nclick X Y ", '\ntype "text"', "\npress return ", "\nwait MS", '\ndone "summary"'):
        assert offered in prompt, offered
    assert ("0-1000 grid" in prompt) == (space == NORM1000)


def test_clients_that_do_not_open_by_name_keep_the_platform_prompts():
    for platform in (None, "macos", "linux", "windows"):
        plain = system_prompt(platform=platform)
        assert system_prompt(platform=platform, whole_screen=True) == plain
        if platform in ("macos", "linux"):
            assert system_prompt(platform=platform, opener=True, whole_screen=True) == plain
    windows = system_prompt(platform="windows")
    assert '\nopen "name"' not in windows and "\nscroll X Y" in windows


@pytest.mark.parametrize("platform", [None, "linux", "windows"])
@pytest.mark.parametrize("opener, whole_screen", [(False, False), (True, False), (True, True)])
def test_long_text_is_typed_in_parts_that_fit_a_reply(platform, opener, whole_screen):
    prompt = system_prompt(PIXELS, platform=platform, opener=opener, whole_screen=whole_screen)
    assert "in parts of at most 1000 characters, one type line per turn" in prompt
    assert "Understand the request:" in prompt


def test_a_windows_settings_page_opens_and_nothing_else_is_added():
    from freefall import instant
    from freefall.commands import Command, Rejected, parse_line, quote

    for page in ("ms-settings:storagesense", "MS-SETTINGS:startupapps", "ms-settings:"):
        cmd = parse_line("open " + quote(page))
        assert isinstance(cmd, Command) and cmd.args["text"] == page
        assert instant.plan(instant.match("open " + page), 640, 400) == ["open " + quote(page)]
    # A page name only: a query, arguments or a path are refused like any other scheme.
    for bad in ("ms-settings:display?x=1", "ms-settings:a&b", "ms-settings:../x", "ms-settings:a b", "ms-setting:x"):
        assert isinstance(parse_line("open " + quote(bad)), Rejected), bad
