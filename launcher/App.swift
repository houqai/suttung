import Combine
import SwiftUI
import UniformTypeIdentifiers

enum Page: Int, CaseIterable {
    case library, settings, logs
    var title: String { tr(["Library", "Settings", "Diagnostics"][rawValue]) }
}

/// The logo, which is also in the icon of the launcher.
let logo: NSImage? = {
    #if LAUNCHER_TESTS
    return NSImage(contentsOfFile: ProcessInfo.processInfo.environment["LAUNCHER_LOGO"]!)
    #else
    return Bundle.main.url(forResource: "Logo", withExtension: "svg").flatMap(NSImage.init(contentsOf:))
    #endif
}()

/// Black on white, or the other way round in dark mode.
struct Solid: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.fontWeight(.medium).padding(.horizontal, 14).padding(.vertical, 7)
            .foregroundStyle(Color(nsColor: .windowBackgroundColor))
            .background(Color.primary.opacity(configuration.isPressed ? 0.7 : 1), in: RoundedRectangle(cornerRadius: 8))
            .opacity(isEnabled ? 1 : 0.35)
    }
}

struct Panel: View {
    @ObservedObject var model: Model
    @State var page: Page = .library
    @State private var restart = false
    @State private var remove = false
    @State private var advanced = false
    @State private var isTarget = false
    @State private var renamed: Entry?
    @State private var newName = ""
    @AppStorage("language") private var language = Language.ofSystem.rawValue
    private let clock = Timer.publish(every: 3, on: .main, in: .common).autoconnect()

    var body: some View {
        VStack(spacing: 0) {
            header
            Group {
                switch page {
                case .library: library
                case .settings: settings
                case .logs: logs
                }
            }.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            if model.busy || !model.notice.isEmpty {
                HStack(spacing: 8) {
                    if model.busy { ProgressView().controlSize(.small) }
                    Text(model.notice).foregroundStyle(.secondary)
                    Spacer()
                }.font(.callout).padding(.horizontal, 28).padding(.vertical, 12)
            }
        }
        .frame(minWidth: 680, minHeight: 480)
        .background(Color(nsColor: .windowBackgroundColor))
        .id(language) // all texts change
        .onAppear { model.refresh() }
        .onReceive(clock) { _ in if NSApp.isActive { model.tidy() } }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in model.refresh() }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didLaunchApplicationNotification)) {
            _ in model.refresh()
        }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didTerminateApplicationNotification)) {
            _ in model.refresh()
        }
        .alert(tr("Something went wrong"),
               isPresented: Binding(get: { !model.problem.isEmpty }, set: { if !$0 { model.problem = "" } })) {
            Button("OK") { model.problem = "" }
        } message: { Text(model.problem) }
    }

    var header: some View {
        HStack(spacing: 22) {
            if let logo { Image(nsImage: logo).resizable().scaledToFit().frame(height: 26).accessibilityLabel("Suttung") }
            ForEach(Page.allCases, id: \.rawValue) { item in
                Button(item.title) {
                    page = item
                    model.notice = ""
                }.buttonStyle(.plain).fontWeight(page == item ? .semibold : .regular)
                    .foregroundStyle(page == item ? .primary : .secondary)
            }
            Spacer()
            if let release = model.update, page != .settings {
                Button(tr("Install") + " \(release.version)") { model.install(release) }.buttonStyle(.bordered).disabled(model.busy)
            }
        }.padding(.horizontal, 28).padding(.top, 34).padding(.bottom, 18)
    }

    // --- Library ---

    var library: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Text("Steam").fontWeight(.semibold)
                Text(model.running ? tr("Running") : tr("Closed")).foregroundStyle(.secondary)
                Spacer()
                Button(model.running ? tr("Restart with Suttung") : tr("Start Steam")) {
                    model.refresh()
                    if model.running { restart = true } else { model.launch() }
                }.buttonStyle(Solid()).disabled(model.busy)
                .help(tr("Always start Steam here while Windows games are installed. Otherwise it may delete their files."))
                .alert(tr("Restart Steam?"), isPresented: $restart) {
                    Button(tr("Restart")) { model.launch(restart: true) }
                    Button(tr("Cancel"), role: .cancel) {}
                } message: { Text(tr("Finish games first. Downloads may pause.")) }
            }.padding(.horizontal, 28).padding(.bottom, 16)
            Divider().padding(.horizontal, 28)
            if model.library.entries.isEmpty {
                VStack(spacing: 14) {
                    Text(tr("Add a folder with a Windows game or app")).foregroundStyle(.secondary)
                    Button(tr("Add…")) { model.pick() }.buttonStyle(.bordered).controlSize(.large).disabled(model.busy)
                }.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 104, maximum: 130), spacing: 14, alignment: .top)], spacing: 18) {
                        ForEach(model.library.entries) { tile($0) }
                        addTile
                    }.padding(24)
                }
            }
        }
        .contentShape(Rectangle())
        .background(isTarget ? Color.primary.opacity(0.06) : .clear)
        .onDrop(of: [.fileURL], isTargeted: $isTarget) { items in
            guard let item = items.first else { return false }
            _ = item.loadObject(ofClass: URL.self) { url, _ in
                if let url { Task { @MainActor in model.search(url) } }
            }
            return true
        }
        .sheet(isPresented: Binding(get: { model.choice != nil }, set: { if !$0 { model.choice = nil } })) {
            if let choice = model.choice { Chooser(model: model, choice: choice) }
        }
        .alert(tr("Rename"), isPresented: Binding(get: { renamed != nil }, set: { if !$0 { renamed = nil } })) {
            TextField("", text: $newName)
            Button(tr("Save")) { if let renamed { model.rename(renamed.id, newName) } }
            Button(tr("Cancel"), role: .cancel) {}
        }
    }

    func tile(_ entry: Entry) -> some View {
        let isRunning = model.games[entry.id] != nil, isAway = model.away.contains(entry.id)
        return Button { model.start(entry) } label: {
            VStack(spacing: 8) {
                Group {
                    if let icon = model.icon(entry) {
                        Image(nsImage: icon).resizable().interpolation(.high).scaledToFit()
                    } else {
                        Text(String(entry.name.prefix(1)).uppercased()).font(.system(size: 28, weight: .semibold))
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                            .background(Color.primary.opacity(0.08), in: RoundedRectangle(cornerRadius: 14))
                    }
                }.frame(width: 64, height: 64)
                Text(entry.name).lineLimit(2).multilineTextAlignment(.center)
                if isRunning || isAway {
                    Text(isRunning ? tr("Running") : tr("Disk not connected")).font(.caption).foregroundStyle(.secondary)
                }
            }.frame(maxWidth: .infinity).padding(.vertical, 6).contentShape(Rectangle()).opacity(isAway ? 0.7 : 1)
        }
        .buttonStyle(.plain).disabled(isAway || isRunning).help(entry.program)
        .contextMenu {
            if isRunning { Button(tr("Force quit")) { model.stop(entry) } } else { Button(tr("Open")) { model.start(entry) }.disabled(isAway) }
            Button(tr("Show in Finder")) { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: entry.program)]) }
            Button(tr("Rename")) { newName = entry.name; renamed = entry }
            Divider()
            Button(tr("Remove from library")) { model.forget(entry) }.disabled(isRunning)
        }
    }
    var addTile: some View {
        Button { model.pick() } label: {
            VStack(spacing: 8) {
                Image(systemName: "plus").font(.system(size: 22, weight: .light)).frame(width: 64, height: 64)
                    .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Color.primary.opacity(0.25), lineWidth: 1))
                Text(tr("Add…"))
            }.foregroundStyle(.secondary).frame(maxWidth: .infinity).padding(.vertical, 6).contentShape(Rectangle())
        }.buttonStyle(.plain).disabled(model.busy)
    }

    // --- Settings ---

    func option(_ name: String, _ title: String) -> some View {
        let inverted = Preferences.inverted.contains(name)
        return Toggle(tr(title), isOn: Binding(get: { model.prefs.switches.contains(name) != inverted },
            set: { value in
                if value != inverted { model.prefs.switches.insert(name) } else { model.prefs.switches.remove(name) }
                model.persist()
            })).help(name)
    }

    var settings: some View {
        Form {
            Section {
                Picker(tr("Language"), selection: $language) {
                    ForEach(Language.allCases, id: \.rawValue) { Text($0.title).tag($0.rawValue) }
                }
                LabeledContent("Suttung \(model.engine.version)") {
                    if let release = model.update {
                        Button(tr("Install") + " \(release.version) (" +
                               ByteCountFormatter.string(fromByteCount: Int64(release.size), countStyle: .file) + ")") {
                            model.install(release)
                        }.disabled(model.busy)
                    } else {
                        Button(tr("Check for updates")) { model.check() }.disabled(model.busy)
                    }
                }
            }
            Section(tr("Games")) {
                option("GUNNLOD_HUD", "Show FPS and load")
                option("SUTTUNG_RETINA", "Retina resolution")
                option("GUNNLOD_RAYS", "Ray tracing")
                option("SUTTUNG_SOFTWARE_CURSOR", "Software cursor in full screen")
            }
            Section {
                TextField(tr("More games"), text: $model.prefs.games, prompt: Text(tr("App IDs or store links")))
                    .onSubmit { model.persist() }
                Button(tr("Turn off Steam support…")) { remove = true }
                    .disabled(model.busy || model.running || !model.configured)
                    .alert(tr("Turn off Steam support?"), isPresented: $remove) {
                        Button(tr("Turn off"), role: .destructive) { model.launch(remove: true) }
                        Button(tr("Cancel"), role: .cancel) {}
                    } message: { Text(tr("Steam may delete the files of Windows games when it starts normally.")) }
            } header: { Text("Steam") } footer: {
                Text(tr("Windows-only games are added automatically. Separate others with commas.")).foregroundStyle(.secondary)
            }
            Section {
                DisclosureGroup(tr("For troubleshooting"), isExpanded: $advanced) {
                    option("GUNNLOD_TIMES", "Log frame times")
                    option("SUTTUNG_MISSING", "Log missing Windows functions")
                    option("SUTTUNG_SOUND", "Log audio gaps")
                    option("SUTTUNG_TLS", "Log secure connections")
                    option("MTL_DEBUG_LAYER", "Metal validation")
                    option("GUNNLOD_DUMP", "Log shaders")
                    option("GUNNLOD_FRAMES", "Save a picture every second")
                    option("SUTTUNG_WATCH", "Log reads of system DLLs")
                    option("SUTTUNG_FIELDS", "Log thread fields on a crash")
                    TextField("SUTTUNG_TRACE", text: $model.prefs.trace, prompt: Text(verbatim: "+GetCursorPos,+Device::*"))
                        .onSubmit { model.persist() }
                }
            }
        }.formStyle(.grouped).scrollContentBackground(.hidden).padding(.horizontal, 8)
    }

    // --- Diagnostics ---

    var logs: some View {
        VStack(alignment: .leading, spacing: 14) {
            if model.sessions.isEmpty {
                Text(tr("Reports appear here after the first launch.")).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                Picker(tr("Launch"), selection: $model.selected) {
                    ForEach(model.sessions) { item in
                        Text("\(model.title(item))  ·  \(item.date.formatted())").tag(Optional(item.id))
                    }
                }.labelsHidden().onChange(of: model.selected) { _ in model.preview() }
                ScrollView {
                    Text(model.report).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(14)
                }.background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 10))
                HStack {
                    Button(tr("Open logs")) { NSWorkspace.shared.open(logFolder) }
                        .help(tr("Raw logs may contain personal data. Share only the report."))
                    Spacer()
                    ShareLink(item: model.report) { Text(tr("Share")) }.disabled(model.report.isEmpty)
                    Button(tr("Save report…")) { model.export() }.buttonStyle(Solid()).disabled(model.report.isEmpty)
                }
            }
        }.padding(.horizontal, 28).padding(.bottom, 24).onAppear { model.reload() }
    }
}

/// Asks which of several programs in a folder to add.
struct Chooser: View {
    @ObservedObject var model: Model
    let choice: Choice
    @State private var chosen: Set<String>

    init(model: Model, choice: Choice) {
        self.model = model
        self.choice = choice
        _chosen = State(initialValue: Set(choice.programs.prefix(1).map(\.id)))
    }
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(tr("What to add?")).font(.title3.weight(.semibold))
            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(choice.programs) { program in
                        Toggle(isOn: Binding(get: { chosen.contains(program.id) }, set: { value in
                            if value { chosen.insert(program.id) } else { chosen.remove(program.id) }
                        })) { Text(program.path).lineLimit(1).truncationMode(.middle).help(program.path) }
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.frame(maxHeight: 260)
            HStack {
                Spacer()
                Button(tr("Cancel"), role: .cancel) { model.choice = nil }.keyboardShortcut(.cancelAction)
                Button(tr("Add")) { model.add(choice.programs.filter { chosen.contains($0.id) }, from: choice.folder) }
                    .buttonStyle(Solid()).keyboardShortcut(.defaultAction).disabled(chosen.isEmpty)
            }
        }.padding(22).frame(width: 440)
    }
}

#if !LAUNCHER_TESTS
@main struct Launcher: App {
    @StateObject private var model = Model()
    var body: some Scene {
        Window("Suttung", id: "main") {
            Panel(model: model).tint(.primary).task { await model.checkQuietly() }
        }.defaultSize(width: 760, height: 540).windowStyle(.hiddenTitleBar)
    }
}
#endif
