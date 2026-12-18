from cart import subtotal


def total(items):
    return sum(subtotal(item, quantity) for item, quantity in items)
