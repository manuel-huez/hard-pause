import Foundation

protocol ProtectionEnforcing: AnyObject {
    func apply(_ restrictions: EffectiveRestrictions) throws -> [ProtectionIssue]

    /// Restores the hosts entries if someone changed the file.
    func repairHosts(_ restrictions: EffectiveRestrictions) throws
}

protocol HostsRuleEnforcing: AnyObject {
    func apply(domains: [String]) throws
}

protocol PFRuleEnforcing: AnyObject {
    func apply(addresses: [String], blockIDs: [UUID]) throws -> [ProtectionIssue]
}

enum OwnedRuleCleanup {
    static func run(hosts: HostsRuleEnforcing, packetFilter: PFRuleEnforcing) throws {
        try hosts.apply(domains: [])
        let issues = try packetFilter.apply(addresses: [], blockIDs: [])
        guard issues.isEmpty else {
            throw ServiceRuntimeError.enforcementFailed(
                issues.map(\.message).joined(separator: " ")
            )
        }
    }
}

final class CompositeProtectionEnforcer: ProtectionEnforcing {
    private let hosts: HostsRuleEnforcing
    private let packetFilter: PFRuleEnforcing

    init(hosts: HostsRuleEnforcing, packetFilter: PFRuleEnforcing) {
        self.hosts = hosts
        self.packetFilter = packetFilter
    }

    func apply(_ restrictions: EffectiveRestrictions) throws -> [ProtectionIssue] {
        let addresses = restrictions.blockedDomains.filter(DomainRule.isLiteralIPAddress)
        try repairHosts(restrictions)
        return try packetFilter.apply(
            addresses: addresses,
            blockIDs: restrictions.contributingBlockIDs
        )
    }

    func repairHosts(_ restrictions: EffectiveRestrictions) throws {
        try hosts.apply(domains: restrictions.blockedDomains.filter { !DomainRule.isLiteralIPAddress($0) })
    }
}
