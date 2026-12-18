from order import total


def test_cart():
    assert total([]) == 0
    assert total([("pear", 0), ("apple", 3), ("pear", 1)]) == 19
