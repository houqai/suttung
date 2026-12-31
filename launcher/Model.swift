import AppKit
import SwiftUI

func tr(_ english: String, _ russian: String) -> String {
    let language = UserDefaults.standard.string(forKey: "language") ?? Locale.preferredLanguages.first ?? "en"
    return language.hasPrefix("ru") ? russian : english
}

extension Failure {
    var text: String {
        switch self {
        case .invalid: return tr("Update verification failed.", "Обновление не прошло проверку.")
        case .unavailable:
            return tr("Release unavailable. Private releases require access and a signed-in GitHub CLI (gh).",
                      "Релиз недоступен. Для закрытого репозитория нужны доступ и вход через GitHub CLI (gh).")
        case .running: return tr("Quit Steam first.", "Сначала закройте Steam.")
        case .launch: return tr("Launch failed. Check Steam and Rosetta installation.",
                                "Не удалось запустить Steam. Проверьте установку Steam и Rosetta.")
        case .timeout: return tr("Steam is still running. Quit it and try again.",
                                 "Steam ещё работает. Закройте его и попробуйте снова.")
        case .missingSteam: return tr("Install Steam and sign in once before using Suttung.",
                                      "Сначала установите Steam и войдите в свой аккаунт.")
        case .invalidGames: return tr("Use numeric App IDs or Steam store links.",
                                      "Укажите номера игр или ссылки на магазин Steam.")
        case .trace: return tr("Check the trace filter.", "Проверьте фильтр трассировки.")
        }
    }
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
    }

    func save() throws {
        let contents = try prefs.serialized()
        try files.createDirectory(at: support, withIntermediateDirectories: true)
        try contents.write(to: Preferences.file, atomically: true, encoding: .utf8)
    }
    func persist() {
        do {
            try save()
            notice = tr("Saved for the next game launch.", "Сохранено для следующего запуска игры.")
        } catch { show(error) }
    }
    func show(_ error: Error) {
        notice = ""
        problem = (error as? Failure)?.text ?? tr("Operation failed. Check permissions and connectivity.",
                                                  "Операция не выполнена. Проверьте права доступа и сеть.")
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
                        outcome = "Steam installation or configuration missing"
                        throw Failure.missingSteam
                    }
                try save()
                args = ["steam"] + (try prefs.gameIDs())
            }
            if let app = steam {
                guard restart, app.terminate() else { throw Failure.running }
                notice = tr("Waiting for Steam to quit…", "Ждём завершения Steam…")
                for _ in 0..<120 {
                    if steam == nil { break }
                    try await Task.sleep(nanoseconds: 500_000_000)
                }
                guard steam == nil else {
                    outcome = "Steam shutdown timeout"
                    throw Failure.timeout
                }
            }
            let path = engine.url
            notice = remove ? tr("Removing the tool…", "Отключаем режим…") : tr("Starting Steam…", "Запускаем Steam…")
            _ = try await Task.detached { try run(path, args) }.value
            outcome = "launch requested"
            notice = remove ? tr("Compatibility mode is off.", "Режим совместимости отключён.")
                            : tr("Steam launch requested. Choose a game in your library.",
                                 "Steam запускается. Выберите игру в библиотеке.")
        }
    }

    func check() {
        perform { [self] in
            update = nil
            notice = tr("Checking GitHub…", "Проверяем GitHub…")
            let data = try await Update.request()
            update = try Update.parse(data, current: engine.version)
            notice = update == nil ? tr("You have the latest version.", "Установлена последняя версия.") : ""
        }
    }

    func install(_ release: Update) {
        perform { [self] in
            notice = tr("Downloading and verifying…", "Скачиваем и проверяем…")
            let bytes = try await Update.request(asset: release.id)
            try await Task.detached { try release.install(bytes) }.value
            engine = Engine.current()
            update = nil
            notice = tr("Updated. New games will use this version.", "Обновлено. Новые запуски используют эту версию.")
        }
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
