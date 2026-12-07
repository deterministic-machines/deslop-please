extension Queue {
    public func push(_ item: Item) {
        items.append(item)
    }

    public func rawBuffer() -> Buffer {
        return buffer
    }
}
