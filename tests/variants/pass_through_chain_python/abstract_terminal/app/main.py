from abc import ABC, abstractmethod


class Store(ABC):
    @abstractmethod
    def put(self, units: int) -> int: ...


class Service:
    def __init__(self, store: Store):
        self.store = store

    def put(self, units):
        return self.save(units)

    def save(self, units):
        return self.store.put(units)
