def quote(units):
    return route(units=units)


def route(units):
    return total(units=units)


def total(units):
    if units > 3:
        return units * 4
    return units + 1
