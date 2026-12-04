def subtotal_for(prices):
    return sum(prices)


def add_service_fee(subtotal):
    return subtotal + 2


def total_for_order(prices):
    return add_service_fee(subtotal_for(prices))
