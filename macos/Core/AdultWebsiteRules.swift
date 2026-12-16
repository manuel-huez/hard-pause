import Foundation

/// A domain list is data, never an instruction or a URL to fetch.
struct AdultDomainDatabase: Sendable {
    static let maximumBytes = PortableDomainList.maximumBytes
    let domains: Set<String>
    let skippedEntries: Int
    private let upstream: PortableDomainList
    private let supplement: PortableDomainList?

    init(data: Data, supplementData: Data? = nil, minimumCount: Int = 1_000) throws {
        let upstream: PortableDomainList
        do {
            upstream = try PortableDomainList(
                data: data,
                format: .blockListProject(minimumCount: minimumCount)
            )
        } catch {
            throw AdultDatabaseError.invalidData
        }
        var mergedDomains = upstream.domains
        var supplement: PortableDomainList?
        if let supplementData {
            do {
                let parsed = try PortableDomainList(
                    data: supplementData,
                    format: .hardPauseSupplement(category: "adult")
                )
                mergedDomains.formUnion(parsed.domains)
                supplement = parsed
            } catch {
                throw AdultDatabaseError.invalidData
            }
        }
        self.upstream = upstream
        self.supplement = supplement
        domains = mergedDomains
        skippedEntries = upstream.skippedEntries
    }

    func contains(_ host: String) -> Bool {
        let canonicalHost = DomainRule.browserHost(host)
        return upstream.contains(canonicalASCIIHost: canonicalHost)
            || supplement?.contains(canonicalASCIIHost: canonicalHost) == true
    }
}

enum AdultDatabaseError: Error {
    case invalidData
    case invalidResponse
}
