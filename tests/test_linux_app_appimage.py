"""The Linux app's AppImage (clients/linux-app/packaging). AppRun starts the
app and nothing else (the app starts its brain itself). Without the host's
libpipewire it says in a box what to install, in the app's language, and
starts nothing. Fakes stand in for the app, the Python and the box."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

from freefall.cli import interpreter_line

ROOT = Path(__file__).resolve().parents[1]
PACKAGING = ROOT / "clients/linux-app/packaging"

posix_only = pytest.mark.skipif(sys.platform == "win32", reason="AppRun is a POSIX shell script")

# The fake python: the library check passes only when TEST_PIPEWIRE is set.
PYTHON = """#!/bin/sh
case "$*" in
  *ctypes*) [ -n "${TEST_PIPEWIRE:-}" ] ;;
  *) exit 1 ;;
esac
"""
# The fake app records its arguments; the fake box records its text.
APP = '#!/bin/sh\nprintf "%s\\n" "$@" > "$TEST_DIR/app.started"\n'
ZENITY = '#!/bin/sh\nprintf "%s\\n" "$@" > "$TEST_DIR/box.shown"\n'


@pytest.fixture
def appdir(tmp_path):
    (tmp_path / "AppRun").write_text((PACKAGING / "AppRun").read_text())
    (tmp_path / "AppRun").chmod(0o755)
    for name, text in (
        ("python/bin/python3", PYTHON),
        ("usr/bin/freefall-linux-app", APP),
        ("fakebin/zenity", ZENITY),
    ):
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)
    marker = tmp_path / "usr/share/freefall/needs-libpipewire"
    marker.parent.mkdir(parents=True)
    marker.touch()
    return tmp_path


def run(appdir, *args, os_release="", pipewire=False, lang="C"):
    release = appdir / "os-release"
    release.write_text(os_release)
    env = {k: v for k, v in os.environ.items() if k not in ("TEST_PIPEWIRE", "LC_ALL", "LC_MESSAGES", "LANG")}
    env.update(
        TEST_DIR=str(appdir),
        FREEFALL_OS_RELEASE=str(release),
        LANG=lang,
        # The fake box comes first, so no real one ever shows.
        PATH=f"{appdir / 'fakebin'}{os.pathsep}{env.get('PATH', '')}",
    )
    if pipewire:
        env["TEST_PIPEWIRE"] = "1"
    return subprocess.run([appdir / "AppRun", *args], env=env, capture_output=True, text=True, timeout=20)


@posix_only
@pytest.mark.parametrize(
    "os_release, command",
    [
        ("ID=ubuntu\nID_LIKE=debian\n", "Install it with: sudo apt install libpipewire-0.3-0t64"),
        ("ID=fedora\n", "Install it with: sudo dnf install pipewire-libs"),
        ("ID=endeavouros\nID_LIKE=arch\n", "Install it with: sudo pacman -S libpipewire"),
        ("ID=nixos\n", "Install your distribution's PipeWire library package (it provides libpipewire-0.3.so.0)."),
    ],
)
def test_missing_libpipewire_says_what_to_install_in_a_box_and_starts_nothing(appdir, os_release, command):
    done = run(appdir, os_release=os_release)
    assert done.returncode == 1
    assert "needs PipeWire's library (libpipewire-0.3.so.0)" in done.stderr
    assert command in done.stderr
    box = (appdir / "box.shown").read_text()
    assert "--error" in box and command in box
    assert not (appdir / "app.started").exists()


@posix_only
def test_the_box_speaks_portuguese_where_the_app_does(appdir):
    done = run(appdir, os_release="ID=ubuntu\nID_LIKE=debian\n", lang="pt_BR.UTF-8")
    assert done.returncode == 1
    box = (appdir / "box.shown").read_text()
    assert "precisa da biblioteca do PipeWire" in box
    assert "Instale com: sudo apt install libpipewire-0.3-0t64" in box
    unknown = run(appdir, os_release="ID=nixos\n", lang="pt_BR.UTF-8")
    assert unknown.returncode == 1 and "Instale o pacote" in (appdir / "box.shown").read_text()


@posix_only
def test_with_libpipewire_the_app_starts_with_its_arguments(appdir):
    done = run(appdir, "--some-flag", "two words", pipewire=True)
    assert done.returncode == 0, done.stderr
    assert (appdir / "app.started").read_text() == "--some-flag\ntwo words\n"
    assert not (appdir / "box.shown").exists()


@posix_only
def test_an_app_built_without_pipewire_is_not_checked(appdir):
    (appdir / "usr/share/freefall/needs-libpipewire").unlink()
    done = run(appdir)
    assert done.returncode == 0 and (appdir / "app.started").exists()


def test_the_build_marks_a_pipewire_app_and_checks_for_build_paths():
    script = (PACKAGING / "build-appimage.sh").read_text()
    assert 'usr/share/freefall/needs-libpipewire"' in script
    assert "--remap-path-prefix=$ROOT=/freefall" in script
    assert 'grep -rlF --binary-files=text -e "${HOME%/}/" -e "$ROOT"' in script
    # The same pinned downloads as the Linux client's AppImage.
    client = (ROOT / "clients/linux/packaging/build-appimage.sh").read_text()
    for pin in ("PYTHON=", "TOOL=", "RUNTIME="):
        line = next(x for x in script.splitlines() if x.startswith(pin))
        assert line in client.splitlines()


def test_the_desktop_entry_needs_no_terminal():
    entry = (PACKAGING / "freefall.desktop").read_text().splitlines()
    assert "Terminal=false" in entry and "Icon=freefall" in entry and "Exec=freefall" in entry


@pytest.mark.parametrize("binary", ["freefall-linux", "freefall-linux-app"])
def test_the_brain_names_the_python_of_either_appimage(tmp_path, binary):
    python = tmp_path / "python"
    python.mkdir()
    (tmp_path / "AppRun").write_text("#!/bin/sh\n")
    (tmp_path / "usr/bin").mkdir(parents=True)
    (tmp_path / "usr/bin" / binary).write_text("")
    line = interpreter_line(str(python / "bin/python3"), str(python), str(python))
    assert line.endswith(", bundled in Freefall AppImage)"), line
    (tmp_path / "usr/bin" / binary).unlink()
    assert interpreter_line(str(python / "bin/python3"), str(python), str(python)).endswith(", not bundled)")
