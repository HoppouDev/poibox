"""WER must count empty output as failure while tracking noise hallucinations."""

from typing import cast

from .dataset import Clip
from .replay import Row, score


def test_replay_scores_missed_speech_and_noise_separately() -> None:
    clips = {
        name: cast(Clip, {"transcript": text})
        for name, text in (("a", "hello world"), ("b", "hello world"), ("noise", ""))
    }
    rows = cast(
        list[Row],
        [
            {"id": "a", "text": "hello"},
            {"id": "b", "text": ""},
            {"id": "noise", "text": "hello"},
        ],
    )
    assert score(rows, clips) == (3, 4, 1, 1)
