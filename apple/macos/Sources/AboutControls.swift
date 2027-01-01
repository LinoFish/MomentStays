import Foundation
import SwiftUI

struct AboutControls: View {
    let installedVersion: String
    private static let project = try? RustCore.projectLinks()
    @State private var checking = false
    @State private var message = ""
    @State private var releaseURL: URL?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let project = Self.project {
                HStack(spacing: 16) {
                    Link(AppText.text("项目官网"), destination: project.website)
                    Link("GitHub", destination: project.repository)
                }
            }
            HStack(spacing: 12) {
                Button(AppText.text("检查更新")) {
                    guard !checking else { return }
                    releaseURL = nil
                    checking = true
                    message = AppText.text("正在检查更新…")
                }
                .disabled(checking)
                if let releaseURL {
                    Link(AppText.text("在 GitHub 上查看发布版本"), destination: releaseURL)
                }
            }
            Text(message)
                .font(.callout)
                .frame(maxWidth: .infinity, minHeight: 48, alignment: .topLeading)
        }
        .frame(width: 360, alignment: .leading)
        .task(id: checking) {
            guard checking else { return }
            await checkForUpdates()
        }
    }

    @MainActor
    private func checkForUpdates() async {
        defer { checking = false }
        guard let project = Self.project, !installedVersion.isEmpty else {
            message = AppText.text("无法读取更新所需的应用信息。")
            return
        }
        var request = URLRequest(url: project.latest_release_api,
                                 cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("2022-11-28", forHTTPHeaderField: "X-GitHub-Api-Version")
        request.setValue("MomentStays/\(installedVersion)", forHTTPHeaderField: "User-Agent")
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await URLSession.shared.data(for: request)
        } catch {
            if !Task.isCancelled {
                message = AppText.text("无法连接 GitHub，请检查网络后重试。")
            }
            return
        }
        guard !Task.isCancelled else { return }
        guard let http = response as? HTTPURLResponse,
              let result = try? RustCore.checkLatestRelease(.init(
                installed_version: installedVersion,
                http_status: http.statusCode,
                rate_limit_remaining: http.value(forHTTPHeaderField: "X-RateLimit-Remaining"),
                retry_after: http.value(forHTTPHeaderField: "Retry-After"),
                body: String(data: data, encoding: .utf8) ?? ""
              )) else {
            message = AppText.text("无法识别 GitHub 返回的版本信息。")
            return
        }
        releaseURL = result.release?.url
        switch (result.status, result.release?.version) {
        case (.current, _):
            message = AppText.text("你已使用最新稳定版本。")
        case (.localNewer, let version?):
            message = AppText.text("当前版本比 GitHub 上的稳定版本 \(version) 更新。")
        case (.updateAvailable, let version?):
            message = AppText.text("发现新版本 \(version)。")
        case (.noStableRelease, _):
            message = AppText.text("GitHub 上暂无稳定版本。")
        case (.rateLimited, _):
            message = AppText.text("GitHub 请求次数已达上限，请稍后重试。")
        case (.serviceUnavailable, _):
            message = AppText.text("GitHub 暂时无法提供版本信息，请稍后重试。")
        default:
            message = AppText.text("无法识别 GitHub 返回的版本信息。")
        }
    }
}
