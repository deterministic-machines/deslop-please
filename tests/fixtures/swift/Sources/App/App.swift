import Core

public func run() {
    let queue = Queue(limit: 4)
    queue.push(Item(id: 1))
    _ = queue.rawBuffer()

    let ring = Ring()
    ring.push(1)
    _ = ring.pop()
    _ = ring.count
}
