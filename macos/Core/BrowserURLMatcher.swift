import Foundation

/// Exact network rules also receive the friendly browser redirect. Never matches
/// file: or internal browser pages, including Hard Pause's own local destination.
enum BrowserURLMatcher {
    static func rules(from snapshot: ProtectedServiceSnapshot) -> [ProtectedRules] {
        snapshot.blocks.compactMap { block in
            switch block.phase {
            case .active, .waitingForBreak, .waitingForFullUnlock: return block.draft.rules
            case .inactive, .breakActive: return nil
            }
        }
    }

    static func matches(
        _ url: URL, rules: [ProtectedRules], adultDomains: AdultDomainDatabase? = nil,
        adultRating: () -> Bool = { false }
    ) -> Bool {
        guard let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
            let host = url.host,
            rules.contains(where: {
                !$0.allBlockedDomains.isEmpty || !$0.blockedURLPatterns.isEmpty || $0.blocksAdultWebsites
            })
        else { return false }
        let normalizedHost: String
        do {
            guard let value = try ProtectedPolicy.normalizeDomainChecked(host) else { return false }
            normalizedHost = value
        } catch {
            return true  // Do not allow a URL during an unexpected shared-core failure.
        }
        var needsRating = false
        for rule in rules {
            if rule.allowedDomains.contains(where: {
                DomainRule.browserHost($0) == DomainRule.browserHost(normalizedHost)
            }) {
                continue
            }
            if rule.blocksAdultWebsites {
                if adultDomains?.contains(normalizedHost) == true { return true }
                needsRating = true
            }
            if rule.allBlockedDomains.contains(where: {
                DomainRule.browserHost($0) == DomainRule.browserHost(normalizedHost)
            })
                || rule.blockedURLPatterns.contains(where: { URLPatternRule.matches(url, pattern: $0) })
            {
                return true
            }
        }
        return needsRating && adultRating()
    }
}
