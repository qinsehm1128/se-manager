import SwiftUI

/// One line per route and protocol, so a slow connection shows what it waits for.
struct ConnectionRoutesView: View {
    let attempt: ConnectionAttempt
    @Environment(\.sePalette) private var palette

    var body: some View {
        VStack(spacing: 10) {
            ForEach(attempt.lanes) { lane in
                let selected = lane.id == attempt.selectedID
                HStack(spacing: 12) {
                    Text(verbatim: attempt.startsRoute(lane) ? lane.route.title : "")
                        .foregroundStyle(palette.inkSecondary)
                        .frame(minWidth: 64, alignment: .leading)
                    Text(verbatim: lane.carrier.title ?? "")
                        .fontWeight(selected ? .semibold : .regular)
                        .foregroundStyle(selected ? palette.ink : palette.inkSecondary)
                    Spacer(minLength: 8)
                    outcome(lane, selected: selected)
                }
                .font(SeNocturneType.font(13))
                .lineLimit(1)
                .frame(minHeight: 20)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(ConnectionAttempt.name(lane.route, lane.carrier))
                .accessibilityValue(value(lane))
                .accessibilityAddTraits(selected ? .isSelected : [])
                .accessibilityIdentifier("connect.lane.\(lane.id)")
            }
        }
        .padding(16)
        .background(palette.card, in: RoundedRectangle(cornerRadius: SeNocturneRadius.card, style: .continuous))
        .frame(maxWidth: 340)
    }

    @ViewBuilder
    private func outcome(_ lane: ConnectionAttempt.Lane, selected: Bool) -> some View {
        switch lane.outcome {
        case .trying:
            ProgressView().controlSize(.mini)
        case .reached(let ms):
            HStack(spacing: 6) {
                Text(verbatim: "\(ms) ms").monospacedDigit()
                if selected { Image(systemName: "checkmark") }
            }
            .foregroundStyle(selected ? palette.live : palette.inkSecondary)
        case .failed(let failure):
            Text(failure.title).foregroundStyle(palette.danger)
        case .unused:
            Text(verbatim: "—").foregroundStyle(palette.inkTertiary)
        }
    }

    private func value(_ lane: ConnectionAttempt.Lane) -> String {
        switch lane.outcome {
        case .trying: String(localized: "Connecting…", table: "Connection")
        case .reached(let ms): "\(ms) ms"
        case .failed(let failure): failure.title
        case .unused: String(localized: "Not used", table: "Connection")
        }
    }
}

struct ConnectingView: View {
    let hostName: String
    let attempt: ConnectionAttempt?
    let onCancel: () -> Void
    @Environment(\.sePalette) private var palette

    var body: some View {
        VStack(spacing: 24) {
            VStack(spacing: 10) {
                Text(hostName)
                    .font(SeTheme.display)
                    .lineLimit(2)
                    .multilineTextAlignment(.center)
                TimelineView(.periodic(from: attempt?.startedAt ?? .now, by: 1)) { context in
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text(attempt?.status ?? String(localized: "Connecting…", table: "Connection"))
                        if let seconds = elapsed(at: context.date) {
                            Text("\(seconds) s", tableName: "Connection").monospacedDigit()
                        }
                    }
                    .font(SeNocturneType.font(14))
                    .foregroundStyle(palette.inkSecondary)
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("connecting-status")
            }
            if let attempt, !attempt.lanes.isEmpty { ConnectionRoutesView(attempt: attempt) }
            Button(action: onCancel) {
                Text("Cancel").frame(minWidth: 120, minHeight: 44)
            }
            .buttonStyle(.bordered)
            .accessibilityIdentifier("connecting-cancel")
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(SeTheme.canvas.ignoresSafeArea())
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("connecting")
    }

    /// A normal connection is over before a counter would help.
    private func elapsed(at date: Date) -> Int? {
        guard let attempt else { return nil }
        let seconds = Int(date.timeIntervalSince(attempt.startedAt))
        return seconds >= 3 ? seconds : nil
    }
}

struct ConnectFailedView: View {
    let message: String
    let needsRePairing: Bool
    let attempt: ConnectionAttempt?
    let onRetry: () -> Void
    let onRePair: () -> Void
    let onBack: () -> Void

    var body: some View {
        ScrollView {
            VStack(spacing: 16) {
                SeStatusBadge(status: .failed)
                Text(needsRePairing
                    ? String(localized: "Pairing needed")
                    : String(localized: "Could not open this desk"))
                    .font(SeTheme.display)
                Text(needsRePairing
                    ? String(localized: "This host answers at a different address or no longer accepts this device. Scan its QR code once to pair again.")
                    : message)
                    .font(.body)
                    .foregroundStyle(.secondary)
                if let attempt, !attempt.lanes.isEmpty { ConnectionRoutesView(attempt: attempt) }
                actions.frame(maxWidth: 280)
            }
            .multilineTextAlignment(.center)
            .padding(28)
            .frame(maxWidth: .infinity)
        }
        .scrollBounceBehavior(.basedOnSize)
        .defaultScrollAnchor(.center)
        .background(SeTheme.canvas.ignoresSafeArea())
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("connect-error")
    }

    private var actions: some View {
        VStack(spacing: 10) {
            if needsRePairing {
                // A retry re-dials the same dead origin with the same rejected
                // credential. The scan is the recovery, so it comes first.
                primary(String(localized: "Scan the QR code again"), action: onRePair)
                    .accessibilityIdentifier("connect-repair")
                secondary(String(localized: "Retry anyway"), action: onRetry)
            } else {
                primary(String(localized: "Retry"), action: onRetry)
                    .accessibilityIdentifier("connect-retry")
            }
            secondary(String(localized: "Back"), action: onBack)
        }
    }

    private func primary(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.body.bold()).frame(maxWidth: .infinity, minHeight: 48)
        }
        .buttonStyle(SePrimaryButtonStyle())
    }

    private func secondary(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { Text(title).frame(maxWidth: .infinity, minHeight: 44) }
            .buttonStyle(.bordered)
    }
}
