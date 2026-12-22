import SwiftUI

private let directSync = "Devices talk directly on your network. Nothing goes through a server."

extension SyncDevice {
    fileprivate var platformName: String { platform == "mac" ? "Mac" : "Windows" }
    fileprivate var symbol: String { platform == "mac" ? "laptopcomputer" : "desktopcomputer" }
}

extension SyncPeer {
    fileprivate var lastSynced: String? {
        lastSyncedAt.map {
            let seconds = Date().timeIntervalSince1970 - $0
            return seconds < 60
                ? "just now"
                : Date(timeIntervalSince1970: $0).formatted(.relative(presentation: .numeric, unitsStyle: .wide))
        }
    }

    fileprivate var stateText: String {
        switch state {
        case .synced: "Synced \(lastSynced ?? "just now")"
        case .syncing: "Syncing…"
        case .away:
            lastSynced.map { "Last seen \($0) · will sync when on the same network" }
                ?? "Will sync when on the same network"
        }
    }
}

/// One quiet line on Home and Settings.
struct DeviceSyncLine: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        if let peers = model.deviceSync?.peers, let first = peers.first {
            let synced = peers.filter { $0.state == .synced }.count
            Label(text(peers: peers, first: first, synced: synced), systemImage: "link")
                .font(.callout)
                .foregroundStyle(synced == peers.count ? PauseTheme.coral : PauseTheme.muted)
        }
    }

    private func text(peers: [SyncPeer], first: SyncPeer, synced: Int) -> String {
        guard peers.count == 1 else {
            return synced == peers.count
                ? "Synced with \(peers.count) devices" : "Synced with \(synced) of \(peers.count) devices"
        }
        switch first.state {
        case .synced: return "Synced with \(first.name) · \(first.lastSynced ?? "just now")"
        case .syncing: return "Syncing with \(first.name)…"
        case .away: return "\(first.name) is away · will sync when on the same network"
        }
    }
}

struct DeviceWaitExplanation: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("How the wait works across devices").fontWeight(.medium)
            Group {
                Text("• A request to end a plan goes to every paired device.")
                Text("• Each device checks the wait itself, with its own counter or signed internet time.")
                Text("• A device that was away checks the wait again when it is back.")
                Text("• So syncing never ends a plan early.")
            }
            .foregroundStyle(PauseTheme.muted)
        }
        .font(.callout)
        .fixedSize(horizontal: false, vertical: true)
    }
}

/// The "This device" and "Paired devices" cards, and the pairing sheet.
struct DeviceSettings: View {
    @EnvironmentObject private var model: AppModel
    let sync: DeviceSyncStatus
    @State private var showsAddDevice = false
    @State private var removal: SyncPeer?

    var body: some View {
        Group {
            thisDevice.settingsPanel()
            pairedDevices.settingsPanel()
        }
        .sheet(
            isPresented: Binding(
                get: { showsAddDevice || sync.pairing != nil },
                set: { if !$0 { closeSheet() } }
            )
        ) {
            Group {
                if let pairing = sync.pairing {
                    PairingSheet(pairing: pairing)
                } else {
                    AddDeviceSheet(nearby: sync.nearby, close: closeSheet)
                }
            }
            .environmentObject(model)
        }
        .onChange(of: sync.pairing != nil) { _, isPairing in
            if isPairing { showsAddDevice = false }
        }
        .alert(
            "Remove \(removal?.name ?? "this device")?",
            isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }),
            presenting: removal
        ) { peer in
            Button("Cancel", role: .cancel) { removal = nil }
            Button("Remove") {
                removal = nil
                Task { await model.changeDevices(.removeDevice(id: peer.id)) }
            }
        } message: { _ in
            Text("This stops syncing with it. It does not unlock anything, and active plans stay on.")
        }
    }

    private func closeSheet() {
        showsAddDevice = false
        if sync.pairing != nil { Task { await model.changeDevices(.cancelPairing) } }
    }

    private var thisDevice: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("This device").font(PauseFont.display(18))
                Spacer()
                Text(sync.peers.isEmpty ? "Not paired" : "Syncing is on")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(PauseTheme.muted)
            }
            DeviceRow(device: sync.device, detail: "\(sync.device.platformName) · this device")
            if let issue = sync.issue {
                Label(issue, systemImage: "exclamationmark.triangle.fill").foregroundStyle(.orange)
            }
        }
    }

    private var pairedDevices: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Paired devices").font(PauseFont.display(18))
                Spacer()
                Button("Add a device") { showsAddDevice = true }
                    .buttonStyle(PauseButtonStyle(primary: sync.peers.isEmpty, compact: true))
                    .disabled(model.isChangingDevices)
            }
            if sync.peers.isEmpty {
                Text(
                    "No paired devices yet. Pair another Mac or PC to keep the same plans, websites and schedules on both."
                )
                .foregroundStyle(PauseTheme.muted)
            }
            ForEach(sync.peers) { peer in
                DeviceRow(
                    device: peer.device,
                    detail: "\(peer.device.platformName) · \(peer.stateText)",
                    isSynced: peer.state == .synced
                ) {
                    Button("Remove") { removal = peer }
                        .buttonStyle(PauseButtonStyle(compact: true))
                        .disabled(model.isChangingDevices)
                        .accessibilityLabel("Remove \(peer.name)")
                }
            }
            Text(
                sync.peers.isEmpty
                    ? "Requests to end a plan sync too. Pairing never ends a plan early."
                    : "Plans, websites, schedules and requests to end a plan stay the same on every paired device."
            )
            .foregroundStyle(PauseTheme.muted)
            Text(directSync).font(.caption).foregroundStyle(PauseTheme.muted)
        }
        .fixedSize(horizontal: false, vertical: true)
    }
}

private struct DeviceRow<Actions: View>: View {
    let device: SyncDevice
    let detail: String
    var isSynced = false
    @ViewBuilder var actions: Actions

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: device.symbol).foregroundStyle(PauseTheme.muted).frame(width: 24)
            VStack(alignment: .leading, spacing: 2) {
                Text(device.name).fontWeight(.medium)
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(isSynced ? PauseTheme.coral : PauseTheme.muted)
            }
            Spacer(minLength: 0)
            actions
        }
        .padding(10)
        .background(PauseTheme.background.opacity(0.45), in: RoundedRectangle(cornerRadius: 8))
    }
}

extension DeviceRow where Actions == EmptyView {
    init(device: SyncDevice, detail: String) {
        self.init(device: device, detail: detail) { EmptyView() }
    }
}

private struct AddDeviceSheet: View {
    @EnvironmentObject private var model: AppModel
    let nearby: [SyncDevice]
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Add a device").font(PauseFont.display(24))
            Text("Open Hard Pause → Settings on the other device, then choose it here.")
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Looking for devices on this network…").foregroundStyle(PauseTheme.muted)
            }
            ForEach(nearby) { device in
                DeviceRow(device: device, detail: device.platformName) {
                    Button("Pair") { Task { await model.changeDevices(.beginPairing(id: device.id)) } }
                        .buttonStyle(PauseButtonStyle(primary: true, compact: true))
                        .disabled(model.isChangingDevices)
                        .accessibilityLabel("Pair with \(device.name)")
                }
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("Not showing up?").fontWeight(.medium)
                Group {
                    Text("• Open Hard Pause → Settings on the other device.")
                    Text("• Connect both devices to the same Wi-Fi or network.")
                    Text("• On Windows, set the network to Private.")
                }
                .foregroundStyle(PauseTheme.muted)
            }
            .font(.callout)
            Text(directSync).font(.caption).foregroundStyle(PauseTheme.muted)
            HStack {
                Spacer()
                Button("Close", action: close)
                    .buttonStyle(PauseButtonStyle())
                    .keyboardShortcut(.cancelAction)
            }
        }
        .deviceSheet()
    }
}

private struct PairingSheet: View {
    @EnvironmentObject private var model: AppModel
    let pairing: SyncPairing

    private var name: String { pairing.device.name }
    private var failed: Bool { pairing.stage == .failed }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(failed ? "Not paired with \(name)" : "Pair with \(name)?").font(PauseFont.display(24))
            if failed {
                Text(pairing.message ?? "The pairing did not finish.")
            } else if let code = pairing.code {
                Text("Check that \(name) shows the same code.")
                Text("\(code.prefix(3)) \(code.dropFirst(3))")
                    .font(PauseFont.mono(34))
                    .foregroundStyle(PauseTheme.coral)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 14)
                    .background(PauseTheme.background.opacity(0.55), in: RoundedRectangle(cornerRadius: 14))
                    .accessibilityLabel("Pairing code \(code.map(String.init).joined(separator: " "))")
                Text(
                    "After pairing, plans, websites, schedules and requests to end a plan stay the same on both devices."
                )
                .foregroundStyle(PauseTheme.muted)
            }
            if pairing.stage == .connecting || pairing.stage == .confirmed {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(
                        pairing.stage == .connecting
                            ? "Connecting to \(name)…" : "Waiting for you to confirm on \(name)…"
                    )
                    .foregroundStyle(PauseTheme.muted)
                }
            }
            HStack {
                Spacer()
                Button(failed ? "Close" : "Cancel") { Task { await model.changeDevices(.cancelPairing) } }
                    .buttonStyle(PauseButtonStyle())
                    .keyboardShortcut(.cancelAction)
                if pairing.stage == .compare {
                    Button("Codes match") { Task { await model.changeDevices(.confirmPairing) } }
                        .buttonStyle(PauseButtonStyle(primary: true))
                }
            }
            .disabled(model.isChangingDevices)
        }
        .deviceSheet()
    }
}

extension View {
    fileprivate func deviceSheet() -> some View {
        fixedSize(horizontal: false, vertical: true)
            .padding(24)
            .frame(width: 460, alignment: .leading)
            .background(PauseTheme.background)
            .foregroundStyle(PauseTheme.ink)
            .preferredColorScheme(.dark)
    }
}
