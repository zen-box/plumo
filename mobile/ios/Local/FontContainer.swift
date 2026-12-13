import Foundation

// Only the container check is portable. Core Text must still validate the face before registration.
enum FontContainer {
    static let sizes = 12...67_108_864

    static func read(_ url: URL) throws -> Data? {
        guard url.isFileURL, ["ttf", "otf"].contains(url.pathExtension.lowercased()) else { return nil }
        let info = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey])
        guard info.isRegularFile == true, info.isSymbolicLink == false,
              let size = info.fileSize, sizes.contains(size) else { return nil }
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        guard let data = try handle.read(upToCount: size + 1), data.count == size,
              data.starts(with: [0, 1, 0, 0]) || data.starts(with: "OTTO".utf8) || data.starts(with: "true".utf8)
        else { return nil }
        return data
    }
}
