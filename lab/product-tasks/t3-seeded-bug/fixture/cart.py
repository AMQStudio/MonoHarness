from prices import PRICES


def subtotal(item, quantity):
    return PRICES[item] * quantity
