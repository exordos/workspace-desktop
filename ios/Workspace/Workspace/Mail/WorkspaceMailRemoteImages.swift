import Foundation
import ImageIO
import SwiftUI
import UniformTypeIdentifiers

/// Загружает разрешённые изображения отдельной сессией без учётных данных.
enum WorkspaceMailRemoteImages {
    private static let maxBytes = 5 * 1024 * 1024

    /// Ограничивает встроенные картинки после отбора их типа.
    static func inlineReferences(_ references: [WorkspaceMailImageReference]) -> [WorkspaceMailImageReference] {
        Array(references.filter { $0.inlinePng != nil }.prefix(20))
    }

    /// Ограничивает внешние картинки после отбора их типа.
    static func remoteReferences(_ references: [WorkspaceMailImageReference]) -> [WorkspaceMailImageReference] {
        Array(references.filter { $0.remoteURL != nil }.prefix(20))
    }

    /// Проверяет адрес до начала запроса.
    static func allowedURL(_ raw: String) -> URL? {
        guard let url = URL(string: raw), url.scheme?.lowercased() == "https",
              let host = url.host?.lowercased(), !host.isEmpty,
              url.user == nil, url.password == nil,
              url.port == nil || url.port == 443,
              !host.hasSuffix(".local"), host != "localhost",
              !host.contains(":"), !host.hasPrefix("["),
              host.range(of: #"^[0-9.]+$"#, options: .regularExpression) == nil,
              host.contains(".") else { return nil }
        return url
    }

    /// Получает ограниченный растровый файл и возвращает локальный PNG.
    static func load(_ raw: String) async -> Data? {
        guard let url = allowedURL(raw), !Task.isCancelled else { return nil }
        let config = URLSessionConfiguration.ephemeral
        config.httpCookieStorage = nil
        config.httpShouldSetCookies = false
        config.urlCredentialStorage = nil
        config.urlCache = nil
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 30
        let session = URLSession(configuration: config, delegate: NoRedirects(), delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        do {
            let (bytes, response) = try await session.bytes(from: url)
            guard let response = response as? HTTPURLResponse,
                  (200..<300).contains(response.statusCode),
                  response.expectedContentLength <= Int64(maxBytes),
                  ["image/png", "image/jpeg", "image/gif", "image/webp"].contains(response.mimeType?.lowercased() ?? "") else { return nil }
            var data = Data()
            for try await byte in bytes {
                guard data.count < maxBytes, !Task.isCancelled else { return nil }
                data.append(byte)
            }
            return rasterPNG(data)
        } catch {
            return nil
        }
    }

    /// Декодирует первый кадр в ограниченный PNG без метаданных исходного файла.
    static func rasterPNG(_ data: Data) -> Data? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int,
              width > 0, height > 0, width <= 8192, height <= 8192,
              width * height <= 16_000_000 else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 2048
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        let output = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(output, UTType.png.identifier as CFString, 1, nil) else { return nil }
        CGImageDestinationAddImage(destination, image, nil)
        guard CGImageDestinationFinalize(destination), output.length <= maxBytes else { return nil }
        return output as Data
    }

    /// Запрещает перенаправления и запросы учётных данных.
    private final class NoRedirects: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
        func urlSession(_ session: URLSession, task: URLSessionTask,
                        willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest,
                        completionHandler: @escaping (URLRequest?) -> Void) {
            completionHandler(nil)
        }

        func urlSession(_ session: URLSession, task: URLSessionTask,
                        didReceive challenge: URLAuthenticationChallenge,
                        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
            if challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust {
                completionHandler(.performDefaultHandling, nil)
            } else {
                completionHandler(.cancelAuthenticationChallenge, nil)
            }
        }
    }
}

/// Хранит согласие и номер запроса только для открытого письма.
struct WorkspaceMailImageConsent {
    private(set) var allowed = false
    private(set) var request = UUID()

    /// Начинает загрузку для текущего письма.
    mutating func allow() {
        allowed = true
        request = UUID()
    }

    /// Отменяет согласие и делает ответы предыдущего запроса устаревшими.
    mutating func reset() {
        allowed = false
        request = UUID()
    }

    /// Разрешает сетевую загрузку только после согласия для текущего письма.
    func remoteURL(_ candidate: String?) -> String? {
        allowed ? candidate : nil
    }

    /// Проверяет принадлежность результата текущему запросу.
    func accepts(_ request: UUID) -> Bool {
        self.request == request
    }
}

/// Показывает локальные картинки и запрашивает внешние только после согласия для этого письма.
struct WorkspaceMailImageHTMLView: View {
    let document: String
    let references: [WorkspaceMailImageReference]
    var loadRemote: @Sendable (String) async -> Data? = { await WorkspaceMailRemoteImages.load($0) }
    @State private var consent = WorkspaceMailImageConsent()
    @State private var inlineImages: [UInt32: Data] = [:]
    @State private var remoteImages: [UInt32: Data] = [:]
    @State private var failed = false
    private let totalLimit = 8 * 1024 * 1024

    private var rendered: String {
        var html = document
        for (index, data) in inlineImages.merging(remoteImages, uniquingKeysWith: { first, _ in first }) {
            let placeholder = "src=\"workspace-image:\(index)\""
            let image = "src=\"data:image/png;base64,\(data.base64EncodedString())\""
            html = html.replacingOccurrences(of: placeholder, with: image)
        }
        return html
    }

    private var usedBytes: Int {
        inlineImages.values.reduce(0) { $0 + $1.count } + remoteImages.values.reduce(0) { $0 + $1.count }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            WorkspaceMailHTMLView(document: rendered)
            if references.contains(where: { $0.remoteURL != nil }) && !consent.allowed {
                Button("Load external images") { consent.allow() }
                    .font(WorkspaceType.caption)
            }
            if failed {
                Text("Some images couldn’t be loaded")
                    .font(WorkspaceType.caption)
                    .foregroundStyle(WorkspaceColors.secondaryText)
            }
        }
        .task {
            for reference in WorkspaceMailRemoteImages.inlineReferences(references) {
                guard !Task.isCancelled else { return }
                guard let load = reference.inlinePng else { continue }
                let data = await load()
                guard !Task.isCancelled else { return }
                if let data, let png = WorkspaceMailRemoteImages.rasterPNG(data), png.count <= totalLimit - usedBytes {
                    inlineImages[reference.index] = png
                } else {
                    failed = true
                }
            }
        }
        .task(id: consent.request) {
            guard consent.allowed else { return }
            let current = consent.request
            for reference in WorkspaceMailRemoteImages.remoteReferences(references) {
                guard !Task.isCancelled, consent.accepts(current) else { return }
                guard let url = consent.remoteURL(reference.remoteURL) else { continue }
                let png = await loadRemote(url)
                guard !Task.isCancelled, consent.accepts(current) else { return }
                if let png, png.count <= totalLimit - usedBytes {
                    remoteImages[reference.index] = png
                } else {
                    failed = true
                }
            }
        }
        .onDisappear {
            consent.reset()
            inlineImages = [:]
            remoteImages = [:]
            failed = false
        }
    }
}
