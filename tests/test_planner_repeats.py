"""Repeat detection also applies to failed completion checks and app sessions (#95)."""

import asyncio

import pytest

from freefall.config import Config
from freefall.providers.fake import FakeProvider
from freefall.server.session import Session
from freefall.types import Frame
from test_brain import _clicks, _live, _screen_moves_after_each_action


@pytest.mark.parametrize("limit", [3, 6])
def test_a_failed_done_check_does_not_reset_repeated_clicks(limit):
    brain, provider, backend, _ = _live('click 746 519\ndone "opened"\n', max_turns=limit)
    result = asyncio.run(brain.run("open the video"))
    assert result.status == "stuck" and result.turns == 3
    assert _clicks(backend) == 2 and len(provider.calls) == 3
    assert "click 746 519" in result.error
    feedback = provider.calls[2]["messages"][1].content
    # The click changed nothing, so done was refused before the verifier (public #624).
    assert "changed nothing on screen" in feedback and "exactly the same actions" in feedback


def test_a_failed_verifier_check_does_not_reset_repeated_actions():
    """Typing is outside the no-change check: the verifier refuses the done."""
    brain, provider, backend, _ = _live('type "video"\ndone "opened"\n', max_turns=6)
    result = asyncio.run(brain.run("open the video"))
    assert result.status == "stuck" and result.turns == 3 and len(provider.calls) == 3
    feedback = provider.calls[2]["messages"][1].content
    assert "Verifier thinks" in feedback and "exactly the same actions" in feedback


def test_shorter_third_attempt_reports_only_the_skipped_prefix():
    pair = "click 1 1\nclick 20 20\n"
    brain, _, backend, _ = _live([pair, pair, "click 1 1\n"])
    result = asyncio.run(brain.run("select"))
    assert result.status == "stuck" and _clicks(backend) == 4
    assert "third attempt" in result.error and "click 1 1" in result.error and "click 20 20" not in result.error


def test_retries_with_a_changed_screen_can_make_progress():
    brain, _, backend, _ = _live('click 746 519\ndone "finished"\n', max_turns=4)
    _screen_moves_after_each_action(brain)
    result = asyncio.run(brain.run("finish the setup wizard"))
    assert result.status == "unverified" and _clicks(backend) == 4


def test_a_failed_done_check_does_not_settle_twice():
    brain, _, _, _ = _live('click 746 519\ndone "opened"\n', max_turns=2)
    calls = []

    async def settle():
        calls.append(True)

    brain._settle = settle
    result = asyncio.run(brain.run("open the video"))
    assert result.status == "unverified" and len(calls) == 2


@pytest.mark.parametrize("verb", ["type", "write"])
def test_stuck_error_omits_typed_text(verb):
    # Regression suggested by @5aranx in #274. Keep comparison on the original lines.
    brain, _, _, _ = _live(f'click 1 1\n{verb} "sample message"\n')
    result = asyncio.run(brain.run("fill the box"))
    assert result.status == "stuck" and "click 1 1" in result.error
    assert "type [redacted]" in result.error and "sample message" not in result.error


def test_different_text_after_two_attempts_is_still_a_new_action():
    brain, _, backend, _ = _live(['type "one"\n', 'type "one"\n', 'type "two"\n'], max_turns=3)
    asyncio.run(brain.run("fill the box"))
    assert [e.text for e in backend.posted if e.kind == "unicode"] == ["one", "one", "two"]


@pytest.mark.parametrize("rest", ["", 'click 30 10\ndone "selected"\n'])
def test_app_skips_just_the_repeated_line_and_finishes_the_check(rest):
    async def run():
        s = Session(Config(provider="fake", decider="fake"))
        s.local = False
        s.ring.push(Frame(b"test", 80, 60, 0))
        sent, started, finished = [], [], []

        async def emit(kind, **data):
            if kind == "computer.safety.started":
                started.append(data["cmd_id"])
            if kind == "computer.safety.finished":
                finished.append((data["cmd_id"], data["outcome"]))

        async def request(key, kind, timeout, *, cmds):
            sent.append(cmds[0]["line"])
            return {"ok": True}

        s.emit, s.request = emit, request
        try:
            click = "click 1 1\n"
            brain = s.brain(model=FakeProvider(script=[click, click, click + rest]))
            result = await brain.run("select the button")
            assert result.status == ("done" if rest else "stuck")
            assert sent == ["click 1 1", "click 1 1", *rest.splitlines()]
            assert [cmd_id for cmd_id, _ in finished] == started
            assert finished[2][1] == "block"
            assert not brain.killswitch.stopped
        finally:
            await s.close()

    asyncio.run(run())


def test_duplicate_type_without_clear_is_blocked_even_when_screen_moves():
    # Typing appends text and changes screen pixels every turn; even if the
    # preceding click shifts slightly, repeating the same un-cleared type text
    # must warn on turn 2 and skip on turn 3 instead of typing 4+ times.
    turns = [
        'click 743 66\ntype "The Big Lebowski"\npress return\n',
        'click 662 66\ntype "The Big Lebowski"\npress return\n',
        'click 662 66\ntype "The Big Lebowski"\npress return\n',
        'click 655 155\ndone "playing"\n',
    ]
    brain, provider, backend, _ = _live(turns, max_turns=4)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("play The Big Lebowski soundtrack"))
    typed = [e.text for e in backend.posted if e.kind == "unicode"]
    assert typed == ["The Big Lebowski", "The Big Lebowski"]
    feedback = provider.calls[2]["messages"][1].content
    assert "without clearing the field first" in feedback


def test_type_after_select_all_and_backspace_is_allowed():
    turns = [
        'click 743 66\ntype "The Big Lebowski"\n',
        'click 743 66\npress ctrl+a\npress backspace\ntype "The Big Lebowski"\n',
        'click 743 66\npress ctrl+a\npress backspace\ntype "The Big Lebowski"\n',
    ]
    brain, _, backend, _ = _live(turns, max_turns=3)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("replace search"))
    typed = [e.text for e in backend.posted if e.kind == "unicode"]
    assert typed == ["The Big Lebowski", "The Big Lebowski", "The Big Lebowski"]


def test_stale_ignores_single_pixel_caret_blink_but_catches_real_change():
    from io import BytesIO
    from PIL import Image
    from freefall.commands import parse_line
    from freefall.server.dispatch import stale

    def mk(draw_caret=False, bg=(30, 32, 29)):
        im = Image.new("RGB", (64, 64), bg)
        if draw_caret:
            for y in range(24, 40):
                im.putpixel((32, y), (255, 255, 255))
        buf = BytesIO()
        im.save(buf, format="JPEG", quality=70)
        return Frame(buf.getvalue(), 64, 64, 1.0, seq=1)

    base = mk(draw_caret=False)
    caret = Frame(mk(draw_caret=True).jpeg, 64, 64, 3.0, seq=2)
    changed = Frame(mk(draw_caret=False, bg=(220, 40, 40)).jpeg, 64, 64, 3.0, seq=3)
    cmd = parse_line("click 32 32")
    assert not stale(cmd, base, caret, 3.5)
    assert stale(cmd, base, changed, 3.5)
