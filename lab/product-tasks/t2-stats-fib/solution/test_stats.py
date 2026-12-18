import stats


def test_summary():
    values = [2, 1, 2, 7]
    assert stats.mean(values) == 3
    assert stats.median(values) == stats.mode(values) == 2
