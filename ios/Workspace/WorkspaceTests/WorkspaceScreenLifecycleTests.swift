import XCTest
@testable import Workspace

@MainActor
final class WorkspaceScreenLifecycleTests: XCTestCase {
    func testSwitchToBDiscardsLateAAndCancelsItsTask() async {
        let lifecycle = WorkspaceScreenLifecycle<String, String>()
        let delayed = DelayedScreenLoad("Запрос A ждёт ответ ядра")
        let first = lifecycle.start(for: "A", load: delayed.load)
        await fulfillment(of: [delayed.started], timeout: 2)

        await lifecycle.start(for: "B") { "новый экран" }.value
        lifecycle.stop(for: "A")
        XCTAssertTrue(first.isCancelled)
        delayed.finish(.failure(LoadError.unavailable))
        await first.value

        XCTAssertEqual(readyValue(lifecycle.phase), "новый экран")
    }

    func testReturningToSameRouteRejectsItsFirstGeneration() async {
        let lifecycle = WorkspaceScreenLifecycle<String, String>()
        let delayed = DelayedScreenLoad("Первый запрос A ждёт ответ ядра")
        let first = lifecycle.start(for: "A", load: delayed.load)
        await fulfillment(of: [delayed.started], timeout: 2)

        await lifecycle.start(for: "B") { "результат B" }.value
        await lifecycle.start(for: "A") { "актуальный результат A" }.value

        delayed.finish(.success("устаревший результат A"))
        await first.value
        XCTAssertEqual(readyValue(lifecycle.phase), "актуальный результат A")
    }

    func testRetryReusesLoadAfterErrorAndCanReturnAnEmptyResult() async {
        let lifecycle = WorkspaceScreenLifecycle<String, String>()
        var attempts = 0
        let first = lifecycle.start(for: "A") {
            attempts += 1
            if attempts == 1 { throw LoadError.unavailable }
            return nil
        }

        guard case .loading = lifecycle.phase else {
            return XCTFail("Во время запроса экран должен показать загрузку")
        }
        await first.value
        guard case .error(let error) = lifecycle.phase else {
            return XCTFail("Ошибка ядра должна перейти в состояние ошибки")
        }
        XCTAssertEqual(error as? LoadError, .unavailable)

        let retry = lifecycle.retry(for: "A")
        XCTAssertNotNil(retry)
        await retry?.value
        XCTAssertEqual(attempts, 2)
        guard case .empty = lifecycle.phase else {
            return XCTFail("При отсутствии результата экран должен показать пустое состояние")
        }
    }

    func testBackCancelsLoadAndReopeningRequestsFreshData() async {
        let lifecycle = WorkspaceScreenLifecycle<String, String>()
        let delayed = DelayedScreenLoad("Запрос перед возвратом ждёт ответ ядра")
        let first = lifecycle.start(for: "A", load: delayed.load)
        await fulfillment(of: [delayed.started], timeout: 2)

        lifecycle.stop(for: "A")
        XCTAssertTrue(first.isCancelled)
        XCTAssertNil(lifecycle.retry(for: "A"))
        delayed.finish(.success("ответ после закрытия"))
        await first.value
        guard case .empty = lifecycle.phase else {
            return XCTFail("Ответ после закрытия не должен восстановить экран")
        }

        await lifecycle.start(for: "A") { "свежий ответ" }.value
        XCTAssertEqual(readyValue(lifecycle.phase), "свежий ответ")
    }

    private func readyValue(_ phase: WorkspaceScreenPhase<String>) -> String? {
        guard case .ready(let value) = phase else { return nil }
        return value
    }
}

private enum LoadError: Error {
    case unavailable
}

/// Удерживает ответ ядра до сигнала теста, даже если Swift отменил ожидание.
@MainActor
private final class DelayedScreenLoad {
    let started: XCTestExpectation
    private var continuation: CheckedContinuation<String?, any Error>?

    init(_ description: String) {
        started = XCTestExpectation(description: description)
    }

    func load() async throws -> String? {
        try await withCheckedThrowingContinuation { continuation in
            self.continuation = continuation
            started.fulfill()
        }
    }

    func finish(_ result: Result<String?, any Error>) {
        let continuation = self.continuation
        self.continuation = nil
        continuation?.resume(with: result)
    }
}
