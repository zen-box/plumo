import SwiftUI
import AVKit
import ImageIO

struct ReaderMedia: View {
    let item: ReaderAttachment
    let location: ReaderLocation
    @State private var allowed = false
    @State private var image: UIImage?
    @State private var player: AVPlayer?
    @State private var failed = false
    @State private var enlarged = false
    @State private var retry = 0

    var body: some View {
        VStack(alignment: .center, spacing: 6) {
            if let link = URL(string: item.path) {
                if link.scheme?.lowercased() == "https", let host = link.host(), link.user == nil, link.password == nil {
                    if allowed { content(link) }
                    else {
                        Button { allowed = true } label: {
                            Label("加载远程媒体 · \(host)", systemImage: "arrow.down.circle")
                                .lineLimit(2).truncationMode(.middle)
                        }.buttonStyle(.bordered)
                    }
                } else if let local = location.local(link, note: false) {
                    content(local)
                } else {
                    Label("附件不存在或地址不受支持", systemImage: "exclamationmark.triangle").foregroundStyle(.secondary)
                }
            } else { Text("无效的媒体地址").foregroundStyle(.secondary) }
            if !item.caption.isEmpty { Text(verbatim: item.caption).font(.caption).foregroundStyle(.secondary) }
        }
        .frame(maxWidth: .infinity)
        .fullScreenCover(isPresented: $enlarged) {
            if let image { ReaderLightbox(image: image, caption: item.caption) }
        }
    }

    private func content(_ url: URL) -> some View {
        Group {
            if let image {
                Button { enlarged = true } label: {
                    Image(uiImage: image).resizable().scaledToFit().frame(maxHeight: 480)
                }
                .buttonStyle(.plain).accessibilityLabel("放大图片 \(item.caption)")
            } else if let player {
                VideoPlayer(player: player).frame(height: item.kind == .audio ? 96 : 220)
            } else if failed {
                Button("加载失败，点按重试", systemImage: "arrow.clockwise") { retry += 1 }
            } else { ProgressView("正在加载…").padding() }
        }
        .task(id: retry) {
            guard image == nil, player == nil else { return }
            failed = false
            do {
                if item.kind == .photo {
                    let photo = try await Self.photo(url)
                    try Task.checkCancellation()
                    image = photo
                } else {
                    // Do not permit local movies to load external tracks or remote playlists to reference local files.
                    let asset = AVURLAsset(url: url, options: [AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue])
                    guard try await asset.load(.isPlayable) else { throw URLError(.cannotDecodeContentData) }
                    try Task.checkCancellation()
                    player = AVPlayer(playerItem: AVPlayerItem(asset: asset))
                }
            } catch { if !Task.isCancelled { failed = true } }
        }
        .onDisappear { player?.pause() }
    }

    private static func photo(_ url: URL) async throws -> UIImage {
        let limit = 16 * 1024 * 1024
        let source: CGImageSource?
        if url.isFileURL {
            guard let bytes = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize, bytes <= limit else {
                throw URLError(.dataLengthExceedsMaximum)
            }
            source = CGImageSourceCreateWithURL(url as CFURL, nil)
        } else {
            let configuration = URLSessionConfiguration.ephemeral
            configuration.httpShouldSetCookies = false
            configuration.urlCredentialStorage = nil
            configuration.timeoutIntervalForResource = 45
            let session = URLSession(configuration: configuration)
            defer { session.invalidateAndCancel() }
            let (bytes, response) = try await session.bytes(from: url, delegate: NoRedirect())
            guard let response = response as? HTTPURLResponse, (200...299).contains(response.statusCode),
                  response.expectedContentLength <= Int64(limit), response.mimeType?.hasPrefix("image/") == true
            else { throw URLError(.badServerResponse) }
            var data = Data()
            for try await byte in bytes {
                guard data.count < limit else { throw URLError(.dataLengthExceedsMaximum) }
                data.append(byte)
            }
            source = CGImageSourceCreateWithData(data as CFData, nil)
        }
        let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true,
                                       kCGImageSourceCreateThumbnailWithTransform: true,
                                       kCGImageSourceThumbnailMaxPixelSize: 2560,
                                       kCGImageSourceShouldCacheImmediately: true]
        guard let source, let cg = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
        else { throw URLError(.cannotDecodeContentData) }
        return UIImage(cgImage: cg)
    }
}

private final class NoRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

private struct ReaderLightbox: View {
    let image: UIImage
    let caption: String
    @Environment(\.dismiss) private var dismiss
    @State private var zoom: CGFloat = 1
    @GestureState private var pinch: CGFloat = 1

    var body: some View {
        GeometryReader { area in
            let factor = min(6, max(1, zoom * pinch))
            ScrollView([.horizontal, .vertical], showsIndicators: false) {
                Image(uiImage: image).resizable().scaledToFit()
                    .frame(width: area.size.width * factor, height: area.size.height * factor)
                    .accessibilityLabel(caption)
            }
            .defaultScrollAnchor(.center)
            .simultaneousGesture(MagnifyGesture().updating($pinch) { value, state, _ in state = value.magnification }
                .onEnded { zoom = min(6, max(1, zoom * $0.magnification)) })
            .onTapGesture(count: 2) { zoom = zoom > 1 ? 1 : 2.5 }
        }
        .background(Color.black.ignoresSafeArea())
        .overlay(alignment: .topTrailing) {
            Button { dismiss() } label: {
                Image(systemName: "xmark.circle.fill").font(.title).foregroundStyle(.white, .black.opacity(0.6))
                    .padding(14)
            }.accessibilityLabel("关闭图片")
        }
    }
}
