import AppKit
import SwiftUI
import UniformTypeIdentifiers

extension Failure {
    var text: String {
        switch self {
        case .invalid: return tr("The update did not pass verification.")
        case .unavailable: return tr("No release is available. Private ones need a signed-in GitHub CLI (gh).")
        case .running: return tr("Quit Steam first.")
        case .launch: return tr("It could not be started. Check that Steam and Rosetta are installed.")
        case .timeout: return tr("Steam is still running. Quit it and try again.")
        case .missingSteam: return tr("Install Steam and sign in once first.")
        case .invalidGames: return tr("Use App IDs or links to the Steam store.")
        case .trace: return tr("The trace filter is not valid.")
        case .noPrograms: return tr("There are no Windows programs in this folder.")
        }
    }
}

struct Choice {
    let folder: URL
    let programs: [Program]
}

@MainActor final class Model: ObservableObject {
    @Published var prefs = Preferences((try? String(contentsOf: Preferences.file, encoding: .utf8)) ?? "")
    @Published var engine = Engine.current()
    @Published var update: Update?
    @Published var busy = false
    @Published var notice = ""
    @Published var problem = ""
    @Published var sessions = [Session]()
    @Published var selected: URL?
    @Published var report = ""
    @Published var running = false
    @Published var configured = false
    @Published var library = Library.load()
    /// Entries on disks that are not connected.
    @Published var away = Set<UUID>()
    @Published var games = [UUID: Process]()
    @Published var choice: Choice?
    private var icons = [UUID: NSImage]()

    var steam: NSRunningApplication? {
        #if LAUNCHER_TESTS
        return nil
        #else
        return NSWorkspace.shared.runningApplications.first {
            $0.executableURL?.lastPathComponent == "steam_osx" && !$0.isTerminated
        }
        #endif
    }
    func refresh() {
        running = steam != nil
        configured = files.isExecutableFile(atPath: tool.path)
        tidy()
    }

    func save() throws {
        let contents = try prefs.serialized()
        try files.createDirectory(at: support, withIntermediateDirectories: true)
        try contents.write(to: Preferences.file, atomically: true, encoding: .utf8)
    }
    func persist() {
        do {
            try save()
            notice = tr("Saved. Applies to the next launch.")
        } catch { show(error) }
    }
    func show(_ error: Error) {
        notice = ""
        problem = (error as? Failure)?.text ?? tr("Check permissions and the connection.")
    }

    func perform(_ work: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        busy = true
        notice = ""
        Task {
            defer { busy = false; refresh() }
            do { try await work() } catch { show(error) }
        }
    }

    // --- Programs of the user ---

    /// Entries whose folder or program was deleted go.
    func tidy() {
        var new = library
        if new.clean() { keep(new) }
        let gone = Set(library.entries.filter { Entry.state($0.program) == .away }.map(\.id))
        if gone != away { away = gone }
    }
    private func keep(_ new: Library) {
        library = new
        do { try new.save() } catch { show(error) }
    }
    func icon(_ entry: Entry) -> NSImage? {
        if let known = icons[entry.id] { return known }
        guard let image = NSImage(contentsOf: entry.icon), let best = image.representations.max(by: { $0.pixelsWide < $1.pixelsWide })
            else { return nil }
        // An .ico file has many sizes, and macOS would take a small one.
        let biggest = NSImage(size: NSSize(width: best.pixelsWide, height: best.pixelsHigh))
        biggest.addRepresentation(best)
        icons[entry.id] = biggest
        return biggest
    }

    func pick() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.allowedContentTypes = [UTType(filenameExtension: "exe")].compactMap { $0 }
        panel.prompt = tr("Add")
        if panel.runModal() == .OK, let url = panel.url { search(url) }
    }
    func search(_ url: URL) {
        perform { [self] in
            var isFolder: ObjCBool = false
            guard files.fileExists(atPath: url.path, isDirectory: &isFolder) else { throw Failure.noPrograms }
            if !isFolder.boolValue {
                guard url.pathExtension.lowercased() == "exe", Header(url) != nil else { throw Failure.noPrograms }
                return try await insert([Program(path: url.lastPathComponent, url: url, score: 0)], from: url.deletingLastPathComponent())
            }
            notice = tr("Looking for programs…")
            let found = await Task.detached { Search.programs(in: url) }.value
            notice = ""
            guard !found.isEmpty else { throw Failure.noPrograms }
            if found.count == 1 { try await insert(found, from: url) } else { choice = Choice(folder: url, programs: found) }
        }
    }
    func add(_ programs: [Program], from folder: URL) {
        choice = nil
        perform { [self] in try await insert(programs, from: folder) }
    }
    private func insert(_ programs: [Program], from folder: URL) async throws {
        let path = engine.url, old = library
        let new = await Task.detached {
            var new = old
            new.add(programs, from: folder) { program, icon in
                (try? run(path, ["--about", program.path, icon.path], output: true)).map { String(decoding: $0, as: UTF8.self) }
            }
            return new
        }.value
        library = new
        try new.save()
    }
    func rename(_ id: UUID, _ name: String) {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, let i = library.entries.firstIndex(where: { $0.id == id }) else { return }
        var new = library
        new.entries[i].name = name
        keep(new)
    }
    /// Its files and saved games stay.
    func forget(_ entry: Entry) {
        var new = library
        new.remove(entry.id)
        icons[entry.id] = nil
        keep(new)
    }

    func start(_ entry: Entry) {
        tidy()
        guard library.entries.contains(entry), !away.contains(entry.id), games[entry.id] == nil else { return }
        do {
            try save()
            let process = Process()
            process.executableURL = engine.url
            process.arguments = ["--app", entry.program]
            process.currentDirectoryURL = URL(fileURLWithPath: entry.program).deletingLastPathComponent()
            var environment = ProcessInfo.processInfo.environment
            environment["__CFBundleIdentifier"] = nil // ours, not that of the program
            environment["HOME"] = home.path
            environment["SUTTUNG_DRIVE"] = support.appendingPathComponent("games/\(entry.drive)/drive_c").path
            process.environment = environment
            process.standardInput = FileHandle.nullDevice
            let log = try Session.file(for: entry)
            process.standardOutput = log
            process.standardError = log
            process.terminationHandler = { ended in
                let isBad = ended.terminationReason == .uncaughtSignal || ended.terminationStatus == 127
                Task { @MainActor in self.ended(entry, isBad: isBad) }
            }
            try process.run()
            games[entry.id] = process
            notice = ""
        } catch { show(error) }
    }
    private var stopped = Set<UUID>()
    private func ended(_ entry: Entry, isBad: Bool) {
        games[entry.id] = nil
        if stopped.remove(entry.id) == nil, isBad { notice = entry.name + ": " + tr("closed with an error. See Diagnostics.") }
    }
    func stop(_ entry: Entry) {
        guard let process = games[entry.id], process.isRunning else { return }
        stopped.insert(entry.id)
        kill(process.processIdentifier, SIGKILL)
    }

    // --- Steam ---

    func launch(remove: Bool = false, restart: Bool = false) {
        perform { [self] in
            var outcome = "launch failed"
            defer { if !remove { Session.record(version: engine.version, outcome: outcome) } }
            let args: [String]
            if remove {
                args = ["steam", "--remove"]
            } else {
                let root = home.appendingPathComponent("Library/Application Support/Steam")
                guard files.fileExists(atPath: root.appendingPathComponent("config/config.vdf").path),
                      files.fileExists(atPath: root.appendingPathComponent("Steam.AppBundle/Steam/Contents/MacOS").path)
                    else {
                        outcome = "installation or configuration missing"
                        throw Failure.missingSteam
                    }
                try save()
                args = ["steam"] + (try prefs.gameIDs())
            }
            if let app = steam {
                guard restart, app.terminate() else { throw Failure.running }
                notice = tr("Waiting for Steam to quit…")
                for _ in 0..<120 {
                    if steam == nil { break }
                    try await Task.sleep(nanoseconds: 500_000_000)
                }
                guard steam == nil else {
                    outcome = "shutdown timeout"
                    throw Failure.timeout
                }
            }
            let path = engine.url
            notice = remove ? "" : tr("Starting Steam…")
            _ = try await Task.detached { try run(path, args) }.value
            outcome = "launch requested"
            notice = remove ? tr("Steam support is off.") : tr("Steam is starting. Choose a game in your library.")
        }
    }

    func check() {
        perform { [self] in
            update = nil
            notice = tr("Checking…")
            let data = try await Update.request()
            update = try Update.parse(data, current: engine.version)
            notice = update == nil ? tr("You have the latest version.") : ""
        }
    }

    /// Looks for a new version once at the start, without a word if there is none or no network.
    func checkQuietly() async {
        guard update == nil, let data = try? await Update.request(),
              let found = try? Update.parse(data, current: engine.version) else { return }
        update = found
    }

    func install(_ release: Update) {
        perform { [self] in
            notice = tr("Downloading and verifying…")
            let bytes = try await Update.request(asset: release.id)
            try await Task.detached { try release.install(bytes) }.value
            engine = Engine.current()
            update = nil
            notice = tr("Updated. Applies to the next launch.")
        }
    }

    // --- Diagnostics ---

    func title(_ session: Session) -> String {
        if session.game == "Steam" { return "Steam" }
        if session.game.hasPrefix("app-") { return library.entries.first { $0.tag == session.game }?.name ?? "Windows" }
        return "Steam " + session.game
    }
    func reload() {
        sessions = Session.list(in: logFolder)
        if !sessions.contains(where: { $0.id == selected }) { selected = sessions.first?.id }
        preview()
    }
    func preview() {
        report = ""
        guard let session = sessions.first(where: { $0.id == selected }) else { return }
        Task {
            let text = await Task.detached { try? session.report() }.value
            if session.id == selected { report = text ?? "" }
        }
    }
    func export() {
        let snapshot = report
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "Suttung-report.txt"
        if panel.runModal() == .OK, let url = panel.url {
            do { try snapshot.write(to: url, atomically: true, encoding: .utf8) } catch { show(error) }
        }
    }
}
