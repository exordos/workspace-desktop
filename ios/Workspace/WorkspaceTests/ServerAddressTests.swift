import XCTest
@testable import Workspace

final class ServerAddressTests: XCTestCase {
    func testNormalizesAddressThroughRust() {
        guard case .valid(let origin) = normalizeServer(address: "demo.example") else {
            return XCTFail("Ядро отклонило допустимый адрес")
        }
        XCTAssertEqual(origin, "https://demo.example")
    }

    func testRejectsPlainHTTPThroughRust() {
        guard case .invalidServer = normalizeServer(address: "http://demo.example") else {
            return XCTFail("Ожидался отказ для HTTP")
        }
    }
}

/// Проверяет ошибки и подписку на публичной границе Swift и Rust без сети.
final class MobileBridgeTests: XCTestCase {
    /// Недопустимая схема сразу возвращает типизированную ошибку.
    func testBeginLoginRejectsPlainHTTPThroughRust() async throws {
        let auth = try makeIsolatedAuth()
        defer { auth.close() }
        do {
            _ = try await auth.beginLogin(
                server: "http://demo.example", login: "fixture", password: "fixture", otp: nil
            )
            XCTFail("Ядро приняло адрес HTTP")
        } catch {
            XCTAssertEqual(error as? LoginError, .InvalidServer)
        }
    }

    /// Отмена отсутствующей попытки безопасна, а завершение возвращает причину отказа.
    func testCompleteLoginRejectsMissingAttemptThroughRust() async throws {
        let auth = try makeIsolatedAuth()
        defer { auth.close() }
        let missingAttemptID = UInt64.max
        auth.cancelLogin(attemptId: missingAttemptID)
        auth.cancelLogin(attemptId: missingAttemptID)
        do {
            _ = try await auth.completeLogin(attemptId: missingAttemptID, projectId: "fixture")
            XCTFail("Ядро завершило отсутствующую попытку")
        } catch {
            XCTAssertEqual(error as? LoginError, .AttemptUnavailable)
        }
    }

    /// Первый запуск пустого профиля завершает восстановление, а закрытие останавливает его подписку.
    func testRestoringEmptyProfileAndClosingBridgeThroughRust() async throws {
        let auth = try makeIsolatedAuth()
        defer { auth.close() }
        let subscription = try auth.subscribeToSessions()
        try await auth.restore()
        XCTAssertTrue(try auth.sessionSnapshot().isEmpty)

        auth.close()
        XCTAssertThrowsError(try auth.sessionSnapshot()) { error in
            XCTAssertEqual(error as? SessionError, .Closed)
        }
        let readFinished = XCTestExpectation(description: "Чтение закрытого профиля завершилось")
        let reading = Task.detached {
            let snapshot = await subscription.next()
            XCTAssertNil(snapshot)
            readFinished.fulfill()
        }
        defer { reading.cancel() }
        let result = await XCTWaiter.fulfillment(of: [readFinished], timeout: 2)
        XCTAssertEqual(result, .completed, "Закрытие профиля не остановило подписку")
    }

    /// Первый снимок совпадает с текущим состоянием. Закрытая подписка больше ничего не выдаёт.
    func testSubscriptionReturnsInitialSnapshotAndEndsOnCloseThroughRust() async throws {
        let auth = try makeIsolatedAuth()
        defer { auth.close() }
        let expected = try auth.sessionSnapshot()
        XCTAssertTrue(expected.isEmpty)
        let subscription = try auth.subscribeToSessions()
        defer { subscription.close() }

        let initialReceived = XCTestExpectation(description: "Первый снимок получен из Rust")
        let initialRead = Task.detached {
            let initial = await subscription.next()
            XCTAssertEqual(initial, expected)
            initialReceived.fulfill()
        }
        defer { initialRead.cancel() }
        guard await XCTWaiter.fulfillment(of: [initialReceived], timeout: 2) == .completed else {
            return XCTFail("Подписка не вернула первый снимок")
        }

        subscription.close()
        subscription.close()

        let closedReadFinished = XCTestExpectation(description: "Чтение закрытой подписки завершилось")
        let closedRead = Task.detached {
            let snapshot = await subscription.next()
            XCTAssertNil(snapshot)
            closedReadFinished.fulfill()
        }
        defer { closedRead.cancel() }
        let result = await XCTWaiter.fulfillment(of: [closedReadFinished], timeout: 2)
        XCTAssertEqual(result, .completed, "Чтение после закрытия не завершилось")
    }

    /// Закрытие завершает второе чтение, пока в ядре нет новых снимков.
    func testClosingSubscriptionReleasesConcurrentReadThroughRust() async throws {
        let auth = try makeIsolatedAuth()
        defer { auth.close() }
        let subscription = try auth.subscribeToSessions()
        defer { subscription.close() }

        let readStarted = XCTestExpectation(description: "Задача запросила следующий снимок")
        let readFinished = XCTestExpectation(description: "Чтение завершилось после закрытия")
        let reading = Task.detached {
            let initial = await subscription.next()
            XCTAssertNotNil(initial)
            readStarted.fulfill()

            let snapshot = await subscription.next()
            XCTAssertNil(snapshot)
            readFinished.fulfill()
        }
        defer { reading.cancel() }

        guard await XCTWaiter.fulfillment(of: [readStarted], timeout: 2) == .completed else {
            return XCTFail("Задача не дошла до второго чтения")
        }
        subscription.close()
        let result = await XCTWaiter.fulfillment(of: [readFinished], timeout: 2)
        XCTAssertEqual(result, .completed, "Закрытие не завершило второе чтение")
    }

    /// Хранит метаданные теста в новом каталоге и удаляет его после завершения.
    private func makeIsolatedAuth() throws -> MobileAuth {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        return try MobileAuth(
            applicationSupportPath: directory.appendingPathComponent("ApplicationSupport").path,
            cachesPath: directory.appendingPathComponent("Caches").path
        )
    }
}
