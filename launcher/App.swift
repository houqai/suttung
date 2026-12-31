import SwiftUI

enum Page: Int, CaseIterable {
    case steam, settings, logs, updates
    var title: String {
        [tr("Launch", "Запуск"), tr("Settings", "Настройки"), tr("Diagnostics", "Диагностика"),
         tr("Updates", "Обновления")][rawValue]
    }
    var icon: String { ["play.circle.fill", "slider.horizontal.3", "waveform.path.ecg", "arrow.down.circle"][rawValue] }
}

struct Ridge: View {
    var body: some View {
        Canvas { context, size in
            let w = size.width, h = size.height
            context.fill(Path(ellipseIn: CGRect(x: w * 0.73, y: h * 0.18, width: h * 0.58, height: h * 0.58)),
                         with: .color(Color(red: 0.93, green: 0.86, blue: 0.67)))
            func range(_ points: [(Double, Double)], _ color: Color) {
                var path = Path()
                path.move(to: CGPoint(x: 0, y: h))
                for (x, y) in points { path.addLine(to: CGPoint(x: w * x, y: h * y)) }
                path.addLine(to: CGPoint(x: w, y: h))
                context.fill(path, with: .color(color))
            }
            range([(0.39,1),(0.6,0.35),(0.64,0.49),(0.73,0.22),(0.86,0.65),(0.95,0.29),(1,0.45)],
                  Color(red: 0.20, green: 0.42, blue: 0.48))
            range([(0.45,1),(0.62,0.55),(0.69,0.73),(0.76,0.44),(0.84,0.71),(0.93,0.51),(1,0.75)],
                  Color(red: 0.10, green: 0.28, blue: 0.38))
            range([(0,0.93),(0.5,0.95),(0.58,0.73),(0.71,0.94),(0.91,0.56),(1,0.35)],
                  Color(red: 0.05, green: 0.16, blue: 0.24))
        }
        .background(LinearGradient(colors: [Color(red: 0.04, green: 0.13, blue: 0.21),
                                            Color(red: 0.36, green: 0.72, blue: 0.7)],
                                   startPoint: .leading, endPoint: .trailing))
        .clipShape(RoundedRectangle(cornerRadius: 16))
    }
}

struct Panel: View {
    @ObservedObject var model: Model
    @State var page: Page = .steam
    @State private var restart = false
    @State private var remove = false
    @State private var advanced = false
    @AppStorage("language") private var language = Locale.preferredLanguages.first?.hasPrefix("ru") == true ? "ru" : "en"

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Image(nsImage: NSApp.applicationIconImage).resizable().frame(width: 38, height: 38)
                    Text("Suttung").font(.title2.bold())
                }.padding(.vertical, 16)
                ForEach(Page.allCases, id: \.rawValue) { item in
                    Button {
                        page = item
                        model.notice = ""
                    } label: {
                        HStack(spacing: 10) {
                            Image(systemName: item.icon).frame(width: 18)
                            Text(item.title).fontWeight(page == item ? .semibold : .regular)
                            Spacer()
                        }
                        .padding(10).contentShape(Rectangle())
                        .background(page == item ? Color.accentColor.opacity(0.16) : .clear,
                                    in: RoundedRectangle(cornerRadius: 8))
                    }.buttonStyle(.plain)
                }
                Spacer()
                Picker("Language", selection: $language) {
                    Text("English").tag("en")
                    Text("Русский").tag("ru")
                }.labelsHidden().pickerStyle(.segmented).padding(.horizontal, 6)
                Text("Suttung  \(model.engine.version)").foregroundStyle(.secondary).padding(8)
            }.padding(12).frame(width: 185).background(.regularMaterial)
            Divider()
            VStack(alignment: .leading, spacing: 16) {
                switch page {
                case .steam: launch
                case .settings: settings
                case .logs: logs
                case .updates: updates
                }
                if model.busy || !model.notice.isEmpty {
                    HStack {
                        if model.busy { ProgressView().controlSize(.small) }
                        Text(model.notice).foregroundStyle(.secondary)
                    }
                }
            }.padding(26).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(Color(nsColor: .windowBackgroundColor))
        }
        .frame(minWidth: 790, minHeight: 565)
        .onAppear { model.refresh() }
        .onChange(of: model.prefs) { _ in if !model.busy { model.notice = "" } }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didLaunchApplicationNotification)) {
            _ in model.refresh()
        }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didTerminateApplicationNotification)) {
            _ in model.refresh()
        }
        .alert(tr("Suttung needs attention", "Требуется действие"),
               isPresented: Binding(get: { !model.problem.isEmpty }, set: { if !$0 { model.problem = "" } })) {
            Button("OK") { model.problem = "" }
        } message: { Text(model.problem) }
    }

    var launch: some View {
        Group {
            Ridge().frame(height: 154).overlay(alignment: .leading) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Suttung").font(.system(size: 36, weight: .bold, design: .rounded))
                    Text(tr("Windows games on Mac", "Игры Windows на Mac")).font(.title3)
                }.foregroundStyle(.white).padding(24)
            }
            HStack {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Steam").font(.title2.bold())
                    Label(model.running ? tr("Running", "Запущен") : tr("Closed", "Закрыт"), systemImage: "circle.fill")
                        .font(.caption).foregroundStyle(model.running ? Color.green : Color.secondary)
                }
                Spacer()
                Button {
                    model.refresh()
                    if model.running { restart = true } else { model.launch() }
                } label: {
                    Label(model.running ? tr("Restart with Suttung", "Перезапустить с Suttung")
                                        : tr("Start Steam", "Запустить Steam"), systemImage: "play.fill")
                }.buttonStyle(.borderedProminent).controlSize(.large).disabled(model.busy)
                .alert(tr("Restart Steam?", "Перезапустить Steam?"), isPresented: $restart) {
                    Button(tr("Restart", "Перезапустить")) { model.launch(restart: true) }
                    Button(tr("Cancel", "Отмена"), role: .cancel) {}
                } message: {
                    Text(tr("Finish games first. Downloads may pause.", "Сначала завершите игры. Загрузки могут прерваться."))
                }
            }
            Divider()
            Text(tr("Additional games", "Дополнительные игры")).font(.headline)
            TextField(tr("Steam App IDs or store links", "Номера игр или ссылки на магазин Steam"), text: $model.prefs.games)
                .textFieldStyle(.roundedBorder).onSubmit { model.persist() }
            Text(tr("Windows-only games are added automatically. Separate other games with commas.",
                    "Игры только для Windows добавляются автоматически. Остальные укажите через запятую."))
                .foregroundStyle(.secondary)
            Spacer(minLength: 0)
            Label(tr("Always launch Steam here while Windows games are installed. Starting it normally may remove their files.",
                     "Пока установлены игры Windows, открывайте Steam отсюда. Обычный запуск может удалить их файлы."),
                  systemImage: "exclamationmark.triangle").font(.callout).foregroundStyle(.secondary)
        }
    }

    func option(_ name: String, _ title: String) -> some View {
        let inverted = Preferences.inverted.contains(name)
        return Toggle(title, isOn: Binding(get: { model.prefs.switches.contains(name) != inverted },
            set: { value in
                if value != inverted { model.prefs.switches.insert(name) } else { model.prefs.switches.remove(name) }
            })).help(name)
    }

    var settings: some View {
        Group {
            Text(page.title).font(.largeTitle.bold())
            Form {
                Section(tr("Display and input", "Экран и управление")) {
                    option("GUNNLOD_HUD", tr("Performance overlay", "Показывать FPS и нагрузку"))
                    option("SUTTUNG_RETINA", tr("Retina resolution when supported", "Разрешение Retina при поддержке игрой"))
                    option("SUTTUNG_SOFTWARE_CURSOR", tr("Software cursor in full screen", "Программный курсор на весь экран"))
                    option("GUNNLOD_RAYS", tr("Expose ray tracing", "Разрешить трассировку лучей"))
                }
                Section(tr("Logging", "Журнал")) {
                    option("GUNNLOD_TIMES", tr("Frame times and GPU", "Время кадров и GPU"))
                    option("SUTTUNG_MISSING", tr("Missing Windows functions", "Недостающие функции Windows"))
                    option("SUTTUNG_SOUND", tr("Audio gaps", "Пропуски звука"))
                    option("SUTTUNG_TLS", tr("TLS diagnostics", "Диагностика TLS"))
                }
                DisclosureGroup(tr("Advanced diagnostics", "Расширенная диагностика"), isExpanded: $advanced) {
                    Text(tr("Can slow games and generate large files. Frame capture saves a picture every second.",
                            "Может замедлить игры и занять много места. Запись кадров сохраняет снимок каждую секунду."))
                    option("MTL_DEBUG_LAYER", tr("Metal validation", "Проверки Metal"))
                    option("GUNNLOD_DUMP", tr("Translated shaders", "Код шейдеров"))
                    option("GUNNLOD_FRAMES", tr("Save frames locally", "Сохранять кадры локально"))
                    option("SUTTUNG_WATCH", tr("Track system DLL reads", "Чтение системных DLL"))
                    option("SUTTUNG_FIELDS", tr("Thread fields on crash", "Поля потоков при сбое"))
                    TextField("SUTTUNG_TRACE", text: $model.prefs.trace, prompt: Text("+GetCursorPos,+Device::*"))
                }
            }.formStyle(.grouped)
            HStack {
                Button(tr("Reset", "Сбросить")) { model.prefs.switches = []; model.prefs.trace = "" }
                Spacer()
                Button(tr("Save", "Сохранить")) { model.persist() }.buttonStyle(.borderedProminent)
            }
        }
    }

    var logs: some View {
        Group {
            HStack {
                Text(page.title).font(.largeTitle.bold())
                Spacer()
                Button { model.reload() } label: { Image(systemName: "arrow.clockwise") }
                    .help(tr("Refresh", "Обновить"))
            }
            if model.sessions.isEmpty {
                Spacer()
                Label(tr("Launch a game from Steam to collect a report.", "Запустите игру из Steam для сбора отчёта."),
                      systemImage: "doc.text.magnifyingglass").frame(maxWidth: .infinity)
                Spacer()
            } else {
                Picker(tr("Session", "Запуск"), selection: $model.selected) {
                    ForEach(model.sessions) { item in
                        let title = item.game == "Steam" ? "Steam" : "App " + item.game
                        Text("\(title)  ·  \(item.date.formatted())").tag(Optional(item.id))
                    }
                }.onChange(of: model.selected) { _ in model.preview() }
                ScrollView {
                    Text(model.report).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(12)
                }.background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
                Text(tr("Only this preview is exported. Raw logs can include account IDs and personal paths. Keep them private.",
                        "В отчёт попадёт только текст выше. Не публикуйте исходные журналы с данными аккаунта и личными путями."))
                    .foregroundStyle(.secondary)
                HStack {
                    Button(tr("Local logs", "Локальные журналы")) { NSWorkspace.shared.open(logFolder) }
                    Spacer()
                    ShareLink(item: model.report) {
                        Label(tr("Share", "Поделиться"), systemImage: "square.and.arrow.up")
                    }.disabled(model.report.isEmpty)
                    Button(tr("Save report…", "Сохранить отчёт…")) { model.export() }
                        .buttonStyle(.borderedProminent).disabled(model.report.isEmpty)
                }
            }
        }.onAppear { model.reload() }
    }

    var updates: some View {
        Group {
            Text(page.title).font(.largeTitle.bold())
            GroupBox {
                VStack(alignment: .leading, spacing: 14) {
                    Label("Suttung  \(model.engine.version)", systemImage: "shippingbox.fill").font(.title2.bold())
                    Text("GitHub Releases  ·  \(repository)").foregroundStyle(.secondary)
                    if let release = model.update {
                        Button(tr("Install", "Установить") + " \(release.version)  ·  " +
                               ByteCountFormatter.string(fromByteCount: Int64(release.size), countStyle: .file)) {
                            model.install(release)
                        }.buttonStyle(.borderedProminent).disabled(model.busy)
                    } else {
                        Button(tr("Check for updates", "Проверить обновления")) { model.check() }
                            .buttonStyle(.borderedProminent).disabled(model.busy)
                    }
                }.padding(14).frame(maxWidth: .infinity, alignment: .leading)
            }
            Text(tr("Updates the Windows runtime for new game launches. Private releases require GitHub CLI access.",
                    "Обновляет движок для следующих запусков игр. Для закрытых релизов нужен доступ через GitHub CLI."))
                .foregroundStyle(.secondary)
            Spacer()
            Divider()
            Button(tr("Disable compatibility mode…", "Отключить режим совместимости…")) { remove = true }
                .disabled(model.busy || model.running || !model.configured)
                .alert(tr("Disable Suttung?", "Отключить Suttung?"), isPresented: $remove) {
                    Button(tr("Disable", "Отключить"), role: .destructive) { model.launch(remove: true) }
                    Button(tr("Cancel", "Отмена"), role: .cancel) {}
                } message: {
                    Text(tr("This removes the Steam tool. Steam may delete Windows game files on normal launch.",
                            "Инструмент Steam будет удалён. При обычном запуске Steam может удалить файлы игр Windows."))
                }
            Text(tr("Quit Steam before restoring macOS mode.", "Перед возвратом в режим macOS закройте Steam."))
                .font(.caption).foregroundStyle(.secondary)
        }
    }
}

#if !LAUNCHER_TESTS
@main struct Launcher: App {
    @StateObject private var model = Model()
    var body: some Scene {
        Window("Suttung", id: "main") {
            Panel(model: model).tint(Color(red: 0.04, green: 0.48, blue: 0.51))
        }.defaultSize(width: 830, height: 600).windowStyle(.hiddenTitleBar)
    }
}
#endif
