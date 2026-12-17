import XCTest
@testable import Core

final class ShopTests: XCTestCase {
    func testPushWaits() async throws {
        let queue = Queue(limit: 4)
        queue.push(Item(id: 1))
        try await Task.sleep(for: .seconds(1))
    }

    func testYields() async throws {
        try await Task.sleep(for: .zero)
    }
}
