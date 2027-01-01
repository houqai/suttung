import AppKit
import SwiftUI
import CryptoKit

@main struct Tests {
    @MainActor static func main() async throws {
        let engine = URL(fileURLWithPath: CommandLine.arguments[1])
        let bytes = try Data(contentsOf: engine)
        let version = String(decoding: try run(engine, ["--version"], output: true), as: UTF8.self)
            .split(separator: " ").last!.trimmingCharacters(in: .whitespacesAndNewlines)
        let fallback = Engine(version: "0.0.0", url: engine)
        let digest = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        let json = """
        {"tag_name":"v\(version)","assets":[{"name":"\(engineName)","id":1,"size":\(bytes.count),"digest":"sha256:\(digest)"}]}
        """
        let metadata = Data(json.utf8)
        let update = try Update.parse(metadata, current: fallback.version)!
        let same = try Update.parse(metadata, current: version)
        assert(same == nil && versionParts("1.02.0") == nil && versionParts("../2.3") == nil)
        assert((try? Update.parse(Data(json.replacingOccurrences(of: digest, with: "bad").utf8),
                                  current: fallback.version)) == nil)
        try files.createDirectory(at: tool.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("old".utf8).write(to: tool)
        var broken = bytes
        broken[9] ^= 1
        do {
            try update.install(broken)
            fatalError("Modified binary accepted")
        } catch Failure.invalid {}
        assert((try? Data(contentsOf: tool)) == Data("old".utf8))
        try update.install(bytes)
        assert(Engine.current(fallback: fallback).version == version)
        assert((try? Data(contentsOf: tool)) == bytes)
        if CommandLine.arguments.contains("--check-release") {
            let remote = try await Update.request()
            let release = try Update.parse(remote, current: fallback.version)!
            guard release.digest == update.digest, release.size == bytes.count else { throw Failure.invalid }
            let download = try await Update.request(asset: release.id)
            try release.install(download)
            assert(download == bytes)
            print("GitHub release verified")
        }
        var p = Preferences("SUTTUNG_RETINA=0\nGUNNLOD_HUD=1\nDYLD_INSERT_LIBRARIES=x")
        p.games = "480, https://store.steampowered.com/app/3527290/PEAK/"
        assert((try? p.gameIDs()) == ["480", "3527290"])
        p.trace = "+GetCursorPos"
        let contents = try p.serialized()
        assert(Preferences(contents).switches == ["SUTTUNG_RETINA", "GUNNLOD_HUD"])
        try contents.write(to: Preferences.file, atomically: true, encoding: .utf8)
        p.games = "--remove"
        assert((try? p.gameIDs()) == nil)
        p.trace = "$(id)"
        p.games = ""
        assert((try? p.serialized()) == nil)
        try files.createDirectory(at: logFolder, withIntermediateDirectories: true)
        let sample = """
        suttung: version \(version) switches GUNNLOD_TIMES,SUTTUNG_TRACE,SECRET
        login=secret /Users/example 12345678901234567
        suttung: missing KERNEL32.dll!Example (looked up) /Users/private
        suttung: called unimplemented function CRYPT32.dll!CertAddEncodedCertificateToStore
        suttung: unhandled exception 0xc0000005 at /Users/private
        gunnlod: 78.1 fps, private
        suttung: Schannel trust error -123, revocation true secret
        suttung: the program was late with 20 of 80 frames of sound
        """
        let log = logFolder.appendingPathComponent("steam-480.log")
        try sample.write(to: log, atomically: true, encoding: .utf8)
        let sessions = Session.list(in: logFolder)
        assert(sessions.count == 1)
        let report = try sessions[0].report()
        assert(report.contains("trust error -123") && report.contains("20 of 80 frames"))
        for word in ["Runtime " + version, "Example", "CertAddEncodedCertificateToStore", "0xc0000005", "78.1 fps"] {
            assert(report.contains(word), word)
        }
        for word in ["secret", "Users", "private", "12345678901234567", "SECRET"] { assert(!report.contains(word)) }

        _ = NSApplication.shared
        NSApp.setActivationPolicy(.prohibited)
        assert(logo != nil)
        for (english, all) in Language.texts {
            assert(all.count == Language.allCases.count && !all.contains(""), "\(english): \(all.count) languages")
        }
        // Every text in the code has to be in the list.
        let sources = URL(fileURLWithPath: ProcessInfo.processInfo.environment["LAUNCHER_TEXTS"]!).deletingLastPathComponent()
        let call = try NSRegularExpression(pattern: #"(?:tr\(|option\("[A-Z_]+", )"([^"]+)"|\["(Library)", "(Settings)", "(Diagnostics)"\]"#)
        var used = Set<String>()
        for name in ["App.swift", "Model.swift"] {
            let code = try String(contentsOf: sources.appendingPathComponent(name), encoding: .utf8)
            for match in call.matches(in: code, range: NSRange(code.startIndex..., in: code)) {
                for i in 1..<match.numberOfRanges { if let r = Range(match.range(at: i), in: code) { used.insert(String(code[r])) } }
            }
        }
        assert(used == Set(Language.texts.keys), "\(used.symmetricDifference(Language.texts.keys))")
        assert(Language.best(for: ["xx", "zh-Hant-TW"]) == .zhHant && Language.best(for: ["zh-CN"]) == .zhHans)
        assert(Language.best(for: ["pt-BR", "ru"]) == .pt && Language.best(for: ["xx"]) == .en)

        let model = Model()
        model.engine = Engine(version: version, url: engine)
        func idle() async throws { for _ in 0..<1000 where model.busy { try await Task.sleep(nanoseconds: 10_000_000) } }

        // A folder with several programs: helpers and files that are not programs do not count.
        let folder = home.appendingPathComponent("My Game")
        model.search(folder)
        try await idle()
        assert(model.choice?.programs.map(\.path) == ["bin/MyGame.exe", "bin/Other.exe"], "\(String(describing: model.choice))")
        model.add(Array(model.choice!.programs.prefix(1)), from: folder)
        try await idle()
        let entry = model.library.entries[0]
        assert(model.choice == nil && model.library.entries.count == 1 && entry.name == "My Game" && entry.drive == "MyGame")
        assert(Library.load().entries == [entry])
        model.add([Program(path: "bin/MyGame.exe", url: folder.appendingPathComponent("bin/MyGame.exe"), score: 0)], from: folder)
        try await idle()
        assert(model.library.entries.count == 1)
        model.rename(entry.id, "  Renamed ")
        let renamed = model.library.entries[0]
        assert(renamed.name == "Renamed")
        model.start(renamed)
        assert(model.games.count == 1 && model.problem.isEmpty, model.problem)
        for _ in 0..<3000 where !model.games.isEmpty { try await Task.sleep(nanoseconds: 10_000_000) }
        assert(model.games.isEmpty && model.notice.isEmpty, model.notice)
        let own = Session.list(in: logFolder).first { $0.game == renamed.tag }!
        let ownReport = try own.report()
        assert(ownReport.contains("Windows program") && ownReport.contains("Runtime " + version) && !ownReport.contains("Renamed"))
        assert(model.title(own) == "Renamed")
        assert(Entry.state("/Volumes/No such disk/Game/a.exe") == .away && Entry.state(home.path + "/none/a.exe") == .gone)
        let second = Entry(name: "Away", folder: "/Volumes/No such disk/Game", program: "/Volumes/No such disk/Game/a.exe", drive: "a")
        model.library.entries.append(second)
        model.tidy()
        assert(model.library.entries.count == 2 && model.away == [second.id])
        let shown = model.library

        model.selected = Session.list(in: logFolder).first { $0.game == "480" }!.id
        model.reload()
        for _ in 0..<100 where model.report.isEmpty { try await Task.sleep(nanoseconds: 10_000_000) }
        assert(model.report == report)
        UserDefaults.standard.set("ru", forKey: "language")
        assert(tr("Library") == "Библиотека")
        for page in Page.allCases {
            let view = NSHostingView(rootView: Panel(model: model, page: page))
            view.frame = NSRect(x: 0, y: 0, width: 760, height: 540)
            view.layoutSubtreeIfNeeded()
            if page == .logs {
                try await Task.sleep(nanoseconds: 100_000_000)
                view.layoutSubtreeIfNeeded()
                assert(model.report == report)
            }
            let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds)!
            view.cacheDisplay(in: view.bounds, to: bitmap)
            try bitmap.representation(using: .png, properties: [:])!.write(to:
                home.appendingPathComponent("page-\(page.rawValue).png"))
        }
        // When the folder goes, so does the entry. The one on the other disk stays.
        assert(shown == model.library)
        try files.removeItem(at: folder)
        model.tidy()
        assert(model.library.entries == [second] && Library.load().entries == [second])
        model.forget(second)
        assert(Library.load().entries.isEmpty)

        let fake = home.appendingPathComponent("mock")
        let steam = home.appendingPathComponent("Library/Application Support/Steam")
        for path in ["Steam.AppBundle/Steam/Contents/MacOS", "config"] {
            try files.createDirectory(at: steam.appendingPathComponent(path), withIntermediateDirectories: true)
        }
        try Data().write(to: steam.appendingPathComponent("config/config.vdf"))
        try "#!/bin/sh\ntest \"$*\" = 'steam 480 3527290'\n".write(to: fake, atomically: true, encoding: .utf8)
        try files.setAttributes([.posixPermissions: 0o755], ofItemAtPath: fake.path)
        model.engine = Engine(version: version, url: fake)
        model.launch()
        for _ in 0..<100 where model.busy { try await Task.sleep(nanoseconds: 10_000_000) }
        assert(!model.busy && model.problem.isEmpty)
        let latest = Session.list(in: logFolder).first!
        let launch = try latest.report()
        assert(launch.contains("Steam launch requested"))
        print("Preferences, reports, update, languages, library, panels and mock launch passed")
    }
}
