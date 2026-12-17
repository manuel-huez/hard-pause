import CryptoKit
import Foundation
import Network

enum AdultRating: String, Codable {
    case positive, negative, unknown

    static func classify(_ response: HTTPURLResponse, body: Data) -> Self {
        let header = response.value(forHTTPHeaderField: "Rating") ?? ""
        let text = String(decoding: body, as: UTF8.self)
        let html = ["text/html", "application/xhtml+xml", nil].contains(response.mimeType) ? text : ""
        guard let labelled: Bool = try? RustCoreBridge.call("rating.labelled", ["header": header, "html": html])
        else { return .unknown }
        if labelled { return .positive }
        let challenge = text.lowercased()
        guard (200..<300).contains(response.statusCode),
            response.value(forHTTPHeaderField: "cf-mitigated")?.lowercased() != "challenge",
            !challenge.contains("just a moment"), !challenge.contains("cf-chl"),
            !challenge.contains("/cdn-cgi/challenge-platform/")
        else { return .unknown }
        return .negative
    }

    static func fetch(_ url: URL) async throws -> Self {
        guard await RatingDestination.isPublic(url) else { return .unknown }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpCookieStorage = nil
        configuration.httpShouldSetCookies = false
        configuration.urlCredentialStorage = nil
        configuration.urlCache = nil
        configuration.tlsMinimumSupportedProtocolVersion = .TLSv12
        configuration.timeoutIntervalForRequest = 8
        configuration.timeoutIntervalForResource = 8
        configuration.httpAdditionalHeaders = [
            "User-Agent":
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"
        ]
        let session = URLSession(configuration: configuration, delegate: RatingDestination(), delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        let (bytes, response) = try await session.bytes(from: url)
        guard let response = response as? HTTPURLResponse else { return .unknown }
        var body = Data()
        if response.value(forHTTPHeaderField: "Rating") != nil, classify(response, body: body) == .positive {
            return .positive
        }
        for try await byte in bytes.prefix(64 * 1024) { body.append(byte) }
        return classify(response, body: body)
    }
}

/// Apply the same restrictions to every redirect, including redirects to the local pause server.
final class RatingDestination: NSObject, URLSessionTaskDelegate {
    static func host(_ url: URL) -> String? {
        guard let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
            url.user == nil, url.password == nil, let raw = url.host,
            let host = ProtectedPolicy.normalizeDomain(raw)
        else { return nil }
        if let ip = IPv6Address(host) {
            return isPublicIPv6(ip) ? host : nil
        }
        var ipv4 = in_addr()
        if inet_aton(host, &ipv4) != 0 {
            guard let ip = IPv4Address(host), isPublicIPv4(ip) else { return nil }
            return host
        }
        guard host.contains("."),
            !["localhost", "local", "internal", "lan", "home.arpa"].contains(where: {
                host == $0 || host.hasSuffix("." + $0)
            })
        else { return nil }
        return host
    }

    static func isPublic(_ url: URL) async -> Bool {
        guard let host = host(url) else { return false }
        // DNS can also point a public-looking name at a local service.
        return await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .utility).async {
                let addresses = Host(name: host).addresses
                continuation.resume(
                    returning: !addresses.isEmpty
                        && addresses.allSatisfy {
                            if let ip = IPv4Address($0) { return isPublicIPv4(ip) }
                            if let ip = IPv6Address($0) { return isPublicIPv6(ip) }
                            return false
                        })
            }
        }
    }

    private static func isPublicIPv6(_ ip: IPv6Address) -> Bool {
        if let ipv4 = ip.asIPv4 { return isPublicIPv4(ipv4) }
        return ip.rawValue[0] & 0xe0 == 0x20  // Global unicast (2000::/3).
    }

    private static func isPublicIPv4(_ ip: IPv4Address) -> Bool {
        let bytes = ip.rawValue
        switch (bytes[0], bytes[1]) {
        case (0, _), (10, _), (100, 64...127), (127, _), (169, 254), (172, 16...31), (192, 168),
            (198, 18...19), (224..., _):
            return false
        default: return true
        }
    }

    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? {
        guard let url = request.url, await Self.isPublic(url) else { return nil }
        return request
    }
}

@MainActor
final class AdultRatingStore {
    private struct Entry: Codable {
        let result: AdultRating
        let expires: Date?

        init(_ result: AdultRating, at now: Date) {
            self.result = result
            switch result {
            case .positive: expires = nil
            case .negative: expires = now.addingTimeInterval(86_400)
            // The request has no browser cookies. Solving a CAPTCHA in the browser cannot clear it
            // here. Retry on later navigations for transient failures and light challenges.
            case .unknown: expires = now.addingTimeInterval(300)
            }
        }

        func valid(at now: Date) -> Bool {
            result == .positive || expires.map { now < $0 } == true
        }
    }

    private let file: URL
    private let now: () -> Date
    private let fetch: (URL) async throws -> AdultRating
    private var entries: [String: Entry]
    private var pending: [String: Task<Void, Never>] = [:]
    private var lastPage: SHA256.Digest?

    init(
        file: URL = URL.applicationSupportDirectory.appending(path: "HardPause/PrivateRatings/sites.json"),
        now: @escaping () -> Date = Date.init,
        fetch: @escaping (URL) async throws -> AdultRating = AdultRating.fetch
    ) {
        self.file = file
        self.now = now
        self.fetch = fetch
        entries = (try? JSONDecoder().decode([String: Entry].self, from: Data(contentsOf: file))) ?? [:]
    }

    func resetNavigation() { lastPage = nil }

    func blocked(_ url: URL, onPositive: @escaping @MainActor () -> Void) -> Bool {
        guard let host = RatingDestination.host(url),
            let site: String = try? RustCoreBridge.call("rating.site", ["value": host])
        else {
            resetNavigation()
            return false
        }
        let key = Data(SHA256.hash(data: Data(site.utf8))).base64EncodedString()
        let page = SHA256.hash(data: Data(url.absoluteString.utf8))
        let navigated = lastPage != page
        lastPage = page
        if let entry = entries[key], entry.valid(at: now()) { return entry.result == .positive }
        guard navigated, pending[key] == nil else { return false }
        pending[key] = Task {
            let result = (try? await fetch(url)) ?? .unknown
            pending[key] = nil
            let time = now()
            entries = entries.filter { $0.value.valid(at: time) }
            entries[key] = Entry(result, at: time)
            persist()
            if result == .positive { onPositive() }
        }
        return false
    }

    func waitForChecks() async {
        for task in pending.values { await task.value }
    }

    private func persist() {
        do {
            try FileManager.default.createDirectory(
                at: file.deletingLastPathComponent(), withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700])
            try JSONEncoder().encode(entries).write(to: file, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: file.path)
        } catch {
            // Keep enforcing in memory even if the user's cache is unavailable.
        }
    }
}
