import Foundation
import CryptoKit

func run(_ path: URL, _ arguments: [String], output: Bool = false) throws -> Data {
    let process = Process()
    process.executableURL = path
    process.arguments = arguments
    process.standardInput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    let pipe = Pipe()
    if output { process.standardOutput = pipe } else { process.standardOutput = FileHandle.nullDevice }
    try process.run()
    let result = output ? pipe.fileHandleForReading.readDataToEndOfFile() : Data()
    process.waitUntilExit()
    guard process.terminationStatus == 0 else { throw Failure.launch }
    return result
}

struct Engine {
    let version: String
    let url: URL

    static var bundled: Engine {
        Engine(version: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0.0",
               url: Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/suttung"))
    }

    static func current(in directory: URL = support, fallback: Engine = bundled) -> Engine {
        let receipt = directory.appendingPathComponent("runtime.json")
        guard let data = try? Data(contentsOf: receipt), let saved = try? JSONDecoder().decode(Update.self, from: data),
              let version = versionParts(saved.version), !version.lexicographicallyPrecedes(versionParts(fallback.version)!),
              let bytes = try? Data(contentsOf: saved.path(in: directory)), saved.matches(bytes) else { return fallback }
        return Engine(version: saved.version, url: saved.path(in: directory))
    }
}

struct Update: Codable {
    let version: String
    let id: Int
    let size: Int
    let digest: String

    struct Release: Decodable {
        struct Asset: Decodable {
            let name: String
            let id: Int
            let size: Int
            let digest: String?
        }
        let tag_name: String
        let assets: [Asset]
    }

    static func parse(_ data: Data, current: String) throws -> Update? {
        let release = try JSONDecoder().decode(Release.self, from: data)
        let name = String(release.tag_name.dropFirst())
        guard release.tag_name.hasPrefix("v"), let version = versionParts(name),
              let local = versionParts(current) else { throw Failure.invalid }
        guard local.lexicographicallyPrecedes(version) else { return nil }
        guard let asset = release.assets.first(where: { $0.name == engineName }),
              asset.id > 0, (1...64*1024*1024).contains(asset.size), let digest = asset.digest,
              digest.range(of: #"^sha256:[a-f0-9]{64}$"#, options: .regularExpression) != nil else { throw Failure.invalid }
        return Update(version: name, id: asset.id, size: asset.size, digest: digest)
    }

    // Anybody can read the releases of a public repository. Only forks that are private need gh, which keeps its own
    // credentials. Neither tokens nor signed redirect URLs enter logs or preferences.
    static func request(asset: Int? = nil) async throws -> Data {
        let endpoint = "repos/\(repository)/releases/" + (asset.map { "assets/\($0)" } ?? "latest")
        let accept = asset == nil ? "application/vnd.github+json" : "application/octet-stream"
        var request = URLRequest(url: URL(string: "https://api.github.com/" + endpoint)!)
        request.setValue(accept, forHTTPHeaderField: "Accept")
        request.timeoutInterval = 60
        request.cachePolicy = .reloadIgnoringLocalCacheData
        if let (data, response) = try? await URLSession.shared.data(for: request),
           (response as? HTTPURLResponse)?.statusCode == 200 { return data }
        let paths = ["/opt/homebrew/bin/gh", "/usr/local/bin/gh",
                     files.homeDirectoryForCurrentUser.appendingPathComponent(".local/bin/gh").path]
        if let gh = paths.first(where: files.isExecutableFile(atPath:)) {
            let args = ["api", "--hostname", "github.com", "-H", "Accept: " + accept, endpoint]
            if let data = try? await Task.detached(operation: { try run(URL(fileURLWithPath: gh), args, output: true) }).value {
                return data
            }
        }
        throw Failure.unavailable
    }

    func matches(_ data: Data) -> Bool {
        data.count == size && "sha256:" + SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined() == digest
    }

    func path(in folder: URL) -> URL {
        folder.appendingPathComponent("Runtimes/\(version)/suttung")
    }

    func install(_ data: Data, in directory: URL = support, active: URL = tool) throws {
        guard versionParts(version) != nil, matches(data),
              data.prefix(8) == Data([0xcf, 0xfa, 0xed, 0xfe, 7, 0, 0, 1]) else { throw Failure.invalid }
        let destination = path(in: directory)
        let folder = destination.deletingLastPathComponent()
        try files.createDirectory(at: folder, withIntermediateDirectories: true)
        let temp = folder.appendingPathComponent(UUID().uuidString)
        defer { try? files.removeItem(at: temp) }
        try data.write(to: temp, options: .withoutOverwriting)
        try files.setAttributes([.posixPermissions: 0o755], ofItemAtPath: temp.path)
        _ = try run(URL(fileURLWithPath: "/usr/bin/codesign"), ["--verify", "--strict", temp.path])
        let output = try run(temp, ["--version"], output: true)
        guard String(decoding: output, as: UTF8.self) == "Suttung \(version)\n" else { throw Failure.invalid }
        guard rename(temp.path, destination.path) == 0 else { throw Failure.invalid }
        // Replace the file, never truncate a binary that a running game may still be using.
        if files.fileExists(atPath: active.path) {
            let next = active.deletingLastPathComponent().appendingPathComponent(UUID().uuidString)
            defer { try? files.removeItem(at: next) }
            try files.copyItem(at: destination, to: next)
            guard rename(next.path, active.path) == 0 else { throw Failure.invalid }
        }
        try JSONEncoder().encode(self).write(to: directory.appendingPathComponent("runtime.json"), options: .atomic)
    }
}
