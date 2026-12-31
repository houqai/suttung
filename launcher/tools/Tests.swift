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
        NSApp.applicationIconImage = NSImage(contentsOf: engine.deletingLastPathComponent()
            .appendingPathComponent("Suttung.app/Contents/Resources/Suttung.icns"))
        let model = Model()
        model.engine = Engine(version: version, url: engine)
        model.reload()
        for _ in 0..<100 where model.report.isEmpty { try await Task.sleep(nanoseconds: 10_000_000) }
        assert(model.report == report)
        UserDefaults.standard.set("ru", forKey: "language")
        for page in Page.allCases {
            let view = NSHostingView(rootView: Panel(model: model, page: page))
            view.frame = NSRect(x: 0, y: 0, width: 830, height: 600)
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
        print("Preferences, reports, update, four panels and mock launch passed")
    }
}
