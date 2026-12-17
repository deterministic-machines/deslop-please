public struct Item {
    public let id: Int
}

public final class Buffer {
    var entries: [Item] = []
}

public final class Queue {
    var items: [Item] = []
    var buffer: Buffer
    private var limit: Int

    public init(limit: Int) {
        self.buffer = Buffer()
        self.limit = limit
    }

    public func isFull() -> Bool {
        items.count >= limit
    }
}
