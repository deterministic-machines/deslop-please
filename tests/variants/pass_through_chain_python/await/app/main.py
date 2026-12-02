async def quote(units):
    return await route(units)


async def route(units):
    return await total(units)


async def total(units):
    if units > 3:
        return units * 4
    return units + 1
