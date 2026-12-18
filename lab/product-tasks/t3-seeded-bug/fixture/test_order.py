from order import total


def test_quantity():
    assert total([('pear', 2)]) == 14
