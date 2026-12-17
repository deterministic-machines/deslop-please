public final class Scheduler {
    let queue: Queue

    public init(limit: Int) {
        self.queue = Queue(limit: limit)
    }

    public func push(_ item: Item) {
        queue.push(item)
    }

    public func reset() {
        queue.items = []
    }
}
