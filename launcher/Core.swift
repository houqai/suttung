import Foundation

let files = FileManager.default
#if LAUNCHER_TESTS
let home = URL(fileURLWithPath: ProcessInfo.processInfo.environment["LAUNCHER_TEST_HOME"]!)
#else
let home = files.homeDirectoryForCurrentUser
#endif
let support = home.appendingPathComponent("Library/Application Support/Suttung")
let logFolder = home.appendingPathComponent("Library/Logs/Suttung")
let tool = support.appendingPathComponent("compatibilitytools.d/suttung/suttung")
let engineName = "suttung-macos-x86_64"
let repository = "houqai/suttung"

func versionParts(_ value: String) -> [Int]? {
    let parts = value.components(separatedBy: ".")
    guard parts.count == 3, parts.allSatisfy({ Int($0).map { n in n >= 0 && n < 100000 } == true }) else {
        return nil
    }
    let numbers = parts.compactMap(Int.init)
    return numbers.map(String.init).joined(separator: ".") == value ? numbers : nil
}

enum Failure: Error {
    case invalid, unavailable, running, launch, timeout, missingSteam, invalidGames, trace, noPrograms
}

struct Preferences: Equatable {
    static let file = support.appendingPathComponent("launcher.conf")
    static let inverted: Set<String> = ["GUNNLOD_RAYS", "SUTTUNG_RETINA", "SUTTUNG_SOFTWARE_CURSOR"]
    static let options = inverted.union(["GUNNLOD_HUD", "GUNNLOD_TIMES", "SUTTUNG_MISSING", "SUTTUNG_TLS",
        "SUTTUNG_SOUND", "SUTTUNG_WATCH", "SUTTUNG_FIELDS", "GUNNLOD_DUMP", "GUNNLOD_FRAMES", "MTL_DEBUG_LAYER"])
    var switches = Set<String>()
    var trace = ""
    var games = ""

    init(_ contents: String = "") {
        for line in contents.components(separatedBy: "\n") {
            let pair = line.components(separatedBy: "=")
            guard pair.count == 2 else { continue }
            let name = pair[0]
            if name == "SUTTUNG_TRACE" { trace = pair[1] }
            if name == "games" { games = pair[1] }
            if Self.options.contains(name), pair[1] == (Self.inverted.contains(name) ? "0" : "1") {
                switches.insert(name)
            }
        }
    }

    func gameIDs() throws -> [String] {
        try games.split(whereSeparator: { $0.isWhitespace || $0 == "," }).map { token in
            var number = String(token)
            if let url = URL(string: number), url.host == "store.steampowered.com",
               url.pathComponents.count >= 3, url.pathComponents[1] == "app" {
                number = url.pathComponents[2]
            }
            guard let id = UInt32(number), id > 0 else { throw Failure.invalidGames }
            return String(id)
        }
    }

    func serialized() throws -> String {
        var lines = switches.sorted().map { $0 + (Self.inverted.contains($0) ? "=0" : "=1") }
        if !trace.isEmpty {
            guard trace.utf8.count <= 512, trace.range(of: "[^A-Za-z0-9_:+*,.]", options: .regularExpression) == nil
                else { throw Failure.trace }
            lines.append("SUTTUNG_TRACE=" + trace)
        }
        lines.append("games=" + (try gameIDs()).joined(separator: ", "))
        return lines.joined(separator: "\n") + "\n"
    }
}

struct Session: Identifiable {
    let id: URL
    let game: String
    let date: Date

    static func record(version: String, outcome: String) {
        let path = logFolder.appendingPathComponent("launcher-" + UUID().uuidString + ".log")
        do {
            try files.createDirectory(at: logFolder, withIntermediateDirectories: true)
            try "suttung: version \(version)\nsuttung: Steam \(outcome)\n".write(to: path, atomically: true, encoding: .utf8)
        } catch {
            // Failure to write a diagnostic record should not prevent starting Steam.
            NSLog("Suttung could not save a launch record")
        }
    }

    /// A new log for a program of the user. Its name does not tell which program it is.
    static func file(for entry: Entry) throws -> FileHandle {
        try files.createDirectory(at: logFolder, withIntermediateDirectories: true)
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.dateFormat = "yyyyMMdd-HHmmss"
        let path = logFolder.appendingPathComponent("\(entry.tag)-\(format.string(from: Date()))-\(UUID().uuidString.prefix(6))")
        files.createFile(atPath: path.path, contents: nil, attributes: [.posixPermissions: 0o600])
        return try FileHandle(forWritingTo: path)
    }

    static func list(in folder: URL) -> [Session] {
        let keys: Set<URLResourceKey> = [.isRegularFileKey, .isSymbolicLinkKey, .contentModificationDateKey]
        let paths = (try? files.contentsOfDirectory(at: folder, includingPropertiesForKeys: Array(keys))) ?? []
        return paths.compactMap { url -> Session? in
            let name = url.lastPathComponent
            guard let values = try? url.resourceValues(forKeys: keys), values.isRegularFile == true,
                  values.isSymbolicLink == false, let date = values.contentModificationDate else { return nil }
            if name.hasPrefix("launcher-"), name.hasSuffix(".log") {
                return Session(id: url, game: "Steam", date: date)
            }
            if name.range(of: #"^app-[0-9a-f]{8}-[0-9]{8}-[0-9]{6}-[0-9A-F]{6}$"#, options: .regularExpression) != nil {
                return Session(id: url, game: String(name.prefix(12)), date: date)
            }
            guard name.range(of: #"^steam-[0-9]{1,10}(-[0-9]{8}-[0-9]{6}-[A-Za-z0-9]{6}|\.log)$"#,
                             options: .regularExpression) != nil else { return nil }
            let number = name.dropFirst(6).prefix(while: { $0.isNumber })
            guard let app = UInt32(number) else { return nil }
            return Session(id: url, game: String(app), date: date)
        }.sorted { $0.date > $1.date }
    }

    // Never copy arbitrary lines from a game or from Steam into a report.
    static let rules = [
        #"^suttung: Steam (?:launch requested|launch failed|shutdown timeout|installation or configuration missing)$"#,
        #"^suttung: Schannel (?:trust error -?[0-9]{1,10}|TLS 1\.[23] connected), revocation (?:true|false)"#,
        #"^suttung: Schannel revocation lists 0x[0-9a-f]{1,8}"#,
        #"^suttung: the program was late with [0-9]{1,8} of [0-9]{1,8} frames of sound"#,
        #"^suttung: (?:called unimplemented function|missing) [A-Za-z0-9_-]{1,48}\.dll![A-Za-z_][A-Za-z0-9_@?]{0,90}"#,
        #"^suttung: (?:fatal|unhandled) exception 0x[0-9a-fA-F]{1,8}"#,
        #"^suttung: signal [0-9]{1,2} in our own code"#,
        #"^suttung: the DLLs of Visual C\+\+ cannot be unpacked"#,
        #"^suttung: redist requested [a-z0-9_]{1,40}\.dll, installer found (?:true|false)"#,
        #"^gunnlod: [0-9]{1,5}\.[0-9] fps(?:, [0-9.]{1,7} on the screen, drawn in \([0-9]{1,5}, [0-9]{1,5}\); each frame: [0-9.]{1,9} ms, GPU [0-9.]{1,9} ms, waiting [0-9.]{1,9} ms, CPU [0-9.]{1,9} ms)?"#,
        #"^gunnlod: (?:a shader|a pipeline|a frame) took [0-9.]{1,9} ms"#
    ].map { try! NSRegularExpression(pattern: $0) }

    func report() throws -> String {
        let handle = try FileHandle(forReadingFrom: id)
        defer { try? handle.close() }
        let size = try handle.seekToEnd()
        let limit: UInt64 = 512 * 1024
        try handle.seek(toOffset: 0)
        var data = try handle.read(upToCount: Int(min(size, limit))) ?? Data()
        if size > limit {
            try handle.seek(toOffset: max(limit, size - limit))
            data.append(10)
            data.append(try handle.read(upToCount: Int(limit)) ?? Data())
        }
        let os = ProcessInfo.processInfo.operatingSystemVersion
        let title = game == "Steam" ? "Steam" : game.hasPrefix("app-") ? "Windows program" : "Steam App " + game
        var header = ["Suttung • " + title, ISO8601DateFormatter().string(from: date),
                      "macOS \(os.majorVersion).\(os.minorVersion).\(os.patchVersion)"]
        var messages = [String](), times = [String]()
        var seen = Set<String>()
        for part in String(decoding: data, as: UTF8.self).split(separator: "\n") {
            guard part.hasPrefix("suttung: ") || part.hasPrefix("gunnlod: ") else { continue }
            let line = String(part.prefix(360))
            if line.hasPrefix("suttung: version "), header.count == 3 {
                let fields = line.dropFirst(17).components(separatedBy: " switches ")
                if let version = fields.first, versionParts(version) != nil {
                    header.append("Runtime " + version)
                    let known = Preferences.options.union(["SUTTUNG_TRACE"])
                    if fields.count == 2 {
                        let flags = fields[1].components(separatedBy: ",").filter(known.contains)
                        header.append("Overrides: " + (flags.isEmpty ? "none" : flags.joined(separator: ", ")))
                    }
                }
                continue
            }
            let range = NSRange(line.startIndex..., in: line)
            for rule in Self.rules {
                guard let match = rule.firstMatch(in: line, range: range),
                      let span = Range(match.range, in: line) else { continue }
                let safe = String(line[span])
                guard safe.range(of: "[0-9]{11,}", options: .regularExpression) == nil else { break }
                if safe.hasPrefix("gunnlod:") { times.append(safe) }
                else if seen.insert(safe).inserted { messages.append(safe) }
                break
            }
        }
        if size > 2 * limit { header.append("Sampled first and last 512 KiB") }
        let details = Array(messages.suffix(120)) + Array(times.suffix(12))
        return (header + [""] + (details.isEmpty ? ["No recognized diagnostic events."] : details))
            .joined(separator: "\n") + "\n"
    }
}
