import Foundation
import Observation

/// Связывает разрешение и системный токен с активными входами одного профиля.
@MainActor
@Observable
final class WorkspacePushRegistration {
    /// Изменение токена перезапускает задачу SwiftUI без самого токена в идентификаторе.
    struct Request: Equatable {
        let revision: UInt64
        let sessions: [SessionSnapshot]
    }

    private let applicationID: String
    private let environment: MobileApnsEnvironment?
    private var acceptsTokens = false
    private var delivery: MobilePushDelivery?
    private var revision: UInt64 = 0

    init(applicationID: String, environment: String?) {
        self.applicationID = applicationID
        switch environment {
        case "development": self.environment = .sandbox
        case "production": self.environment = .production
        default: self.environment = nil
        }
    }

    /// При выходе или уходе в фон забываем и токен, и незавершённый запрос разрешения.
    func reset() {
        acceptsTokens = false
        delivery = nil
        revision &+= 1
    }

    /// Временная ошибка разрешения или APNs не должна отзывать работающую регистрацию.
    func refresh(permission: () async throws -> Bool, register: () -> Void) async throws {
        reset()
        guard environment != nil, !applicationID.isEmpty else { return }
        let pending = revision
        let allowed = try await permission()
        guard !Task.isCancelled, revision == pending else { return }
        if allowed {
            acceptsTokens = true
            register()
        } else {
            update(.denied)
        }
    }

    func receivedToken(_ token: Data) {
        guard acceptsTokens, let environment, !token.isEmpty else { return }
        update(.apns(environment: environment, token: token))
    }

    func registrationFailed() {
        guard acceptsTokens else { return }
        update(nil)
    }

    private func update(_ next: MobilePushDelivery?) {
        guard next != delivery else { return }
        delivery = next
        revision &+= 1
    }

    func request(for sessions: [SessionSnapshot]) -> Request {
        Request(revision: revision, sessions: sessions.filter { $0.status == .active })
    }

    /// Ядро проверяет поколение каждого входа, в том числе у невыбранных организаций.
    func reconcile(_ request: Request,
                   send: (OwnerContext, UInt64, String, MobilePushDelivery) async throws -> MobilePushRegistrationStatus,
                   failure: (MobilePushRegistrationError) -> Void) async {
        guard let delivery else { return }
        for session in request.sessions {
            guard !Task.isCancelled, revision == request.revision else { return }
            do {
                _ = try await send(session.owner, session.generation, applicationID, delivery)
            } catch MobilePushRegistrationError.StaleSession {
                continue
            } catch {
                guard !Task.isCancelled, revision == request.revision else { return }
                failure(error as? MobilePushRegistrationError ?? .WorkerUnavailable)
            }
        }
    }
}
