from cart import subtotal


def total(items):
    return sum(subtotal(item, 1) for item, quantity in items)
