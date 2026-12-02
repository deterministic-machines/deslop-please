def quote(*args, **kwargs):
    return route(*args, **kwargs)


def route(*args, **kwargs):
    return total(*args, **kwargs)


def total(units):
    if units > 3:
        return units * 4
    return units + 1
