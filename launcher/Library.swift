import Foundation

/// A Windows program in a folder that was chosen for it.
struct Program: Identifiable {
    /// The path from the folder that was searched.
    let path: String
    let url: URL
    let score: Int
    var id: String { path }
}

/// What the header of a program tells, without reading all of it.
struct Header {
    let is64: Bool
    let hasWindows: Bool

    init?(_ url: URL) {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return nil }
        defer { try? handle.close() }
        guard let data = try? handle.read(upToCount: 4096), data.count > 0x40 else { return nil }
        let bytes = [UInt8](data)
        func number(_ at: Int, _ count: Int) -> Int? {
            guard at >= 0, at + count <= bytes.count else { return nil }
            return (0..<count).reduce(0) { $0 | Int(bytes[at + $1]) << (8 * $1) }
        }
        guard number(0, 2) == 0x5a4d, let start = number(0x3c, 4), number(start, 4) == 0x4550,
              let machine = number(start + 4, 2), [0x8664, 0x14c].contains(machine),
              let flags = number(start + 22, 2), flags & 0x2000 == 0, // not a DLL
              let subsystem = number(start + 24 + 68, 2), [2, 3].contains(subsystem) else { return nil }
        is64 = machine == 0x8664
        hasWindows = subsystem == 2
    }
}

enum Search {
    static let helpers = #"(?i)unins|setup|install|redist|vc_?red|dxweb|directx|dotnet|crash|report|update|patch|helper|webhelper|cefprocess|subprocess|prereq|7z|config|settings|benchmark|register|activation|cleanup|easyanticheat|battleye|beservice"#
    static let folders: Set<String> = ["_commonredist", "commonredist", "redist", "redistributables", "_redist", "directx",
        "dotnet", "easyanticheat", "battleye", "__installer", "installer", "support", "prerequisites", "extras"]

    static func words(_ text: String) -> String { String(text.lowercased().filter { $0.isLetter || $0.isNumber }) }

    /// Folders that say nothing about the game.
    static let common: Set<String> = ["win64", "win32", "x64", "x86", "bin", "binaries", "release", "game", "engine"]

    /// The paths of all .exe files from a folder on. The kind of an entry comes with its name, so nothing else has to
    /// be read. Games have tens of thousands of files, and asking for each of them takes minutes on a slow disk.
    static func paths(in root: String) -> [String] {
        var found = [String](), waiting = [""]
        while let folder = waiting.popLast() {
            guard let handle = opendir(root + "/" + folder) else { continue }
            defer { closedir(handle) }
            while let entry = readdir(handle) {
                let name = withUnsafePointer(to: &entry.pointee.d_name) {
                    $0.withMemoryRebound(to: CChar.self, capacity: Int(entry.pointee.d_namlen) + 1) { String(cString: $0) }
                }
                guard !name.hasPrefix(".") else { continue }
                let path = folder.isEmpty ? name : folder + "/" + name
                if Int32(entry.pointee.d_type) == DT_DIR {
                    let depth = path.utf8.filter { $0 == UInt8(ascii: "/") }.count
                    if depth < 7, !folders.contains(name.lowercased()) { waiting.append(path) }
                } else if Int32(entry.pointee.d_type) == DT_REG, name.lowercased().hasSuffix(".exe") {
                    found.append(path)
                }
            }
        }
        return found
    }

    /// Finds the programs in a folder, the likely main one first. Helpers only count if there is nothing else.
    static func programs(in folder: URL) -> [Program] {
        var found = [(program: Program, isHelper: Bool)]()
        for path in paths(in: folder.path) {
            let url = folder.appendingPathComponent(path)
            guard let header = Header(url) else { continue }
            let name = url.deletingPathExtension().lastPathComponent
            let own = words(name), above = path.components(separatedBy: "/").dropLast()
            var score = -10 * above.count
            // The names of the folders above it say what the game is called.
            let near = ([folder.lastPathComponent] + above).map(words).filter { !common.contains($0) }
            if near.contains(own) { score += 50 }
            else if own.count > 2, near.contains(where: { $0.count > 2 && ($0.contains(own) || own.contains($0)) }) { score += 30 }
            if header.is64 { score += 5 }
            if !header.hasWindows { score -= 40 }
            for (word, cost) in [("server", 30), ("editor", 20), ("launcher", 10), ("tool", 20)] where own.contains(word) { score -= cost }
            score += min(10, ((try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0) >> 20)
            let isHelper = name.range(of: helpers, options: .regularExpression) != nil
            found.append((Program(path: path, url: url, score: score), isHelper))
        }
        let main = found.filter { !$0.isHelper }
        return (main.isEmpty ? found : main).map(\.program)
            .sorted { $0.score == $1.score ? $0.path.localizedStandardCompare($1.path) == .orderedAscending : $0.score > $1.score }
    }
}

struct Entry: Codable, Identifiable, Equatable {
    enum State { case ready, away, gone }
    var id = UUID()
    var name: String
    /// When this folder goes, so does the entry.
    var folder: String
    var program: String
    /// The name of its folder for drive C.
    var drive: String

    var icon: URL { Library.icons.appendingPathComponent(id.uuidString + ".ico") }
    /// The start of the names of its logs.
    var tag: String { "app-" + id.uuidString.prefix(8).lowercased() }

    /// Only files that are certainly not there are gone. Those on a disk that is not connected, or that macOS
    /// does not let us see, may come back.
    static func state(_ path: String) -> State {
        var about = stat()
        if lstat(path, &about) == 0 { return .ready }
        guard errno == ENOENT || errno == ENOTDIR else { return .away }
        let parts = path.components(separatedBy: "/")
        if parts.count > 3, parts[1] == "Volumes", lstat("/Volumes/" + parts[2], &about) != 0 { return .away }
        return .gone
    }
}

/// The programs that were added, in `library.json`.
struct Library: Equatable {
    static let file = support.appendingPathComponent("library.json")
    static let icons = support.appendingPathComponent("Icons")
    /// Names that engines leave in their programs.
    static let meaningless: Set<String> = ["bootstrappackagedgame", "unrealengine", "ue4game", "ue5game", "unityplayer", "electron",
                                           "game", "launcher", "application", "microsoftwindowsoperatingsystem"]
    var entries = [Entry]()

    static func load() -> Library {
        guard let data = try? Data(contentsOf: file) else { return Library() }
        return Library(entries: (try? JSONDecoder().decode([Entry].self, from: data)) ?? [])
    }
    func save() throws {
        try files.createDirectory(at: support, withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        try encoder.encode(entries).write(to: Self.file, options: .atomic)
    }

    /// Adds programs out of a folder. `about` returns the name of a program and saves its icon.
    mutating func add(_ programs: [Program], from folder: URL, about: (URL, URL) -> String?) {
        try? files.createDirectory(at: Self.icons, withIntermediateDirectories: true)
        for program in programs {
            let path = program.url.standardizedFileURL.path
            guard !entries.contains(where: { $0.program == path }) else { continue }
            // Several games in one folder each have a folder of their own in it.
            var own = folder.standardizedFileURL
            if programs.count > 1, let first = program.path.components(separatedBy: "/").first, first != program.path {
                own.appendPathComponent(first)
            }
            let stem = program.url.deletingPathExtension().lastPathComponent
            let isTaken = entries.contains { $0.drive.lowercased() == stem.lowercased() }
            var entry = Entry(name: "", folder: own.path, program: path, drive: isTaken ? stem + "-" + UUID().uuidString.prefix(8) : stem)
            let name = about(program.url, entry.icon)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let plain = Search.words(name)
            let isUseless = plain.isEmpty || Self.meaningless.contains(plain) || plain.contains("launcher") || plain == Search.words(stem)
            entry.name = isUseless ? own.lastPathComponent : name
            entries.append(entry)
        }
    }
    /// Takes out what was deleted. Returns whether something has changed.
    mutating func clean() -> Bool {
        let old = entries
        entries.removeAll { Entry.state($0.folder) == .gone || Entry.state($0.program) == .gone }
        for entry in old where !entries.contains(where: { $0.id == entry.id }) { try? files.removeItem(at: entry.icon) }
        return entries != old
    }
    mutating func remove(_ id: UUID) {
        guard let entry = entries.first(where: { $0.id == id }) else { return }
        try? files.removeItem(at: entry.icon)
        entries.removeAll { $0.id == id }
    }
}
