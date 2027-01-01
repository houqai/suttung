import Foundation

/// The languages of the launcher. Their order is that of the lines in `Texts.txt`.
enum Language: String, CaseIterable {
    case en, ru, uk, de, fr, es, pt, it, pl, tr, zhHans = "zh-Hans", zhHant = "zh-Hant", ja, ko

    var title: String {
        switch self {
        case .en: return "English"
        case .ru: return "Русский"
        case .uk: return "Українська"
        case .de: return "Deutsch"
        case .fr: return "Français"
        case .es: return "Español"
        case .pt: return "Português"
        case .it: return "Italiano"
        case .pl: return "Polski"
        case .tr: return "Türkçe"
        case .zhHans: return "简体中文"
        case .zhHant: return "繁體中文"
        case .ja: return "日本語"
        case .ko: return "한국어"
        }
    }

    /// The best one for a list of languages as in the settings of macOS.
    static func best(for wanted: [String]) -> Language {
        for name in wanted {
            if name.hasPrefix("zh") {
                return ["Hant", "TW", "HK", "MO"].contains(where: name.contains) ? .zhHant : .zhHans
            }
            if let found = Language(rawValue: String(name.prefix(while: { $0 != "-" && $0 != "_" }))) { return found }
        }
        return .en
    }
    static let ofSystem = best(for: Locale.preferredLanguages)
    static var current: Language {
        UserDefaults.standard.string(forKey: "language").flatMap(Language.init) ?? ofSystem
    }

    /// Groups of lines: the English text, then the same in the other languages.
    static let texts: [String: [String]] = {
        #if LAUNCHER_TESTS
        let file: URL? = URL(fileURLWithPath: ProcessInfo.processInfo.environment["LAUNCHER_TEXTS"]!)
        #else
        let file = Bundle.main.url(forResource: "Texts", withExtension: "txt")
        #endif
        return parse((try? String(contentsOf: file ?? URL(fileURLWithPath: "/"), encoding: .utf8)) ?? "")
    }()
    static func parse(_ contents: String) -> [String: [String]] {
        var all = [String: [String]]()
        for group in contents.components(separatedBy: "\n\n") {
            let lines = group.split(separator: "\n").map(String.init)
            if let english = lines.first { all[english] = lines }
        }
        return all
    }
}

/// Translates an English text. One without a translation stays English.
func tr(_ english: String) -> String {
    let index = Language.allCases.firstIndex(of: Language.current)!
    guard let all = Language.texts[english], index < all.count else { return english }
    return all[index]
}
