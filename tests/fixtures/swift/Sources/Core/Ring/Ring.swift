public final class Ring {
    private var values: [Int] = []

    public init() {}

    public func push(_ value: Int) {
        values.append(value)
    }

    public func pop() -> Int? {
        values.popLast()
    }

    public var count: Int {
        values.count
    }
}
