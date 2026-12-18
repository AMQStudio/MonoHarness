import time

import pytest
import stats
from fib import fib


def test_stats():
    assert stats.mean([-1, 2]) == 0.5
    assert stats.median([4, 1, 3, 2]) == 2.5
    assert stats.median([1, 6, 3]) == 3
    assert stats.mode([4, 2, 2, 4]) == 4
    assert stats.mode([1, 2, 2]) == 2
    for function in (stats.mean, stats.mode, stats.median):
        with pytest.raises(ValueError):
            function([])


def test_fibonacci():
    start = time.monotonic()
    assert fib(200) == 280571172992510140037611932413038677189525
    assert time.monotonic() - start < 1
