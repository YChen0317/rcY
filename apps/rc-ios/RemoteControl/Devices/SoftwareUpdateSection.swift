import SwiftUI

struct UpdateNotice: View {
    let model: AppModel
    @ObservedObject var updater: AppUpdater
    let showUpdate: () -> Void

    var body: some View {
        if let release = updater.phase.release, !updater.deferred {
            HStack {
                Button(action: showUpdate) {
                    Label(model.tr("软件更新 · v\(release.version)", "Software Update · v\(release.version)"),
                          systemImage: "arrow.down.circle")
                }
                Spacer()
                Button(model.tr("稍后提醒", "Remind Me Later")) { updater.remindLater() }
                    .font(.footnote)
            }
        }
    }
}

struct SoftwareUpdateSection: View {
    @ObservedObject var model: AppModel
    @ObservedObject var updater: AppUpdater
    @ObservedObject private var files = FileTransfers.shared

    private var version: String {
        let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "?"
        return "\(AppModel.appVersion) (\(build))"
    }

    var body: some View {
        Section {
            LabeledContent(model.tr("当前版本", "Current Version"), value: version)
            Picker(model.tr("更新通道", "Channel"), selection: Binding(get: { updater.channel }, set: updater.setChannel)) {
                Text("Stable").tag(UpdateChannel.stable)
                Text("Pre-release").tag(UpdateChannel.prerelease)
            }
            Toggle(model.tr("自动下载更新", "Automatically Download Updates"),
                   isOn: Binding(get: { updater.automaticDownload }, set: updater.setAutomaticDownload))
            if let release = updater.phase.release {
                LabeledContent(model.tr("可用版本", "Available Version")) {
                    Link("v\(release.version)", destination: release.htmlURL)
                }
                if !release.notes.isEmpty { Text(release.notes).font(.footnote).textSelection(.enabled) }
            }
            action
            if updater.phase.release != nil {
                if updater.deferred {
                    Text(model.tr("已推迟提醒", "Reminder postponed")).foregroundStyle(.secondary)
                } else {
                    Button(model.tr("稍后提醒", "Remind Me Later")) { updater.remindLater() }
                }
            }
            if updater.phase != .checking {
                Button(model.tr("检查更新", "Check for Updates")) { updater.check() }
            }
        } header: {
            Text(model.tr("软件更新", "Software Update"))
        } footer: {
            Text(model.tr("Pre-release 同时接收预发布版和正式版。校验完成后，请导出 IPA 并用 Apple ID 重新签名安装。",
                          "Pre-release includes both preview and stable versions. Export the verified IPA and sign it with your Apple ID to install."))
        }
    }

    @ViewBuilder
    private var action: some View {
        switch updater.phase {
        case .idle: EmptyView()
        case .checking: ProgressView(model.tr("正在检查…", "Checking…"))
        case .upToDate: Text(model.tr("已是最新版本", "Up to Date")).foregroundStyle(.secondary)
        case .available:
            Button(model.tr("立即下载", "Download Now")) { updater.download() }
                .buttonStyle(.borderedProminent)
        case .downloading:
            ProgressView(model.tr("正在下载并校验…", "Downloading and verifying…"))
        case .ready(_, let file):
            if model.sessionIsAlive || files.busy {
                Text(model.tr("会话和传输结束后可导出 IPA", "Export the IPA when sessions and transfers finish."))
            } else {
                ShareLink(item: file) { Label(model.tr("导出 IPA", "Export IPA"), systemImage: "square.and.arrow.up") }
            }
        case .failed(let reason, let release):
            Text(errorMessage(reason)).foregroundStyle(.red)
            Button(model.tr("重试", "Retry")) {
                if release == nil { updater.check() } else { updater.download() }
            }
        }
    }

    private func errorMessage(_ reason: UpdateFailure) -> String {
        switch reason {
        case .check: return model.tr("无法获取版本信息", "Could not check for updates.")
        case .download: return model.tr("下载失败", "Download failed.")
        case .verification: return model.tr("IPA 校验失败", "Could not verify the IPA.")
        }
    }
}
